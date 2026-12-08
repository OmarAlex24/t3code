//! `sourceControl.*` RPCs and the small, shared GitHub forge client used by the pull-request and
//! issue handlers.
//!
//! The forge adapter never shells through a string: process arguments are arrays, user-controlled
//! repository names are validated before use, clone arguments are placed after `--`, HTTP responses
//! are size-capped, and credentials are never included in error text. `T3_GITHUB_API_BASE_URL`
//! injects a deterministic API endpoint in tests; production defaults to GitHub REST (`api.github.com`),
//! `api.<host>` for GHE.com, or the enterprise `/api/v3` endpoint for the validated host.

use std::collections::HashMap;
use std::future::Future;
use std::io::ErrorKind;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde_json::{Map, Value, json};
use t3_rpc::server::{RpcFailure, RpcRouter};
use tokio::io::AsyncReadExt as _;
use url::Url;

use crate::handlers::ServerContext;

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const PROCESS_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_HTTP_BODY: usize = 8 * 1024 * 1024;
const MAX_PROCESS_OUTPUT: usize = 256 * 1024;

/// One HTTP answer from a forge. `body` is `null` for an empty or non-JSON answer.
#[derive(Debug, Clone)]
pub(crate) struct ForgeResponse {
    pub(crate) status: u16,
    pub(crate) body: Value,
}

/// Sanitized forge adapter failures. Secrets are deliberately never part of the detail.
#[derive(Debug, Clone)]
pub struct ForgeError {
    pub(crate) operation: String,
    pub(crate) detail: String,
    pub(crate) status: Option<u16>,
    unreachable: bool,
}

impl ForgeError {
    pub(crate) fn new(operation: &str, detail: impl Into<String>) -> Self {
        Self {
            operation: operation.to_owned(),
            detail: detail.into(),
            status: None,
            unreachable: false,
        }
    }

    fn status(operation: &str, status: u16, detail: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            ..Self::new(operation, detail)
        }
    }

    fn unreachable(operation: &str, detail: impl Into<String>) -> Self {
        Self {
            unreachable: true,
            ..Self::new(operation, detail)
        }
    }

    /// The contract's `SourceControlFailureReason` for this failure.
    pub(crate) fn failure_reason(&self) -> &'static str {
        match self.status {
            _ if self.unreachable => "unreachable",
            Some(401) => "unauthenticated",
            Some(403) if self.detail.to_ascii_lowercase().contains("rate limit") => "rate-limited",
            Some(403) => "forbidden",
            Some(429) => "rate-limited",
            Some(404) => "not-found",
            Some(status) if status >= 500 => "unreachable",
            _ => "invalid",
        }
    }

    /// The user-facing detail, never empty (the contracts require a trimmed non-empty string).
    pub(crate) fn message(&self) -> String {
        let detail = self.detail.trim();
        if detail.is_empty() {
            "The forge operation could not be completed.".to_owned()
        } else {
            detail.to_owned()
        }
    }

    /// The sanitized detail, for tests and diagnostics.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

fn json_object() -> Map<String, Value> {
    Map::new()
}

/// A tagged RPC failure object.
pub(crate) fn tagged_failure(tag: &str, fields: Value) -> RpcFailure {
    let mut object = json_object();
    object.insert("_tag".to_owned(), Value::String(tag.to_owned()));
    if let Value::Object(fields) = fields {
        object.extend(fields);
    }
    RpcFailure::Fail(Value::Object(object))
}

pub(crate) fn operation_failure(
    tag: &str,
    operation: &str,
    detail: impl Into<String>,
    reason: Option<&str>,
) -> RpcFailure {
    let detail = detail.into();
    let detail = if detail.trim().is_empty() {
        "The forge operation could not be completed.".to_owned()
    } else {
        detail.chars().take(1_000).collect()
    };
    let mut fields = json!({ "operation": operation, "detail": detail });
    if let Some(reason) = reason {
        fields["reason"] = Value::String(reason.to_owned());
    }
    tagged_failure(tag, fields)
}

pub(crate) fn pull_operation_error(operation: &str, error: &ForgeError) -> RpcFailure {
    let reason = (error.status == Some(404)).then_some("not-found");
    operation_failure(
        "PullRequestOperationError",
        operation,
        error.detail.clone(),
        reason,
    )
}

pub(crate) fn issue_operation_error(operation: &str, error: &ForgeError) -> RpcFailure {
    let reason = match error.status {
        Some(404) => Some("not-found"),
        Some(403) => Some("read-only"),
        Some(429) => Some("rate-limited"),
        _ => None,
    };
    operation_failure(
        "IssueOperationError",
        operation,
        error.detail.clone(),
        reason,
    )
}

pub(crate) fn source_repository_error(
    provider: &str,
    operation: &str,
    detail: impl Into<String>,
) -> RpcFailure {
    tagged_failure(
        "SourceControlRepositoryError",
        json!({ "provider": provider, "operation": operation, "detail": detail.into() }),
    )
}

fn sign_in_error(
    provider: &str,
    host: &str,
    reason: &str,
    detail: impl Into<String>,
) -> RpcFailure {
    tagged_failure(
        "SourceControlSignInError",
        json!({
            "provider": provider,
            "host": host,
            "reason": reason,
            "detail": detail.into(),
        }),
    )
}

/// Validates a forge host as a bare DNS name. Ports, IP literals, and loopback or local-only names
/// are refused: API URLs and credentials are chosen from this text, so it must never name an
/// internal service.
pub fn validate_host(raw: &str) -> Result<String, ForgeError> {
    let host = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    let label = |part: &str| {
        !part.is_empty()
            && part.len() <= 63
            && !part.starts_with('-')
            && !part.ends_with('-')
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    let top = host.rsplit('.').next().unwrap_or_default();
    let syntactic = !host.is_empty() && host.len() <= 253 && host.split('.').all(label);
    let internal = host.parse::<IpAddr>().is_ok()
        || top.chars().all(|c| c.is_ascii_digit())
        || host == "localhost"
        || [
            ".localhost",
            ".local",
            ".internal",
            ".localdomain",
            ".home.arpa",
        ]
        .iter()
        .any(|suffix| host.ends_with(suffix));
    if syntactic && !internal {
        Ok(host)
    } else {
        Err(ForgeError::new(
            "validateHost",
            "The forge host is invalid.",
        ))
    }
}

/// `github.com` and GHE.com data-residency hosts share GitHub's public token semantics.
fn is_github_dot_com(host: &str) -> bool {
    host == "github.com" || host.ends_with(".ghe.com")
}

/// The host-scoped environment token, mirroring `GitHubCredentials.environmentToken`: public
/// GitHub tokens only reach github.com/GHE.com, and enterprise tokens only reach `GH_HOST`.
pub fn environment_token_from(host: &str, env: impl Fn(&str) -> Option<String>) -> Option<String> {
    let host = validate_host(host).ok()?;
    let names: &[&str] = if is_github_dot_com(&host) {
        &["T3_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"]
    } else if env("GH_HOST").is_some_and(|configured| configured.trim().eq_ignore_ascii_case(&host))
    {
        &["GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"]
    } else {
        &[]
    };
    names
        .iter()
        .filter_map(|name| env(name))
        .map(|token| token.trim().to_owned())
        .find(|token| !token.is_empty())
}

fn environment_token(host: &str) -> Option<String> {
    environment_token_from(host, |name| std::env::var(name).ok())
}

/// Whether a caller-named host may be contacted: GitHub, GHE.com, the configured `GH_HOST`, or a
/// host a registered project's remote already points at. The test endpoint override does not widen
/// this: it only changes where requests for an allowed host are sent.
pub(crate) async fn host_allowed(ctx: &Arc<ServerContext>, host: &str) -> bool {
    let Ok(host) = validate_host(host) else {
        return false;
    };
    if is_github_dot_com(&host) {
        return true;
    }
    if std::env::var("GH_HOST")
        .is_ok_and(|configured| configured.trim().eq_ignore_ascii_case(&host))
    {
        return true;
    }
    resolve_projects(ctx)
        .await
        .is_ok_and(|projects| projects.iter().any(|project| project.host == host))
}

/// Validates `owner/name` without allowing a leading dash, path traversal, URL syntax, or empty
/// segments. GitHub permits alphanumerics, underscore, dot and hyphen in these segments.
pub(crate) fn validate_repository(raw: &str) -> Result<String, ForgeError> {
    let repository = raw.trim().trim_end_matches(".git").trim_matches('/');
    let mut parts = repository.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(ForgeError::new(
            "validateRepository",
            "Use a repository in owner/name form.",
        ));
    };
    let segment = |part: &str| {
        !part.is_empty()
            && part.len() <= 100
            && !part.starts_with('-')
            && part != "."
            && part != ".."
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    if segment(owner) && segment(name) {
        Ok(format!("{owner}/{name}"))
    } else {
        Err(ForgeError::new(
            "validateRepository",
            "The repository name is invalid.",
        ))
    }
}

fn validate_label(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= 200 && !raw.starts_with('-') && !raw.contains('\0')
}

/// RFC 3986 path-segment encoding: everything but unreserved characters is percent-encoded, so a
/// space is `%20` (never the form encoding's `+`) and `/`, `?`, `#` cannot change the path.
pub fn encode_segment(raw: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

static API_BASE_OVERRIDE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

/// Installs a process-wide forge API endpoint for deterministic integration tests. Production
/// configuration remains the `T3_GITHUB_API_BASE_URL` environment variable.
pub fn set_github_api_base_url_override_for_tests(base: Option<String>) {
    *API_BASE_OVERRIDE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = base;
}

fn configured_api_base() -> Option<String> {
    API_BASE_OVERRIDE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .or_else(|| std::env::var("T3_GITHUB_API_BASE_URL").ok())
}

fn api_base(host: &str) -> Result<Url, ForgeError> {
    let injected = configured_api_base();
    let raw = if let Some(injected) = injected.clone() {
        injected
    } else if host == "github.com" {
        "https://api.github.com".to_owned()
    } else if host.ends_with(".ghe.com") {
        format!("https://api.{host}")
    } else {
        format!("https://{host}/api/v3")
    };
    let url = Url::parse(raw.trim()).map_err(|_| {
        ForgeError::new(
            "forgeEndpoint",
            "The configured forge API endpoint is invalid.",
        )
    })?;
    // Plain HTTP is only for the explicit test endpoint; derived production endpoints are HTTPS.
    let scheme_ok = url.scheme() == "https" || (injected.is_some() && url.scheme() == "http");
    if !scheme_ok
        || url.host_str().is_none()
        || url.username() != ""
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ForgeError::new(
            "forgeEndpoint",
            "The configured forge API endpoint must be a clean HTTP(S) base URL.",
        ));
    }
    Ok(url)
}

fn graphql_base(host: &str) -> Result<Url, ForgeError> {
    if configured_api_base().is_some() {
        let mut url = api_base(host)?;
        url.set_path("/graphql");
        url.set_query(None);
        return Ok(url);
    }
    let raw = if host == "github.com" {
        "https://api.github.com/graphql".to_owned()
    } else if host.ends_with(".ghe.com") {
        format!("https://api.{host}/graphql")
    } else {
        format!("https://{host}/api/graphql")
    };
    Url::parse(&raw)
        .map_err(|_| ForgeError::new("forgeEndpoint", "The GraphQL endpoint is invalid."))
}

/// Credentials and device-flow sign-ins belong to one server instance (one state database), never
/// to the process: two embedded servers must not see each other's tokens.
#[derive(Default)]
pub(crate) struct ForgeState {
    sign_ins: Mutex<HashMap<String, PendingSignIn>>,
    sign_in_tokens: Mutex<HashMap<String, String>>,
    cli_tokens: Mutex<HashMap<String, String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

tokio::task_local! {
    static FORGE_STATE: Arc<ForgeState>;
}

/// The credential state of the server instance `ctx` belongs to, keyed by its state database.
pub(crate) fn forge_state(ctx: &ServerContext) -> Arc<ForgeState> {
    static STATES: OnceLock<Mutex<HashMap<PathBuf, Arc<ForgeState>>>> = OnceLock::new();
    Arc::clone(
        lock(STATES.get_or_init(|| Mutex::new(HashMap::new())))
            .entry(ctx.paths.db_path.clone())
            .or_default(),
    )
}

/// Runs a handler with its instance's credential state visible to the forge client.
pub(crate) async fn in_forge_scope<F: Future>(state: Arc<ForgeState>, future: F) -> F::Output {
    FORGE_STATE.scope(state, future).await
}

fn with_forge_state<R>(read: impl FnOnce(&ForgeState) -> R) -> Option<R> {
    FORGE_STATE.try_with(|state| read(state)).ok()
}

type HttpsClient = Client<hyper_rustls::HttpsConnector<HttpConnector>, Full<Bytes>>;

fn client() -> &'static HttpsClient {
    static CLIENT: OnceLock<HttpsClient> = OnceLock::new();
    CLIENT.get_or_init(|| {
        let connector = hyper_rustls::HttpsConnectorBuilder::new()
            .with_webpki_roots()
            .https_or_http()
            .enable_http1()
            .build();
        Client::builder(TokioExecutor::new()).build(connector)
    })
}

fn forge_binary() -> String {
    std::env::var("T3_GH_BINARY")
        .or_else(|_| std::env::var("T3_FORGE_CLI"))
        .unwrap_or_else(|_| "gh".to_owned())
}

/// A finite child process result. Both output streams are capped while being read.
#[derive(Debug)]
pub(crate) struct ProcessOutput {
    pub(crate) code: i32,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

async fn read_capped<R>(mut reader: R, cap: usize) -> (Vec<u8>, bool)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    let mut out = Vec::new();
    let mut truncated = false;
    let mut buf = [0_u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let remaining = cap.saturating_sub(out.len());
                if remaining > 0 {
                    out.extend_from_slice(&buf[..n.min(remaining)]);
                }
                if n > remaining {
                    truncated = true;
                }
            }
        }
    }
    (out, truncated)
}

/// Runs a process with no shell, an explicit timeout, and bounded stdout/stderr capture.
pub(crate) async fn run_process(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    envs: &[(String, String)],
    timeout: Duration,
) -> Result<ProcessOutput, ForgeError> {
    run_process_env(program, args, cwd, envs, &[], timeout).await
}

/// [`run_process`] that also clears `remove` from the inherited environment.
async fn run_process_env(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    envs: &[(String, String)],
    remove: &[&str],
    timeout: Duration,
) -> Result<ProcessOutput, ForgeError> {
    let mut command = tokio::process::Command::new(program);
    command.args(args);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for key in remove {
        command.env_remove(key);
    }
    for (key, value) in envs {
        command.env(key, value);
    }
    // No credential prompt may ever wait on a user who cannot see it.
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("SSH_ASKPASS", "")
        .env("SSH_ASKPASS_REQUIRE", "never");
    let mut child = command.spawn().map_err(|error| {
        ForgeError::new(
            "spawnProcess",
            format!("Could not start {program}: {error}"),
        )
    })?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_task = stdout.map(|reader| tokio::spawn(read_capped(reader, MAX_PROCESS_OUTPUT)));
    let stderr_task = stderr.map(|reader| tokio::spawn(read_capped(reader, MAX_PROCESS_OUTPUT)));
    let abort_readers = || {
        for task in [&stdout_task, &stderr_task].into_iter().flatten() {
            task.abort();
        }
    };
    let waited = tokio::time::timeout(timeout, child.wait()).await;
    let status = match waited {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => {
            let _ = child.kill().await;
            abort_readers();
            return Err(ForgeError::new(
                "waitProcess",
                format!("Could not wait for {program}: {error}"),
            ));
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            abort_readers();
            return Err(ForgeError::new(
                "processTimeout",
                format!("The {program} operation timed out."),
            ));
        }
    };
    let mut stdout_bytes = Vec::new();
    let mut stderr_bytes = Vec::new();
    if let Some(task) = stdout_task
        && let Ok((bytes, _hit)) = task.await
    {
        stdout_bytes = bytes;
    }
    if let Some(task) = stderr_task
        && let Ok((bytes, _hit)) = task.await
    {
        stderr_bytes = bytes;
    }
    Ok(ProcessOutput {
        code: status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
    })
}

/// The variables `gh auth token` must never see: an inherited token would be printed for whatever
/// host was asked, and debug output could echo it.
const GH_TOKEN_ENV_DENYLIST: [&str; 5] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GH_DEBUG",
];

async fn gh_token(host: &str) -> Option<String> {
    if configured_api_base().is_some() {
        return None;
    }
    let args = vec![
        "auth".to_owned(),
        "token".to_owned(),
        "--hostname".to_owned(),
        host.to_owned(),
    ];
    let output = run_process_env(
        &forge_binary(),
        &args,
        None,
        &[("GH_PROMPT_DISABLED".to_owned(), "1".to_owned())],
        &GH_TOKEN_ENV_DENYLIST,
        Duration::from_secs(4),
    )
    .await
    .ok()?;
    (output.code == 0)
        .then(|| output.stdout.trim().to_owned())
        .filter(|token| !token.is_empty() && token.len() <= 4096)
}

async fn authorization(host: &str) -> Option<String> {
    // A device-flow sign-in is the explicit, newest credential and outranks every other source.
    if let Some(token) =
        with_forge_state(|state| lock(&state.sign_in_tokens).get(host).cloned()).flatten()
    {
        return Some(token);
    }
    if let Some(token) = environment_token(host) {
        return Some(token);
    }
    // Successful CLI tokens are cached per instance; failures are not, so a later `gh auth login`
    // is picked up without restarting the server.
    if let Some(token) =
        with_forge_state(|state| lock(&state.cli_tokens).get(host).cloned()).flatten()
    {
        return Some(token);
    }
    let token = gh_token(host).await?;
    with_forge_state(|state| lock(&state.cli_tokens).insert(host.to_owned(), token.clone()));
    Some(token)
}

fn response_body_error(body: &Value, status: u16) -> String {
    body.get("message")
        .and_then(Value::as_str)
        .or_else(|| {
            body.get("errors")
                .and_then(Value::as_array)
                .and_then(|errors| {
                    errors
                        .first()
                        .and_then(|error| error.get("message"))
                        .and_then(Value::as_str)
                })
        })
        .map_or_else(
            || format!("The forge answered with HTTP {status}."),
            str::to_owned,
        )
}

/// Who a request is sent as. OAuth device-flow endpoints are anonymous by protocol: a stored token
/// must never travel to them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Credential {
    Forge,
    Anonymous,
}

async fn send_request(
    method: &str,
    url: Url,
    host: &str,
    body: Option<(Bytes, &str)>,
    operation: &str,
    credential: Credential,
) -> Result<ForgeResponse, ForgeError> {
    let accept = if credential == Credential::Anonymous {
        "application/json"
    } else {
        "application/vnd.github+json"
    };
    let mut builder = hyper::Request::builder()
        .method(method)
        .uri(url.as_str())
        .header(ACCEPT, accept)
        .header(USER_AGENT, concat!("t3-server/", env!("T3_SERVER_VERSION")))
        .header("X-GitHub-Api-Version", "2022-11-28");
    if credential == Credential::Forge
        && let Some(token) = authorization(host).await
    {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some((_, content_type)) = &body {
        builder = builder.header(CONTENT_TYPE, *content_type);
    }
    let bytes = body.map_or_else(Bytes::new, |(bytes, _)| bytes);
    let request = builder
        .body(Full::new(bytes))
        .map_err(|_| ForgeError::new(operation, "The forge request could not be constructed."))?;
    // One deadline covers headers and body, so a server dripping bytes cannot hold a handler.
    let exchange = async {
        // Transport errors stay generic: socket detail would let callers probe the network.
        let response = client()
            .request(request)
            .await
            .map_err(|_| ForgeError::unreachable(operation, "The forge could not be reached."))?;
        let status = response.status().as_u16();
        let collected = Limited::new(response.into_body(), MAX_HTTP_BODY)
            .collect()
            .await
            .map_err(|_| {
                ForgeError::new(
                    operation,
                    "The forge response exceeded the response size limit.",
                )
            })?;
        Ok::<_, ForgeError>((status, collected.to_bytes()))
    };
    let (status, raw) = tokio::time::timeout(HTTP_TIMEOUT, exchange)
        .await
        .map_err(|_| ForgeError::unreachable(operation, "The forge request timed out."))??;
    let body = if raw.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&raw).unwrap_or(Value::Null)
    };
    if !(200..300).contains(&status) {
        return Err(ForgeError::status(
            operation,
            status,
            response_body_error(&body, status),
        ));
    }
    Ok(ForgeResponse { status, body })
}

/// Calls the GitHub REST API. `path` must start with `/` and is assembled only from validated or
/// percent-encoded values by callers.
pub(crate) async fn forge_request(
    method: &str,
    host: &str,
    path: &str,
    query: &[(&str, String)],
    body: Option<Value>,
    operation: &str,
) -> Result<ForgeResponse, ForgeError> {
    let host = validate_host(host)?;
    let mut url = api_base(&host)?;
    let base_path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&format!("{base_path}{path}"));
    if !query.is_empty() {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in query {
            serializer.append_pair(key, value);
        }
        url.set_query(Some(&serializer.finish()));
    }
    let body = body
        .map(|value| serde_json::to_vec(&value))
        .transpose()
        .map_err(|_| ForgeError::new(operation, "The forge request body is invalid."))?
        .map(|bytes| (Bytes::from(bytes), "application/json"));
    send_request(method, url, &host, body, operation, Credential::Forge).await
}

/// Calls GitHub GraphQL with the same timeout, credential handling, and response cap as REST.
pub(crate) async fn forge_graphql(
    host: &str,
    query: &str,
    variables: Value,
    operation: &str,
) -> Result<Value, ForgeError> {
    let host = validate_host(host)?;
    let url = graphql_base(&host)?;
    let payload = json!({ "query": query, "variables": variables });
    let bytes = serde_json::to_vec(&payload)
        .map_err(|_| ForgeError::new(operation, "The GraphQL request body is invalid."))?;
    let response = send_request(
        "POST",
        url,
        &host,
        Some((Bytes::from(bytes), "application/json")),
        operation,
        Credential::Forge,
    )
    .await?;
    if let Some(errors) = response.body.get("errors").and_then(Value::as_array)
        && !errors.is_empty()
    {
        let detail = errors
            .iter()
            .filter_map(|error| error.get("message").and_then(Value::as_str))
            .take(2)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(ForgeError::new(operation, detail));
    }
    Ok(response.body.get("data").cloned().unwrap_or(Value::Null))
}

/// Parses HTTPS and SSH Git remote URLs into `(host, owner/name)`. Credentials in URLs are ignored
/// rather than propagated.
pub(crate) fn parse_git_remote(raw: &str) -> Option<(String, String)> {
    let remote = raw.trim();
    if remote.is_empty() || remote.starts_with('-') {
        return None;
    }
    if let Ok(url) = Url::parse(remote) {
        if !matches!(url.scheme(), "https" | "http" | "ssh" | "git") {
            return None;
        }
        let host = url.host_str()?.to_ascii_lowercase();
        let host = if let Some(port) = url.port() {
            format!("{host}:{port}")
        } else {
            host
        };
        let path = url.path().trim_start_matches('/').trim_end_matches(".git");
        let repository = validate_repository(path).ok()?;
        return Some((host, repository));
    }
    let (user_host, path) = remote.split_once(':')?;
    let host = user_host.rsplit('@').next()?.trim().to_ascii_lowercase();
    let repository = validate_repository(path.trim_end_matches(".git")).ok()?;
    Some((host, repository))
}

/// A project resolved to the forge repository its checkout points at.
#[derive(Debug, Clone)]
pub(crate) struct ProjectContext {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) workspace_root: String,
    pub(crate) host: String,
    pub(crate) repository: String,
}

pub(crate) async fn git_stdout(cwd: &Path, args: &[&str]) -> Result<String, ForgeError> {
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    let output = run_process("git", &args, Some(cwd), &[], Duration::from_secs(10)).await?;
    if output.code != 0 {
        return Err(ForgeError::new(
            "git",
            format!("git exited with status {}", output.code),
        ));
    }
    Ok(output.stdout.trim().to_owned())
}

async fn remote_url_for_workspace(workspace: &Path) -> Option<String> {
    for args in [
        vec!["remote", "get-url", "origin"],
        vec!["config", "--get", "remote.origin.url"],
    ] {
        if let Ok(url) = git_stdout(workspace, &args).await
            && !url.trim().is_empty()
        {
            return Some(url);
        }
    }
    None
}

async fn project_from_row(
    project_id: &str,
    title: &str,
    workspace_root: &str,
) -> Option<ProjectContext> {
    let workspace = PathBuf::from(workspace_root);
    let remote = remote_url_for_workspace(&workspace).await?;
    let (host, repository) = parse_git_remote(&remote)?;
    Some(ProjectContext {
        id: project_id.to_owned(),
        title: title.to_owned(),
        workspace_root: workspace_root.to_owned(),
        host,
        repository,
    })
}

/// Reads active projects and resolves their GitHub remotes. Projects without a valid remote are absent.
pub(crate) async fn resolve_projects(
    ctx: &Arc<ServerContext>,
) -> Result<Vec<ProjectContext>, RpcFailure> {
    #[derive(Clone)]
    struct Row {
        id: String,
        title: String,
        root: String,
    }
    let rows = ctx
        .pool
        .read(|conn| {
            let mut statement = conn.prepare(
                "SELECT project_id, title, workspace_root FROM projection_projects WHERE deleted_at IS NULL ORDER BY project_id",
            )?;
            let rows = statement
                .query_map([], |row| {
                    Ok(Row {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        root: row.get(2)?,
                    })
                })?
                .collect::<Result<Vec<_>, rusqlite::Error>>()?;
            Ok(rows)
        })
        .await
        .map_err(|error| {
            operation_failure(
                "PullRequestOperationError",
                "listProjects",
                format!("The project list could not be read: {error}"),
                None,
            )
        })?;
    let mut projects = Vec::new();
    for row in rows {
        if let Some(project) = project_from_row(&row.id, &row.title, &row.root).await {
            projects.push(project);
        }
    }
    Ok(projects)
}

pub(crate) async fn require_project(
    ctx: &Arc<ServerContext>,
    project_id: &str,
    host: Option<&str>,
    repository: &str,
    error_tag: &str,
) -> Result<ProjectContext, RpcFailure> {
    let repository = validate_repository(repository)
        .map_err(|error| operation_failure(error_tag, "validateRepository", error.detail, None))?;
    let projects = resolve_projects(ctx).await?;
    let wanted_host = host
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .map(str::to_ascii_lowercase);
    let found = projects.into_iter().find(|project| {
        project.id == project_id
            && project.repository.eq_ignore_ascii_case(&repository)
            && wanted_host
                .as_ref()
                .is_none_or(|wanted| project.host.eq_ignore_ascii_case(wanted))
    });
    found.ok_or_else(|| {
        if error_tag == "IssueOperationError" {
            // `IssueUnavailableError` has no repository reason: the project cannot read this scope.
            tagged_failure(
                "IssueUnavailableError",
                json!({ "reason": "tracker-unsupported", "tracker": "github" }),
            )
        } else {
            let mut fields = json!({
                "reason": "repository-without-project",
                "repository": repository,
            });
            if let Some(host) = wanted_host {
                fields["host"] = Value::String(host);
            }
            tagged_failure("PullRequestUnavailableError", fields)
        }
    })
}

/// A REST user as a `PullRequestActor`, or `null` for a deleted user or one with no login.
pub(crate) fn actor(value: Option<&Value>) -> Value {
    let Some(user) = value.filter(|user| user.is_object()) else {
        return Value::Null;
    };
    let Some(login) = user
        .get("login")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|login| !login.is_empty())
    else {
        return Value::Null;
    };
    json!({
        "login": login,
        "name": user.get("name").cloned().unwrap_or(Value::Null),
        "avatarUrl": user.get("avatar_url").cloned().unwrap_or(Value::Null),
        "isBot": user.get("type").and_then(Value::as_str) == Some("Bot"),
    })
}

pub(crate) fn labels(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|label| {
            let name = label.get("name").and_then(Value::as_str)?;
            (!name.trim().is_empty() && validate_label(name)).then(|| {
                json!({
                    "name": name,
                    "color": label.get("color").cloned().unwrap_or(Value::Null),
                    "description": label.get("description").cloned().unwrap_or(Value::Null),
                })
            })
        })
        .collect()
}

pub(crate) fn pr_state(pr: &Value) -> &'static str {
    if pr.get("merged_at").is_some_and(|v| !v.is_null())
        || pr.get("merged").and_then(Value::as_bool) == Some(true)
    {
        "merged"
    } else if pr.get("state").and_then(Value::as_str) == Some("open") {
        "open"
    } else {
        "closed"
    }
}

pub(crate) fn mergeability(pr: &Value) -> &'static str {
    match pr.get("mergeable").and_then(Value::as_bool) {
        Some(true) => "mergeable",
        Some(false) => "conflicting",
        None => "unknown",
    }
}

pub(crate) fn now_millis() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis()),
    )
    .unwrap_or(u64::MAX)
}

pub(crate) fn iso_now() -> String {
    let millis = i64::try_from(now_millis()).unwrap_or(i64::MAX);
    t3_contracts::DateTimeUtc::from_epoch_millis(millis).map_or_else(
        |_| "1970-01-01T00:00:00.000Z".to_owned(),
        t3_contracts::DateTimeUtc::to_iso_string,
    )
}

fn source_control_provider_valid(provider: &str) -> bool {
    !provider.trim().is_empty()
        && provider.len() <= 64
        && provider
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && provider
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase())
}

fn repository_info(provider: &str, body: &Value, requested: &str) -> Result<Value, RpcFailure> {
    let full_name = body
        .get("full_name")
        .and_then(Value::as_str)
        .unwrap_or(requested);
    let repository = validate_repository(full_name)
        .map_err(|error| source_repository_error(provider, "lookupRepository", error.detail))?;
    let https = body.get("clone_url").and_then(Value::as_str).map_or_else(
        || format!("https://github.com/{repository}.git"),
        str::to_owned,
    );
    let ssh = body
        .get("ssh_url")
        .and_then(Value::as_str)
        .map_or_else(|| format!("git@github.com:{repository}.git"), str::to_owned);
    Ok(json!({
        "provider": provider,
        "nameWithOwner": repository,
        "url": https,
        "sshUrl": ssh,
    }))
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LookupInput {
    provider: String,
    repository: String,
    #[serde(default)]
    cwd: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CloneInput {
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    remote_url: Option<String>,
    destination_path: String,
    #[serde(default)]
    protocol: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PublishInput {
    cwd: String,
    provider: String,
    repository: String,
    visibility: String,
    #[serde(default)]
    remote_name: Option<String>,
    #[serde(default)]
    protocol: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SignInInput {
    provider: String,
    host: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RepositoryHostInput {
    provider: String,
    host: String,
    repository: String,
}

async fn host_from_cwd(cwd: Option<&str>) -> Option<String> {
    let cwd = cwd?.trim();
    if cwd.is_empty() {
        return None;
    }
    let workspace = PathBuf::from(cwd);
    let remote = remote_url_for_workspace(&workspace).await?;
    parse_git_remote(&remote).map(|(host, _)| host)
}

/// Resolves the selector forms the TypeScript GitHub provider accepts: owner/name, a git/web URL,
/// or a bare repository name owned by the viewer. The host comes from the selector first, then the
/// checkout's remote, then GH_HOST, then github.com. A host this server may not contact is refused
/// before any request is sent.
async fn resolve_repository_selector(
    ctx: &Arc<ServerContext>,
    raw: &str,
    cwd: Option<&str>,
    operation: &str,
) -> Result<(String, String, String, String), ForgeError> {
    let selector = raw.trim().trim_end_matches(".git").trim_matches('/');
    if selector.is_empty() || selector.starts_with('-') {
        return Err(ForgeError::new(
            operation,
            "The repository name is invalid.",
        ));
    }
    let refuse_host = || {
        ForgeError::new(
            operation,
            "The repository host is not a GitHub host this server reads.",
        )
    };
    if let Some((host, repository)) = parse_git_remote(selector) {
        if !host_allowed(ctx, &host).await {
            return Err(refuse_host());
        }
        let mut parts = repository.split('/');
        return Ok((
            host,
            parts.next().unwrap_or_default().to_owned(),
            parts.next().unwrap_or_default().to_owned(),
            repository,
        ));
    }
    let fallback_host = host_from_cwd(cwd)
        .await
        .or_else(|| {
            std::env::var("GH_HOST")
                .ok()
                .and_then(|host| validate_host(&host).ok())
        })
        .unwrap_or_else(|| "github.com".to_owned());
    if !host_allowed(ctx, &fallback_host).await {
        return Err(refuse_host());
    }
    if let Ok(repository) = validate_repository(selector) {
        let mut parts = repository.split('/');
        return Ok((
            fallback_host,
            parts.next().unwrap_or_default().to_owned(),
            parts.next().unwrap_or_default().to_owned(),
            repository,
        ));
    }
    let bare_valid = !selector.contains('/')
        && selector.len() <= 100
        && selector != "."
        && selector != ".."
        && selector
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !bare_valid {
        return Err(ForgeError::new(
            operation,
            "Repositories are named owner/name.",
        ));
    }
    let viewer = forge_request("GET", &fallback_host, "/user", &[], None, operation)
        .await
        .map_err(|error| ForgeError::new(operation, error.detail))?;
    let owner = viewer
        .body
        .get("login")
        .and_then(Value::as_str)
        .filter(|login| !login.trim().is_empty())
        .ok_or_else(|| ForgeError::new(operation, "The forge did not identify the viewer."))?;
    Ok((
        fallback_host,
        owner.to_owned(),
        selector.to_owned(),
        format!("{owner}/{selector}"),
    ))
}

/// A `cwd` a caller may have the server inspect: inside a registered project, or anywhere for a
/// session that may already read the filesystem.
async fn authorized_cwd(
    ctx: &Arc<ServerContext>,
    raw: &str,
    may_read_any_folder: bool,
) -> Result<String, String> {
    let canonical =
        std::fs::canonicalize(raw).map_err(|_| "The folder does not exist.".to_owned())?;
    if may_read_any_folder {
        return Ok(canonical.display().to_string());
    }
    let projects = resolve_projects(ctx)
        .await
        .map_err(|_| "The project list could not be read.".to_owned())?;
    let inside = projects.iter().any(|project| {
        std::fs::canonicalize(&project.workspace_root).is_ok_and(|root| canonical.starts_with(root))
    });
    if inside {
        Ok(canonical.display().to_string())
    } else {
        Err("The folder is not part of a project in T3 Code.".to_owned())
    }
}

async fn lookup_repository(
    ctx: &Arc<ServerContext>,
    input: LookupInput,
    may_read_any_folder: bool,
) -> Result<Value, RpcFailure> {
    let provider = input.provider.as_str();
    if !source_control_provider_valid(provider) {
        return Err(source_repository_error(
            provider,
            "lookupRepository",
            "Choose a source control provider before continuing.",
        ));
    }
    if provider != "github" {
        return Err(source_repository_error(
            provider,
            "lookupRepository",
            "This provider is not supported by this server yet.",
        ));
    }
    let cwd = match input
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty())
    {
        Some(cwd) => Some(
            authorized_cwd(ctx, cwd, may_read_any_folder)
                .await
                .map_err(|detail| source_repository_error(provider, "lookupRepository", detail))?,
        ),
        None => None,
    };
    let (host, owner, name, repository) =
        resolve_repository_selector(ctx, &input.repository, cwd.as_deref(), "lookupRepository")
            .await
            .map_err(|error| source_repository_error(provider, "lookupRepository", error.detail))?;
    let path = format!(
        "/repos/{}/{}",
        encode_segment(&owner),
        encode_segment(&name)
    );
    let response = forge_request("GET", &host, &path, &[], None, "lookupRepository")
        .await
        .map_err(|error| source_repository_error(provider, "lookupRepository", error.detail))?;
    repository_info(provider, &response.body, &repository)
}

/// Accepts `https://`, `ssh://`, `git://`, and scp-like `[user@]host:path` clone URLs. Local paths,
/// `file://`, `ext::` remote helpers, passwords, queries, fragments, control characters, and
/// option-looking hosts, users, or paths are refused before git ever sees the text.
pub fn validate_clone_url(raw: &str) -> Result<String, ForgeError> {
    let invalid = |detail: &str| Err(ForgeError::new("validateCloneUrl", detail));
    let value = raw.trim();
    if value.is_empty()
        || value.starts_with('-')
        || value.len() > 4096
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
        || value.contains("::")
    {
        return invalid("The clone URL is invalid.");
    }
    if value.contains("://") {
        let Ok(url) = Url::parse(value) else {
            return invalid("The clone URL is invalid.");
        };
        if !matches!(url.scheme(), "https" | "ssh" | "git") {
            return invalid("Clone URLs must use https://, ssh://, or git://.");
        }
        if url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
            return invalid("The clone URL must not carry a password, a query, or a fragment.");
        }
        let user = url.username();
        if !user.is_empty() && (url.scheme() != "ssh" || user.starts_with('-')) {
            return invalid("Only ssh:// clone URLs may name a user.");
        }
        let host_ok = url
            .host_str()
            .is_some_and(|host| !host.is_empty() && !host.starts_with('-'));
        let path = url.path().trim_start_matches('/');
        if !host_ok || path.is_empty() || path.starts_with('-') {
            return invalid("The clone URL is invalid.");
        }
        return Ok(value.to_owned());
    }
    let Some((left, path)) = value.split_once(':') else {
        return invalid("The clone URL is invalid.");
    };
    let (user, host) = match left.split_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, left),
    };
    let segment = |part: &str| {
        !part.is_empty()
            && !part.starts_with('-')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    if user.is_some_and(|user| !segment(user))
        || !segment(host)
        || path.is_empty()
        || path.starts_with('-')
    {
        return invalid("The clone URL is invalid.");
    }
    Ok(value.to_owned())
}

/// Removes credentials, query strings, and GitHub tokens git may echo back in its error output.
pub fn redact_git_output(text: &str) -> String {
    static PATTERNS: OnceLock<Vec<(regex::Regex, &'static str)>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        [
            (r"(?i)\b([a-z][a-z0-9+.-]*://)[^\s/@]+@", "${1}***@"),
            (r"(?i)\b([a-z][a-z0-9+.-]*://[^\s?#]*)[?#]\S*", "${1}"),
            (
                r"\b(?:gh[pousr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{16,})",
                "***",
            ),
        ]
        .into_iter()
        .filter_map(|(pattern, replacement)| {
            regex::Regex::new(pattern)
                .ok()
                .map(|regex| (regex, replacement))
        })
        .collect()
    });
    patterns
        .iter()
        .fold(text.to_owned(), |text, (regex, replacement)| {
            regex.replace_all(&text, *replacement).into_owned()
        })
}

/// Owned by root: an OS-provided link such as macOS `/tmp -> private/tmp`, not one a user planted.
fn os_owned(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    metadata.uid() == 0
}

fn normalized_clone_destination(raw: &str) -> Result<PathBuf, ForgeError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(ForgeError::new(
            "cloneRepository",
            "Choose a destination path before cloning.",
        ));
    }
    let expanded = if raw == "~" {
        std::env::var("HOME")
            .map_err(|_| ForgeError::new("cloneRepository", "Could not expand ~."))?
    } else if let Some(rest) = raw.strip_prefix("~/") {
        format!(
            "{}/{rest}",
            std::env::var("HOME")
                .map_err(|_| ForgeError::new("cloneRepository", "Could not expand ~."))?
        )
    } else {
        raw.to_owned()
    };
    let path = PathBuf::from(expanded);
    if !path.is_absolute() {
        return Err(ForgeError::new(
            "cloneRepository",
            "The destination path must be absolute.",
        ));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => {
                return Err(ForgeError::new(
                    "cloneRepository",
                    "The destination path must not contain traversal.",
                ));
            }
        }
    }
    if normalized.file_name().is_none() {
        return Err(ForgeError::new(
            "cloneRepository",
            "The destination path must name a new repository directory.",
        ));
    }
    // The caller's path must mean the directory it names: a link a user planted could redirect the
    // clone elsewhere, so only root-owned OS ancestors (macOS `/tmp`) may be links, never the
    // destination itself. Missing components end the walk; any other error refuses the path.
    let components = normalized.components().skip(1).collect::<Vec<_>>();
    let mut probe = PathBuf::from("/");
    for (index, component) in components.iter().enumerate() {
        probe.push(component.as_os_str());
        match std::fs::symlink_metadata(&probe) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                if index + 1 == components.len() || !os_owned(&metadata) {
                    return Err(ForgeError::new(
                        "cloneRepository",
                        "The destination path must not traverse a symlink.",
                    ));
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => break,
            Err(_) => {
                return Err(ForgeError::new(
                    "cloneRepository",
                    "The destination path could not be inspected.",
                ));
            }
        }
    }
    Ok(normalized)
}

fn validate_remote_name(raw: &str) -> Result<String, ForgeError> {
    let name = raw.trim();
    let valid = !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('-')
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'));
    if valid {
        Ok(name.to_owned())
    } else {
        Err(ForgeError::new(
            "publishRepository",
            "The remote name is invalid.",
        ))
    }
}

fn select_remote_url<'a>(info: &'a Value, protocol: Option<&str>) -> Option<&'a str> {
    match protocol.unwrap_or("auto") {
        "https" => info.get("url").and_then(Value::as_str),
        "ssh" | "auto" => info.get("sshUrl").and_then(Value::as_str),
        _ => None,
    }
}

#[allow(clippy::too_many_lines)]
async fn clone_repository(
    ctx: &Arc<ServerContext>,
    input: CloneInput,
) -> Result<Value, RpcFailure> {
    let provider = input
        .provider
        .clone()
        .unwrap_or_else(|| "unknown".to_owned());
    let destination = normalized_clone_destination(&input.destination_path)
        .map_err(|error| source_repository_error(&provider, "cloneRepository", error.detail))?;

    // Every check that can refuse the request runs before the filesystem is touched.
    let mut repository_info_value = Value::Null;
    let remote_url = if let (Some(provider), Some(repository)) =
        (input.provider.as_deref(), input.repository.as_deref())
    {
        if provider != "github" {
            return Err(source_repository_error(
                provider,
                "cloneRepository",
                "This provider is not supported by this server yet.",
            ));
        }
        let info = lookup_repository(
            ctx,
            LookupInput {
                provider: provider.to_owned(),
                repository: repository.to_owned(),
                cwd: None,
            },
            false,
        )
        .await?;
        let url = select_remote_url(&info, input.protocol.as_deref()).ok_or_else(|| {
            source_repository_error(
                provider,
                "cloneRepository",
                "The clone protocol is invalid.",
            )
        })?;
        let url = validate_clone_url(url)
            .map_err(|error| source_repository_error(provider, "cloneRepository", error.detail))?;
        repository_info_value = info;
        url
    } else if let Some(remote_url) = input.remote_url.as_deref() {
        validate_clone_url(remote_url)
            .map_err(|error| source_repository_error(&provider, "cloneRepository", error.detail))?
    } else {
        return Err(source_repository_error(
            &provider,
            "cloneRepository",
            "Enter a repository path or clone URL before cloning.",
        ));
    };
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.starts_with('-'))
        .ok_or_else(|| {
            source_repository_error(
                &provider,
                "cloneRepository",
                "The destination name is invalid.",
            )
        })?
        .to_owned();

    if destination.exists() {
        let metadata = std::fs::metadata(&destination).map_err(|_| {
            source_repository_error(
                &provider,
                "cloneRepository",
                "Destination path already exists and is not a directory.",
            )
        })?;
        if !metadata.is_dir()
            || std::fs::read_dir(&destination)
                .map_err(|_| {
                    source_repository_error(
                        &provider,
                        "cloneRepository",
                        "Destination path already exists and is not readable.",
                    )
                })?
                .next()
                .is_some()
        {
            return Err(source_repository_error(
                &provider,
                "cloneRepository",
                "Destination path already exists and is not empty.",
            ));
        }
    } else if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|_| {
            source_repository_error(
                &provider,
                "cloneRepository",
                "The destination parent could not be created.",
            )
        })?;
    }

    let parent = destination.parent().unwrap_or_else(|| Path::new("/"));
    let args = [
        "-c",
        "protocol.ext.allow=never",
        "-c",
        "protocol.file.allow=never",
        "clone",
        "--progress",
        "--",
        remote_url.as_str(),
        name.as_str(),
    ]
    .map(str::to_owned);
    let output = run_process(
        "git",
        &args,
        Some(parent),
        &[
            ("GIT_PROGRESS_DELAY".to_owned(), "0".to_owned()),
            ("LANGUAGE".to_owned(), "C".to_owned()),
        ],
        PROCESS_TIMEOUT,
    )
    .await
    .map_err(|error| source_repository_error(&provider, "cloneRepository", error.detail))?;
    if output.code != 0 {
        let detail = output
            .stderr
            .lines()
            .filter(|line| {
                !line.trim().is_empty() && !line.trim_start().starts_with("Cloning into")
            })
            .take(4)
            .collect::<Vec<_>>()
            .join(" ");
        let detail = redact_git_output(&detail);
        return Err(source_repository_error(
            &provider,
            "cloneRepository",
            if detail.trim().is_empty() {
                "The repository could not be cloned."
            } else {
                detail.as_str()
            },
        ));
    }
    Ok(json!({
        "cwd": destination.display().to_string(),
        "remoteUrl": redact_git_output(&remote_url),
        "repository": repository_info_value,
    }))
}

/// Points a remote at `url`: the preferred name when it is free or already there, otherwise the
/// first free `<name>-<n>`, so an existing remote pointing elsewhere is never repurposed.
async fn ensure_remote(cwd: &Path, preferred: &str, url: &str) -> Result<String, ForgeError> {
    for attempt in 0..20 {
        let candidate = if attempt == 0 {
            preferred.to_owned()
        } else {
            format!("{preferred}-{attempt}")
        };
        let existing = run_process(
            "git",
            &["remote", "get-url", candidate.as_str()].map(str::to_owned),
            Some(cwd),
            &[],
            Duration::from_secs(10),
        )
        .await?;
        if existing.code == 0 {
            if existing.stdout.trim() == url {
                return Ok(candidate);
            }
            continue;
        }
        let added = run_process(
            "git",
            &["remote", "add", "--", candidate.as_str(), url].map(str::to_owned),
            Some(cwd),
            &[],
            Duration::from_secs(10),
        )
        .await?;
        if added.code == 0 {
            return Ok(candidate);
        }
        return Err(ForgeError::new(
            "publishRepository",
            "The remote could not be added.",
        ));
    }
    Err(ForgeError::new(
        "publishRepository",
        "No free remote name was found.",
    ))
}

#[allow(clippy::too_many_lines)]
async fn publish_repository(
    ctx: &Arc<ServerContext>,
    input: PublishInput,
) -> Result<Value, RpcFailure> {
    let provider = input.provider.as_str();
    if provider != "github" {
        return Err(source_repository_error(
            provider,
            "publishRepository",
            "This provider is not supported by this server yet.",
        ));
    }
    if !matches!(input.visibility.as_str(), "private" | "public") {
        return Err(source_repository_error(
            provider,
            "publishRepository",
            "The repository visibility is invalid.",
        ));
    }
    let cwd_raw = input.cwd.trim();
    if cwd_raw.is_empty() {
        return Err(source_repository_error(
            provider,
            "publishRepository",
            "The project folder must not be empty.",
        ));
    }
    let cwd = std::fs::canonicalize(cwd_raw).map_err(|_| {
        source_repository_error(
            provider,
            "publishRepository",
            "The project folder does not exist.",
        )
    })?;
    if !cwd.is_dir() {
        return Err(source_repository_error(
            provider,
            "publishRepository",
            "The project folder is not a directory.",
        ));
    }
    let preferred_remote = validate_remote_name(input.remote_name.as_deref().unwrap_or("origin"))
        .map_err(|error| {
        source_repository_error(provider, "publishRepository", error.detail)
    })?;
    let cwd_text = cwd.display().to_string();
    let (host, owner, name, repository) =
        resolve_repository_selector(ctx, &input.repository, Some(&cwd_text), "publishRepository")
            .await
            .map_err(|error| {
                source_repository_error(provider, "publishRepository", error.detail)
            })?;
    let viewer = forge_request("GET", &host, "/user", &[], None, "publishRepository")
        .await
        .map_err(|error| source_repository_error(provider, "publishRepository", error.detail))?;
    let viewer_login = viewer
        .body
        .get("login")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let creation_path = if viewer_login.eq_ignore_ascii_case(&owner) {
        "/user/repos".to_owned()
    } else {
        format!("/orgs/{}/repos", encode_segment(&owner))
    };
    let created = forge_request(
        "POST",
        &host,
        &creation_path,
        &[],
        Some(json!({ "name": name, "private": input.visibility == "private" })),
        "publishRepository",
    )
    .await
    .map_err(|error| source_repository_error(provider, "publishRepository", error.detail))?;
    let info = repository_info(provider, &created.body, &repository)?;
    let remote_url = select_remote_url(&info, input.protocol.as_deref())
        .ok_or_else(|| {
            source_repository_error(
                provider,
                "publishRepository",
                "The clone protocol is invalid.",
            )
        })
        .and_then(|url| {
            validate_clone_url(url).map_err(|error| {
                source_repository_error(provider, "publishRepository", error.detail)
            })
        })?;
    let has_commits = run_process(
        "git",
        &["rev-parse", "--verify", "HEAD"].map(str::to_owned),
        Some(&cwd),
        &[],
        Duration::from_secs(10),
    )
    .await
    .is_ok_and(|output| output.code == 0);
    let branch = git_stdout(&cwd, &["symbolic-ref", "--short", "HEAD"])
        .await
        .unwrap_or_else(|_| "main".to_owned());
    if has_commits && (branch.is_empty() || branch == "HEAD" || branch.starts_with('-')) {
        return Err(source_repository_error(
            provider,
            "publishRepository",
            "The repository has no branch to push.",
        ));
    }
    let remote_name = ensure_remote(&cwd, &preferred_remote, &remote_url)
        .await
        .map_err(|error| source_repository_error(provider, "publishRepository", error.detail))?;
    // Empty repositories cannot push HEAD; the remote now exists, so this is partial success.
    if !has_commits {
        return Ok(json!({
            "repository": info,
            "remoteName": remote_name,
            "remoteUrl": remote_url,
            "branch": if branch.is_empty() { "main" } else { branch.as_str() },
            "status": "remote_added",
        }));
    }
    let push = run_process(
        "git",
        &[
            "push",
            "--set-upstream",
            "--",
            remote_name.as_str(),
            branch.as_str(),
        ]
        .map(str::to_owned),
        Some(&cwd),
        &[],
        PROCESS_TIMEOUT,
    )
    .await
    .map_err(|error| source_repository_error(provider, "publishRepository", error.detail))?;
    if push.code != 0 {
        return Err(source_repository_error(
            provider,
            "publishRepository",
            format!(
                "Created {repository} and added it as remote \"{remote_name}\", but the push failed. Fix the problem, then push again."
            ),
        ));
    }
    Ok(json!({
        "repository": info,
        "remoteName": remote_name,
        "remoteUrl": remote_url,
        "branch": branch,
        "status": "pushed",
    }))
}

#[derive(Debug, Clone)]
struct PendingSignIn {
    device_code: String,
    interval_ms: u64,
    expires_at_ms: u64,
    cancelled: bool,
    token: Option<String>,
}

/// Posts an OAuth device-flow form. These endpoints are anonymous: no stored token is attached, and
/// `Accept: application/json` makes GitHub answer in JSON rather than a form body.
async fn form_post(
    host: &str,
    path: &str,
    form: &[(&str, String)],
    operation: &str,
) -> Result<ForgeResponse, ForgeError> {
    let host = validate_host(host)?;
    let mut url = if configured_api_base().is_some() {
        api_base(&host)?
    } else {
        Url::parse(&format!("https://{host}"))
            .map_err(|_| ForgeError::new(operation, "The sign-in endpoint is invalid."))?
    };
    url.set_path(path);
    url.set_query(None);
    let encoded = form
        .iter()
        .map(|(key, value)| format!("{}={}", encode_segment(key), encode_segment(value)))
        .collect::<Vec<_>>()
        .join("&");
    send_request(
        "POST",
        url,
        &host,
        Some((
            Bytes::from(encoded.into_bytes()),
            "application/x-www-form-urlencoded",
        )),
        operation,
        Credential::Anonymous,
    )
    .await
}

fn no_sign_in_state(provider: &str, host: &str) -> RpcFailure {
    sign_in_error(
        provider,
        host,
        "failed",
        "Sign-in state is unavailable on this server.",
    )
}

async fn sign_in_start(input: SignInInput) -> Result<Value, RpcFailure> {
    if input.provider != "github" {
        return Err(sign_in_error(
            &input.provider,
            &input.host,
            "unsupported",
            "This provider does not support app sign-in here.",
        ));
    }
    let host = validate_host(&input.host)
        .map_err(|error| sign_in_error(&input.provider, &input.host, "failed", error.detail))?;
    if host != "github.com" {
        return Err(sign_in_error(
            &input.provider,
            &host,
            "unsupported",
            "App sign-in is only available for github.com.",
        ));
    }
    let client_id = std::env::var("T3_GITHUB_APP_CLIENT_ID")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            sign_in_error(
                &input.provider,
                &host,
                "unsupported",
                "GitHub app sign-in is not configured on this server.",
            )
        })?;
    let response = form_post(
        &host,
        "/login/device/code",
        &[
            ("client_id", client_id),
            ("scope", "repo read:org".to_owned()),
        ],
        "signInStart",
    )
    .await
    .map_err(|error| sign_in_error(&input.provider, &host, "failed", error.detail))?;
    let body = &response.body;
    let (Some(device_code), Some(user_code), Some(verification), Some(expires)) = (
        body.get("device_code").and_then(Value::as_str),
        body.get("user_code").and_then(Value::as_str),
        body.get("verification_uri").and_then(Value::as_str),
        body.get("expires_in").and_then(Value::as_u64),
    ) else {
        return Err(sign_in_error(
            &input.provider,
            &host,
            "failed",
            "GitHub did not start a device sign-in.",
        ));
    };
    let expires_at = now_millis() + expires.saturating_mul(1000);
    let interval = body
        .get("interval")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .max(1)
        * 1000;
    let pending = PendingSignIn {
        device_code: device_code.to_owned(),
        interval_ms: interval,
        expires_at_ms: expires_at,
        cancelled: false,
        token: None,
    };
    with_forge_state(|state| lock(&state.sign_ins).insert(host.clone(), pending))
        .ok_or_else(|| no_sign_in_state(&input.provider, &host))?;
    Ok(json!({
        "userCode": user_code,
        "verificationUri": verification,
        "expiresAt": expires_at,
    }))
}

async fn sign_in_wait(input: SignInInput) -> Result<Value, RpcFailure> {
    let host = validate_host(&input.host)
        .map_err(|error| sign_in_error(&input.provider, &input.host, "failed", error.detail))?;
    loop {
        let pending = with_forge_state(|state| lock(&state.sign_ins).get(&host).cloned())
            .ok_or_else(|| no_sign_in_state(&input.provider, &host))?
            .ok_or_else(|| {
                sign_in_error(
                    &input.provider,
                    &host,
                    "not-started",
                    "No sign-in has been started.",
                )
            })?;
        if pending.cancelled {
            return Err(sign_in_error(
                &input.provider,
                &host,
                "cancelled",
                "The sign-in was cancelled.",
            ));
        }
        if let Some(token) = pending.token {
            with_forge_state(|state| lock(&state.sign_in_tokens).insert(host.clone(), token));
            let viewer = forge_request("GET", &host, "/user", &[], None, "signInWait")
                .await
                .map_err(|error| sign_in_error(&input.provider, &host, "failed", error.detail))?;
            let account = viewer
                .body
                .get("login")
                .and_then(Value::as_str)
                .unwrap_or("github-user");
            return Ok(json!({ "account": account }));
        }
        if now_millis() >= pending.expires_at_ms {
            return Err(sign_in_error(
                &input.provider,
                &host,
                "expired",
                "The sign-in code expired.",
            ));
        }
        tokio::time::sleep(Duration::from_millis(pending.interval_ms.min(5_000))).await;
        let client_id = std::env::var("T3_GITHUB_APP_CLIENT_ID").unwrap_or_default();
        let response = form_post(
            &host,
            "/login/oauth/access_token",
            &[
                ("client_id", client_id),
                ("device_code", pending.device_code.clone()),
                (
                    "grant_type",
                    "urn:ietf:params:oauth:grant-type:device_code".to_owned(),
                ),
            ],
            "signInWait",
        )
        .await;
        if let Ok(response) = response {
            if let Some(token) = response.body.get("access_token").and_then(Value::as_str) {
                with_forge_state(|state| {
                    if let Some(entry) = lock(&state.sign_ins).get_mut(&host) {
                        entry.token = Some(token.to_owned());
                    }
                });
            } else if matches!(
                response.body.get("error").and_then(Value::as_str),
                Some("access_denied" | "expired_token")
            ) {
                return Err(sign_in_error(
                    &input.provider,
                    &host,
                    "denied",
                    "The sign-in was denied or expired.",
                ));
            }
        }
    }
}

#[allow(clippy::needless_pass_by_value)]
fn sign_in_cancel(input: SignInInput) -> Result<Value, RpcFailure> {
    let host = validate_host(&input.host)
        .map_err(|error| sign_in_error(&input.provider, &input.host, "failed", error.detail))?;
    let cancelled = with_forge_state(|state| {
        lock(&state.sign_ins)
            .get_mut(&host)
            .map(|entry| entry.cancelled = true)
            .is_some()
    })
    .ok_or_else(|| no_sign_in_state(&input.provider, &host))?;
    if cancelled {
        Ok(Value::Null)
    } else {
        Err(sign_in_error(
            &input.provider,
            &host,
            "not-started",
            "No sign-in has been started.",
        ))
    }
}

/// The host and repository of an access/star request, or `None` when this server cannot answer for
/// them. These RPCs declare no forge error, so every unusable input reads as signed out or unstarred.
async fn repository_host_target(
    ctx: &Arc<ServerContext>,
    input: &RepositoryHostInput,
) -> Option<(String, String)> {
    if input.provider != "github" {
        return None;
    }
    let host = validate_host(&input.host).ok()?;
    let repository = validate_repository(&input.repository).ok()?;
    host_allowed(ctx, &host).await.then_some((host, repository))
}

async fn app_access(ctx: &Arc<ServerContext>, input: RepositoryHostInput) -> Value {
    let signed_out = json!({ "status": "signed-out" });
    let Some((host, repository)) = repository_host_target(ctx, &input).await else {
        return signed_out;
    };
    let has_token =
        with_forge_state(|state| lock(&state.sign_in_tokens).contains_key(&host)).unwrap_or(false);
    if !has_token {
        return signed_out;
    }
    // A failed installation read intentionally answers covered, matching TS: a transient forge hiccup
    // must not nag the user into a second sign-in.
    let mut covered = true;
    if let Ok(installations) = forge_request(
        "GET",
        &host,
        "/user/installations",
        &[("per_page", "100".to_owned())],
        None,
        "appAccess",
    )
    .await
    {
        covered = false;
        let owner = repository
            .split('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if let Some(items) = installations
            .body
            .get("installations")
            .and_then(Value::as_array)
        {
            for installation in items {
                let account = installation
                    .get("account")
                    .and_then(|account| account.get("login"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if installation
                    .get("repository_selection")
                    .and_then(Value::as_str)
                    == Some("all")
                    && account == owner
                {
                    covered = true;
                    break;
                }
                if let Some(id) = installation.get("id").and_then(Value::as_u64) {
                    let path = format!("/user/installations/{id}/repositories");
                    if let Ok(list) = forge_request(
                        "GET",
                        &host,
                        &path,
                        &[("per_page", "100".to_owned())],
                        None,
                        "appAccess",
                    )
                    .await
                        && let Some(repos) = list.body.get("repositories").and_then(Value::as_array)
                    {
                        covered = repos.iter().any(|repo| {
                            repo.get("full_name")
                                .and_then(Value::as_str)
                                .is_some_and(|name| name.eq_ignore_ascii_case(&repository))
                        });
                        if covered {
                            break;
                        }
                    }
                }
            }
        }
    }
    json!({ "status": if covered { "covered" } else { "not-covered" } })
}

/// `GET` reads whether the viewer starred the repository, `PUT` stars it. Any failure is `false`.
async fn star_request(ctx: &Arc<ServerContext>, input: RepositoryHostInput, method: &str) -> Value {
    let Some((host, repository)) = repository_host_target(ctx, &input).await else {
        return Value::Bool(false);
    };
    let mut parts = repository.split('/');
    let path = format!(
        "/user/starred/{}/{}",
        encode_segment(parts.next().unwrap_or_default()),
        encode_segment(parts.next().unwrap_or_default())
    );
    let body = (method == "PUT").then(|| json!({}));
    let result = forge_request(method, &host, &path, &[], body, "star").await;
    Value::Bool(matches!(result, Ok(response) if response.status == 204))
}

/// Adds the nine source-control methods to `router`.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    macro_rules! method {
        ($router:ident, $name:literal, |$ctx:ident, $context:ident, $payload:ident: $input:ty| $body:block) => {{
            let shared = Arc::clone(ctx);
            $router.typed_unary($name, move |$context, $payload: $input| {
                let $ctx = Arc::clone(&shared);
                async move {
                    let state = forge_state(&$ctx);
                    in_forge_scope(state, async move $body).await
                }
            })
        }};
    }
    let router = method!(
        router,
        "sourceControl.lookupRepository",
        |ctx, context, payload: LookupInput| {
            let may_read_any_folder = context
                .session
                .scopes
                .contains(&t3_contracts::auth::AuthEnvironmentScope::FilesystemRead);
            lookup_repository(&ctx, payload, may_read_any_folder).await
        }
    );
    let router = method!(
        router,
        "sourceControl.cloneRepository",
        |ctx, _context, payload: CloneInput| { clone_repository(&ctx, payload).await }
    );
    let router = method!(
        router,
        "sourceControl.publishRepository",
        |ctx, _context, payload: PublishInput| { publish_repository(&ctx, payload).await }
    );
    let router = method!(
        router,
        "sourceControl.signInStart",
        |ctx, _context, payload: SignInInput| {
            let _ = &ctx;
            sign_in_start(payload).await
        }
    );
    let router = method!(
        router,
        "sourceControl.signInWait",
        |ctx, _context, payload: SignInInput| {
            let _ = &ctx;
            sign_in_wait(payload).await
        }
    );
    let router = method!(
        router,
        "sourceControl.signInCancel",
        |ctx, _context, payload: SignInInput| {
            let _ = &ctx;
            sign_in_cancel(payload)
        }
    );
    let router = method!(
        router,
        "sourceControl.appAccess",
        |ctx, _context, payload: RepositoryHostInput| {
            Ok::<_, RpcFailure>(app_access(&ctx, payload).await)
        }
    );
    let router = method!(
        router,
        "sourceControl.starred",
        |ctx, _context, payload: RepositoryHostInput| {
            Ok::<_, RpcFailure>(star_request(&ctx, payload, "GET").await)
        }
    );
    method!(
        router,
        "sourceControl.star",
        |ctx, _context, payload: RepositoryHostInput| {
            Ok::<_, RpcFailure>(star_request(&ctx, payload, "PUT").await)
        }
    )
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt as _;

    use super::*;

    #[tokio::test]
    async fn device_flow_posts_never_carry_a_stored_token_and_ask_for_json() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        set_github_api_base_url_override_for_tests(Some(format!("http://{addr}")));
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut buffer = vec![0; 16 * 1024];
            let read = socket.read(&mut buffer).await.expect("read");
            socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}")
                .await
                .expect("write");
            String::from_utf8_lossy(&buffer[..read]).to_ascii_lowercase()
        });
        let state = Arc::new(ForgeState::default());
        lock(&state.sign_in_tokens).insert("github.com".to_owned(), "gho_stored".to_owned());
        in_forge_scope(
            state,
            form_post(
                "github.com",
                "/login/device/code",
                &[("client_id", "client".to_owned())],
                "signInStart",
            ),
        )
        .await
        .expect("device code post");
        let request = server.await.expect("server");
        set_github_api_base_url_override_for_tests(None);
        assert!(request.starts_with("post /login/device/code "), "{request}");
        assert!(!request.contains("authorization:"), "{request}");
        assert!(!request.contains("gho_stored"), "{request}");
        assert!(
            request.contains("accept: application/json\r\n"),
            "{request}"
        );
    }

    #[tokio::test]
    async fn sign_in_tokens_belong_to_one_server_instance() {
        let first = Arc::new(ForgeState::default());
        let second = Arc::new(ForgeState::default());
        lock(&first.sign_in_tokens).insert("github.com".to_owned(), "token-first".to_owned());
        let read = || async {
            with_forge_state(|state| lock(&state.sign_in_tokens).get("github.com").cloned())
                .flatten()
        };
        assert_eq!(
            in_forge_scope(first, read()).await.as_deref(),
            Some("token-first")
        );
        assert_eq!(in_forge_scope(second, read()).await, None);
        assert_eq!(read().await, None, "no instance, no stored credentials");
    }
}
