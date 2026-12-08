//! Wave 4A end to end over a real listener: orchestration queries, project creation, project
//! favicons, chat attachments and server diagnostics, each through the WebSocket RPC transport or
//! the authenticated HTTP routes, including scope denials for a read-only session.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use t3_contracts::EnvironmentId;
use t3_contracts::auth::AuthEnvironmentScope;
use t3_contracts::base::WireString as _;
use t3_rpc::auth::AuthConfig;
use t3_rpc::ws::RpcState;
use t3_server::handlers::{ConfigInputs, ServerContext, build_server_config, rpc_router};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

const FULL_ACCESS: [AuthEnvironmentScope; 6] = [
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::SettingsWrite,
    AuthEnvironmentScope::EnvironmentMaintain,
    AuthEnvironmentScope::DiagnosticsRead,
    AuthEnvironmentScope::FilesystemRead,
];
const READ_ONLY: [AuthEnvironmentScope; 1] = [AuthEnvironmentScope::OrchestrationRead];
/// `OrchestrationProtocolHeaders`, which every `/api/orchestration` route requires.
const PROTOCOL: (&str, &str) = ("x-t3-orchestration-protocol", "2");
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
];

struct Server {
    home: tempfile::TempDir,
    addr: SocketAddr,
    full: String,
    read_only: String,
    full_bearer: String,
    read_only_bearer: String,
    /// The bearer of a session with no orchestration scope at all.
    no_scope_bearer: String,
    /// The bearer of a session that may operate orchestration but not write settings.
    operate_bearer: String,
}

fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis(),
    )
    .expect("millis")
}

async fn start() -> Server {
    let home = tempfile::tempdir().expect("tempdir");
    let paths = t3_server::bootstrap::derive_server_paths(home.path());
    std::fs::create_dir_all(&paths.state_dir).expect("state dir");
    let mut conn = rusqlite::Connection::open(&paths.db_path).expect("open db");
    t3_sqlite::migrations::run_all(&mut conn).expect("migrate");
    drop(conn);

    let pool = Arc::new(t3_sqlite::pool::SqlitePool::open(&paths.db_path, 2).expect("pool"));
    let config = build_server_config(&ConfigInputs {
        environment_id: EnvironmentId::decode("env-wave4a").expect("environment id"),
        host: "127.0.0.1".to_owned(),
        desktop: false,
        cwd: home.path().display().to_string(),
        keybindings_config_path: paths.keybindings_config_path.clone(),
        logs_dir: paths.logs_dir.clone(),
        database_migration: None,
    })
    .expect("config");
    let auth = t3_server::auth::open_auth_store(&paths, AuthConfig::default()).expect("auth");
    let issue = |scopes: &[AuthEnvironmentScope]| {
        auth.issue_session("wave4a-test", scopes, 3_600_000, None, now_ms())
            .expect("session")
    };
    let ticket = |scopes: &[AuthEnvironmentScope]| {
        let issued = issue(scopes);
        auth.issue_ws_ticket(&issued.session, None, now_ms())
            .expect("ticket")
            .ticket
    };
    let (full, read_only) = (ticket(&FULL_ACCESS), ticket(&READ_ONLY));
    let full_bearer = issue(&FULL_ACCESS).access_token;
    let read_only_bearer = issue(&READ_ONLY).access_token;
    let no_scope_bearer = issue(&[AuthEnvironmentScope::TerminalRead]).access_token;
    let operate_bearer = issue(&[
        AuthEnvironmentScope::OrchestrationRead,
        AuthEnvironmentScope::OrchestrationOperate,
    ])
    .access_token;
    let ctx = Arc::new(ServerContext {
        pool,
        config,
        paths,
        desktop_readiness_secret: None,
        shell_bus: Arc::new(t3_server::shell_bus::ShellBus::new()),
        terminals: Arc::new(t3_pty::manager::TerminalManager::new()),
        effects_available: Arc::new(tokio::sync::Notify::new()),
        asset_signing_key: Arc::new(std::sync::OnceLock::new()),
        preview_state: Arc::new(t3_server::handlers_preview::PreviewState::default()),
        device_state: Arc::new(t3_server::handlers_device::DeviceState::default()),
        guest_signing_key: Arc::new(std::sync::OnceLock::new()),
        peer_http: Arc::new(t3_server::handlers_peer_links::PeerHttp::default()),
        web_dist: None,
    });
    let rpc = RpcState {
        auth: Arc::new(auth),
        router: Arc::new(rpc_router(&ctx)),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("address");
    let app = t3_server::http::app(ctx, rpc);
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    Server {
        home,
        addr,
        full,
        read_only,
        full_bearer,
        read_only_bearer,
        no_scope_bearer,
        operate_bearer,
    }
}

async fn connect(server: &Server, ticket: &str) -> Ws {
    let url = format!(
        "ws://{}/ws?orchestrationProtocol=2&wsTicket={ticket}",
        server.addr
    );
    connect_async(url).await.expect("connect").0
}

fn request_id(method: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{method}-{next}")
}

/// One unary call: the `Exit` frame's `exit` value.
async fn call(ws: &mut Ws, method: &str, payload: Value) -> Value {
    let id = request_id(method);
    let request =
        json!({ "_tag": "Request", "id": id, "tag": method, "payload": payload, "headers": [] });
    ws.send(Message::Text(request.to_string().into()))
        .await
        .expect("send");
    loop {
        let message = tokio::time::timeout(Duration::from_secs(30), ws.next())
            .await
            .expect("reply in time")
            .expect("open socket")
            .expect("frame");
        let Message::Text(text) = message else {
            continue;
        };
        let frame: Value = serde_json::from_str(&text).expect("json frame");
        if frame["_tag"] == "Exit" && frame["requestId"] == id {
            return frame["exit"].clone();
        }
    }
}

/// Opens a stream and returns its first `Chunk` value (or the `Exit` when it ends first).
async fn first_chunk(ws: &mut Ws, method: &str, payload: Value) -> Value {
    let id = request_id(method);
    let request =
        json!({ "_tag": "Request", "id": id, "tag": method, "payload": payload, "headers": [] });
    ws.send(Message::Text(request.to_string().into()))
        .await
        .expect("send");
    loop {
        let message = tokio::time::timeout(Duration::from_secs(30), ws.next())
            .await
            .expect("chunk in time")
            .expect("open socket")
            .expect("frame");
        let Message::Text(text) = message else {
            continue;
        };
        let frame: Value = serde_json::from_str(&text).expect("json frame");
        if frame["requestId"] != id {
            continue;
        }
        match frame["_tag"].as_str() {
            Some("Chunk") => {
                let ack = json!({ "_tag": "Ack", "requestId": id });
                ws.send(Message::Text(ack.to_string().into()))
                    .await
                    .expect("ack");
                return frame["values"][0].clone();
            }
            Some("Exit") => return frame["exit"].clone(),
            _ => {}
        }
    }
}

fn success(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Success", "case success, got {exit}");
    &exit["value"]
}

fn failure(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Failure", "case failure, got {exit}");
    &exit["cause"][0]
}

fn assert_scope_denied(exit: &Value, scope: &str, method: &str) {
    let cause = failure(exit);
    assert_eq!(cause["_tag"], "Fail", "case {method} denial cause {cause}");
    assert_eq!(
        cause["error"]["_tag"], "EnvironmentAuthorizationError",
        "case {method} {cause}"
    );
    assert_eq!(
        cause["error"]["requiredPermission"], scope,
        "case {method} {cause}"
    );
}

struct HttpReply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpReply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|error| {
            panic!(
                "case json body ({error}): {}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }
}

/// One HTTP/1.1 exchange with optional extra headers; the body is sent with a Content-Length.
async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> HttpReply {
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.expect("head");
    stream.write_all(body).await.expect("body");
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw).await;
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response head");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("status line");
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect();
    let mut body = raw[split + 4..].to_vec();
    let is_chunked = headers.iter().any(|(key, value)| {
        key.eq_ignore_ascii_case("transfer-encoding") && value.eq_ignore_ascii_case("chunked")
    });
    if is_chunked {
        body = dechunk(&body);
    }
    HttpReply {
        status,
        headers,
        body,
    }
}

fn dechunk(mut raw: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    while let Some(end) = raw.windows(2).position(|window| window == b"\r\n") {
        let size = usize::from_str_radix(std::str::from_utf8(&raw[..end]).expect("size"), 16)
            .expect("hex size");
        if size == 0 {
            break;
        }
        body.extend_from_slice(&raw[end + 2..end + 2 + size]);
        raw = &raw[end + 2 + size + 2..];
    }
    body
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

/// Registers `root` as an active project through `projects.mutate`.
async fn create_project(ws: &mut Ws, project_id: &str, root: &Path) {
    let exit = call(
        ws,
        "projects.mutate",
        json!({
            "type": "project.create",
            "commandId": format!("command-{project_id}"),
            "projectId": project_id,
            "title": project_id,
            "workspaceRoot": root.display().to_string(),
        }),
    )
    .await;
    success(&exit);
}

fn workspace(server: &Server, name: &str) -> PathBuf {
    let root = server.home.path().join(name);
    std::fs::create_dir_all(&root).expect("workspace");
    std::fs::canonicalize(root).expect("canonical workspace")
}

// ── Scope denials ────────────────────────────────────────────────────

#[tokio::test]
async fn a_read_only_session_is_denied_every_mutating_or_diagnostic_method() {
    let server = start().await;
    let mut ws = connect(&server, &server.read_only).await;
    let cases = [
        (
            "orchestration.forceStopThread",
            json!({ "threadId": "thread-1" }),
            "orchestration:operate",
        ),
        ("projects.ensureScratch", json!({}), "orchestration:operate"),
        (
            "projects.createNew",
            json!({ "name": "fresh" }),
            "orchestration:operate",
        ),
        (
            "projects.createFromThread",
            json!({ "threadId": "thread-1" }),
            "orchestration:operate",
        ),
        (
            "assets.persistChatAttachments",
            json!({ "threadId": "thread-1", "messageId": "message-1", "attachments": [] }),
            "orchestration:operate",
        ),
        (
            "server.reclaimDatabaseSpace",
            json!({}),
            "environment:maintain",
        ),
        ("server.runStorageCleanup", json!({}), "settings:write"),
        (
            "server.checkOtlpEndpoint",
            json!({ "url": "http://127.0.0.1:1/v1/traces" }),
            "settings:write",
        ),
        ("server.getUsageSummary", json!({}), "diagnostics:read"),
        (
            "server.getProcessDiagnostics",
            json!({}),
            "diagnostics:read",
        ),
        (
            "server.getProcessResourceHistory",
            json!({}),
            "diagnostics:read",
        ),
        (
            "server.getResourceTelemetryHistory",
            json!({}),
            "diagnostics:read",
        ),
        ("server.getTraceDiagnostics", json!({}), "diagnostics:read"),
    ];
    let mut checked = 0;
    for (method, payload, scope) in cases {
        let exit = call(&mut ws, method, payload).await;
        assert_scope_denied(&exit, scope, method);
        checked += 1;
    }
    assert_eq!(checked, 13);
}

#[tokio::test]
async fn every_new_method_is_registered() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    // An unregistered method dies with "not served by this server yet"; a registered one never
    // does, whatever its payload.
    let methods = [
        "orchestration.getTurnItem",
        "orchestration.getThreadFamily",
        "orchestration.getThreadLinkMetadata",
        "orchestration.getOlderSettledThreads",
        "orchestration.getWorktreeThreadIds",
        "orchestration.getNativeChildWork",
        "orchestration.searchThread",
        "orchestration.searchThreads",
        "orchestration.forceStopThread",
        "projects.ensureScratch",
        "projects.createNew",
        "projects.createFromThread",
        "assets.persistChatAttachments",
        "server.reclaimDatabaseSpace",
        "server.runStorageCleanup",
        "server.getUsageSummary",
        "server.getProcessDiagnostics",
        "server.getProcessResourceHistory",
        "server.getResourceTelemetryHistory",
        "server.getProviderRuntimeModeLimits",
        "server.getTraceDiagnostics",
        "server.checkOtlpEndpoint",
    ];
    for method in methods {
        let exit = call(&mut ws, method, json!({ "__probe": true })).await;
        let text = exit.to_string();
        assert!(
            !text.contains("not served by this server yet")
                && !text.contains("Unknown request tag"),
            "case {method} is not registered: {text}"
        );
    }
}

// ── HTTP authentication ──────────────────────────────────────────────

#[tokio::test]
async fn the_new_http_routes_need_a_credential_and_the_read_scope() {
    let server = start().await;
    let routes = [
        ("GET", "/api/orchestration/shell"),
        ("GET", "/api/orchestration/threads/thread-1"),
        ("GET", "/api/orchestration/threads/thread-1/bounded"),
        (
            "GET",
            "/api/orchestration/threads/thread-1/history?cursor=c",
        ),
        ("GET", "/api/orchestration/threads/thread-1/transcript"),
        ("GET", "/api/projects"),
        ("POST", "/api/projects/mutate"),
    ];
    for (method, path) in routes {
        let reply = http(
            server.addr,
            method,
            path,
            &[("Content-Type", "application/json"), PROTOCOL],
            b"{}",
        )
        .await;
        assert_eq!(reply.status, 401, "case {method} {path} without credential");
        let no_scope = bearer(&server.no_scope_bearer);
        let reply = http(
            server.addr,
            method,
            path,
            &[
                ("Authorization", no_scope.as_str()),
                ("Content-Type", "application/json"),
                PROTOCOL,
            ],
            b"{}",
        )
        .await;
        assert_eq!(
            reply.status,
            403,
            "case {method} {path} without the scope: {}",
            String::from_utf8_lossy(&reply.body)
        );
        assert_eq!(
            reply.header("cache-control"),
            Some("no-store"),
            "case {method} {path} 403 is not cacheable"
        );
        assert_eq!(
            reply.header("pragma"),
            Some("no-cache"),
            "case {method} {path}"
        );
    }
}

// ── Project favicons ─────────────────────────────────────────────────

async fn favicon_url(ws: &mut Ws, root: &Path) -> Value {
    call(
        ws,
        "assets.createUrl",
        json!({ "resource": { "_tag": "project-favicon", "cwd": root.display().to_string() } }),
    )
    .await
}

#[tokio::test]
async fn a_project_favicon_is_signed_and_served_as_a_confined_image() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let root = workspace(&server, "favicon-app");
    std::fs::create_dir_all(root.join("public")).expect("public");
    std::fs::write(root.join("public/favicon.png"), PNG).expect("favicon");
    create_project(&mut ws, "project-favicon", &root).await;

    let exit = favicon_url(&mut ws, &root).await;
    let value = success(&exit);
    let url = value["relativeUrl"].as_str().expect("relative url");
    assert!(url.starts_with("/api/assets/"), "case url {url}");
    assert!(url.ends_with("-favicon.png"), "case versioned name {url}");
    let expires_at = value["expiresAt"].as_i64().expect("expiry");
    assert_eq!(expires_at % (30 * 60 * 1000), 0, "case bucketed expiry");

    let reply = http(server.addr, "GET", url, &[], b"").await;
    assert_eq!(reply.status, 200, "case served favicon");
    assert_eq!(reply.body, PNG);
    assert_eq!(reply.header("content-type"), Some("image/png"));
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    assert!(
        reply
            .header("content-security-policy")
            .is_some_and(|csp| csp.contains("default-src 'none'")),
        "case csp {:?}",
        reply.headers
    );

    // A tampered token is never served.
    let tampered = url.replacen("/api/assets/", "/api/assets/x", 1);
    let reply = http(server.addr, "GET", &tampered, &[], b"").await;
    assert_eq!(reply.status, 404, "case tampered token");
}

#[tokio::test]
async fn a_project_without_a_favicon_gets_the_fallback_marker() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let root = workspace(&server, "plain-app");
    create_project(&mut ws, "project-plain", &root).await;
    let exit = favicon_url(&mut ws, &root).await;
    let url = success(&exit)["relativeUrl"]
        .as_str()
        .expect("url")
        .to_owned();
    assert!(
        url.ends_with("/project-favicon-missing"),
        "case marker {url}"
    );
    let reply = http(server.addr, "GET", &url, &[], b"").await;
    assert_eq!(reply.status, 404, "case the marker serves nothing");
}

#[tokio::test]
async fn a_favicon_symlink_out_of_the_workspace_is_never_signed_or_served() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let outside = workspace(&server, "outside");
    std::fs::write(outside.join("secret.png"), PNG).expect("outside file");
    let root = workspace(&server, "escape-app");
    std::os::unix::fs::symlink(outside.join("secret.png"), root.join("favicon.png"))
        .expect("symlink");
    create_project(&mut ws, "project-escape", &root).await;
    let exit = favicon_url(&mut ws, &root).await;
    let url = success(&exit)["relativeUrl"]
        .as_str()
        .expect("url")
        .to_owned();
    assert!(
        url.ends_with("/project-favicon-missing"),
        "case the escaping link is skipped: {url}"
    );
}

#[tokio::test]
async fn a_favicon_for_an_unknown_project_is_a_typed_failure() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let root = workspace(&server, "unregistered");
    let exit = favicon_url(&mut ws, &root).await;
    assert_eq!(
        failure(&exit)["error"]["_tag"],
        "AssetWorkspaceContextNotFoundError"
    );
}

#[tokio::test]
async fn a_favicon_token_repointed_outside_the_workspace_is_refused_at_request_time() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let outside = workspace(&server, "outside-late");
    std::fs::write(outside.join("other.png"), PNG).expect("outside file");
    let root = workspace(&server, "swap-app");
    std::fs::write(root.join("favicon.png"), PNG).expect("favicon");
    create_project(&mut ws, "project-swap", &root).await;
    let exit = favicon_url(&mut ws, &root).await;
    let url = success(&exit)["relativeUrl"]
        .as_str()
        .expect("url")
        .to_owned();
    std::fs::remove_file(root.join("favicon.png")).expect("remove");
    std::os::unix::fs::symlink(outside.join("other.png"), root.join("favicon.png"))
        .expect("symlink");
    let reply = http(server.addr, "GET", &url, &[], b"").await;
    assert_eq!(reply.status, 404, "case the swapped link is refused");
}

#[tokio::test]
async fn a_read_only_session_may_sign_a_favicon_url() {
    let server = start().await;
    let mut full = connect(&server, &server.full).await;
    let root = workspace(&server, "readable-app");
    std::fs::write(root.join("favicon.png"), PNG).expect("favicon");
    create_project(&mut full, "project-readable", &root).await;
    let mut read_only = connect(&server, &server.read_only).await;
    let exit = favicon_url(&mut read_only, &root).await;
    assert!(success(&exit)["relativeUrl"].is_string());
    let _ = (&server.full_bearer, &server.read_only_bearer);
    let _ = first_chunk;
}

// ── Orchestration queries and HTTP reads ─────────────────────────────

/// One settled thread row with its lineage and worktree, the way the projection stores it.
fn seed_thread(server: &Server, thread_id: &str, title: &str, worktree: &str) {
    let paths = t3_server::bootstrap::derive_server_paths(server.home.path());
    let conn = rusqlite::Connection::open(&paths.db_path).expect("open db");
    let at = "2026-01-01T00:00:00.000Z";
    let payload = json!({
        "id": thread_id,
        "title": title,
        "createdAt": at,
        "updatedAt": at,
        "lineage": { "rootThreadId": thread_id, "parentThreadId": null },
        "worktreePath": worktree,
        "settledAt": at,
        "settledOverride": "settled",
    });
    conn.execute(
        "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, \
         default_provider, runtime_mode, interaction_mode, created_at, updated_at, archived_at, \
         payload_json) VALUES (?1, 'project-1', ?2, 'codex', 'full-access', 'default', ?3, ?3, \
         NULL, ?4)",
        rusqlite::params![thread_id, title, at, payload.to_string()],
    )
    .expect("thread");
}

#[tokio::test]
async fn orchestration_queries_answer_from_the_seeded_projection() {
    let server = start().await;
    seed_thread(
        &server,
        "thread-alpha",
        "Alpha search target",
        "/work/alpha",
    );
    let mut ws = connect(&server, &server.read_only).await;

    let family = call(
        &mut ws,
        "orchestration.getThreadFamily",
        json!({ "threadId": "thread-alpha" }),
    )
    .await;
    let threads = success(&family)["threads"].as_array().expect("threads");
    assert!(
        threads.iter().any(|thread| thread["id"] == "thread-alpha"),
        "case family {family}"
    );

    let worktree = call(
        &mut ws,
        "orchestration.getWorktreeThreadIds",
        json!({ "worktreePath": "/work/alpha" }),
    )
    .await;
    assert_eq!(success(&worktree)["threadIds"], json!(["thread-alpha"]));
    let other = call(
        &mut ws,
        "orchestration.getWorktreeThreadIds",
        json!({ "worktreePath": "/work/none" }),
    )
    .await;
    assert_eq!(success(&other)["threadIds"], json!([]));

    let metadata = call(
        &mut ws,
        "orchestration.getThreadLinkMetadata",
        json!({ "threadIds": ["thread-alpha"] }),
    )
    .await;
    assert_eq!(
        success(&metadata)["thread-alpha"]["title"],
        "Alpha search target",
        "case metadata {metadata}"
    );

    // The RPC returns message hits only; title-only pickers get none (clients rank titles).
    let titles_only = call(
        &mut ws,
        "orchestration.searchThreads",
        json!({ "query": "Alpha", "titlesOnly": true }),
    )
    .await;
    assert_eq!(success(&titles_only), &json!({ "matches": [] }));
    let messages = call(
        &mut ws,
        "orchestration.searchThreads",
        json!({ "query": "Alpha" }),
    )
    .await;
    assert!(success(&messages)["matches"].is_array(), "case {messages}");

    let older = call(
        &mut ws,
        "orchestration.getOlderSettledThreads",
        json!({ "before": { "settledAt": "2100-01-01T00:00:00.000Z" }, "limit": 10 }),
    )
    .await;
    assert!(success(&older).is_object(), "case older {older}");

    let child_work = call(
        &mut ws,
        "orchestration.getNativeChildWork",
        json!({ "threadId": "thread-alpha" }),
    )
    .await;
    assert!(
        success(&child_work).is_object(),
        "case child work {child_work}"
    );

    let missing = call(
        &mut ws,
        "orchestration.getTurnItem",
        json!({ "threadId": "thread-missing", "itemId": "item-1" }),
    )
    .await;
    assert_eq!(
        failure(&missing)["error"]["_tag"],
        "OrchestrationV2GetThreadProjectionError",
        "case {missing}"
    );
}

#[tokio::test]
async fn orchestration_http_reads_serve_the_projection_to_a_bearer() {
    let server = start().await;
    seed_thread(&server, "thread-http", "HTTP thread", "/work/http");
    let token = bearer(&server.read_only_bearer);
    let headers = [
        ("Authorization", token.as_str()),
        ("x-t3-orchestration-protocol", "2"),
    ];
    let shell = http(
        server.addr,
        "GET",
        "/api/orchestration/shell",
        &headers,
        b"",
    )
    .await;
    assert_eq!(shell.status, 200, "case shell");
    assert!(
        shell.json().to_string().contains("thread-http"),
        "case shell lists the thread"
    );
    for path in [
        "/api/orchestration/threads/thread-http",
        "/api/orchestration/threads/thread-http/bounded",
        "/api/orchestration/threads/thread-http/transcript",
    ] {
        let reply = http(server.addr, "GET", path, &headers, b"").await;
        assert_eq!(
            reply.status,
            200,
            "case {path}: {}",
            String::from_utf8_lossy(&reply.body)
        );
        assert!(reply.json().is_object(), "case {path} is a JSON object");
    }
    let missing = http(
        server.addr,
        "GET",
        "/api/orchestration/threads/thread-missing",
        &headers,
        b"",
    )
    .await;
    assert_eq!(missing.status, 404, "case unknown thread");
}

// ── Projects ─────────────────────────────────────────────────────────

#[tokio::test]
async fn projects_scratch_and_named_creation_stay_in_the_managed_home() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let home = std::fs::canonicalize(server.home.path()).expect("home");

    let first = call(&mut ws, "projects.ensureScratch", json!({})).await;
    let second = call(&mut ws, "projects.ensureScratch", json!({})).await;
    assert_eq!(
        success(&first)["projectId"],
        success(&second)["projectId"],
        "case scratch is idempotent"
    );

    let created = call(
        &mut ws,
        "projects.createNew",
        json!({ "name": "Fresh App" }),
    )
    .await;
    let root = PathBuf::from(
        success(&created)["workspaceRoot"]
            .as_str()
            .expect("workspace root"),
    );
    assert!(root.is_dir(), "case the folder exists: {}", root.display());
    assert!(
        std::fs::canonicalize(&root)
            .expect("canonical root")
            .starts_with(&home),
        "case confined to the managed home: {}",
        root.display()
    );
    for name in ["", "   ", "../escape", "nul\u{0}byte"] {
        let refused = call(&mut ws, "projects.createNew", json!({ "name": name })).await;
        assert_eq!(refused["_tag"], "Failure", "case createNew {name:?}");
    }
    assert!(!home.parent().expect("parent").join("escape").exists());

    let promoted = call(
        &mut ws,
        "projects.createFromThread",
        json!({ "threadId": "thread-missing" }),
    )
    .await;
    assert_eq!(
        failure(&promoted)["error"]["_tag"],
        "OrchestrationDispatchCommandError",
        "case {promoted}"
    );
}

#[tokio::test]
async fn persisted_chat_attachments_land_decoded_in_the_attachments_dir() {
    use base64::Engine as _;
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let data_url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(PNG)
    );
    let exit = call(
        &mut ws,
        "assets.persistChatAttachments",
        json!({
            "threadId": "thread-attach",
            "messageId": "message-1",
            "attachments": [{
                "type": "image",
                "name": "pixel.png",
                "mimeType": "image/png",
                "sizeBytes": PNG.len(),
                "dataUrl": data_url,
            }],
        }),
    )
    .await;
    let attachments = success(&exit)["attachments"]
        .as_array()
        .expect("attachments")
        .clone();
    assert_eq!(attachments.len(), 1, "case {exit}");
    let paths = t3_server::bootstrap::derive_server_paths(server.home.path());
    let stored: Vec<_> = std::fs::read_dir(paths.state_dir.join("attachments"))
        .expect("attachments dir")
        .filter_map(Result::ok)
        .map(|entry| std::fs::read(entry.path()).expect("read"))
        .collect();
    assert!(
        stored.iter().any(|bytes| bytes == PNG),
        "case decoded bytes"
    );

    let refused = call(
        &mut ws,
        "assets.persistChatAttachments",
        json!({
            "threadId": "thread-attach",
            "messageId": "message-2",
            "attachments": [{
                "type": "image",
                "name": "page.html",
                "mimeType": "text/html",
                "sizeBytes": 4,
                "dataUrl": "data:text/html;base64,PGI+",
            }],
        }),
    )
    .await;
    assert_eq!(refused["_tag"], "Failure", "case a non-image is refused");
}

#[tokio::test]
async fn projects_http_routes_list_and_mutate_through_a_bearer() {
    let server = start().await;
    let root = workspace(&server, "http-project");
    let full = bearer(&server.full_bearer);
    let body = json!({
        "type": "project.create",
        "commandId": "command-http-project",
        "projectId": "project-http",
        "title": "HTTP project",
        "workspaceRoot": root.display().to_string(),
    })
    .to_string();
    let created = http(
        server.addr,
        "POST",
        "/api/projects/mutate",
        &[
            ("Authorization", full.as_str()),
            ("Content-Type", "application/json"),
        ],
        body.as_bytes(),
    )
    .await;
    assert_eq!(
        created.status,
        200,
        "case mutate: {}",
        String::from_utf8_lossy(&created.body)
    );
    let read_only = bearer(&server.read_only_bearer);
    let denied = http(
        server.addr,
        "POST",
        "/api/projects/mutate",
        &[
            ("Authorization", read_only.as_str()),
            ("Content-Type", "application/json"),
        ],
        body.as_bytes(),
    )
    .await;
    assert_eq!(denied.status, 403, "case a read-only bearer cannot mutate");
    let listed = http(
        server.addr,
        "GET",
        "/api/projects",
        &[("Authorization", read_only.as_str())],
        b"",
    )
    .await;
    assert_eq!(listed.status, 200, "case list");
    assert!(
        listed.json().to_string().contains("project-http"),
        "case the created project is listed"
    );
}

// ── Server diagnostics ───────────────────────────────────────────────

#[tokio::test]
async fn database_storage_and_reclaim_read_the_real_sqlite_file() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let status = first_chunk(&mut ws, "server.getDatabaseStorage", json!({})).await;
    assert!(
        status["databaseBytes"]
            .as_u64()
            .is_some_and(|bytes| bytes > 0),
        "case database bytes {status}"
    );
    // P1-10: `--base-dir` is the T3 home, the parent of `userdata`.
    let home = server.home.path().display().to_string();
    let compact = status["compactCommand"].as_str().expect("compact command");
    assert_eq!(
        compact,
        format!("t3 doctor --base-dir {home}"),
        "case {status}"
    );
    assert_eq!(status["canReclaim"], json!(false));
    // P2-5: with `canReclaim: false` the reclaim answers the offline command, never a live VACUUM.
    let reclaim = call(&mut ws, "server.reclaimDatabaseSpace", json!({})).await;
    let cause = failure(&reclaim);
    assert_eq!(
        cause["error"]["_tag"], "DatabaseReclaimError",
        "case {reclaim}"
    );
    assert!(
        cause["error"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.ends_with(compact)),
        "case {reclaim}"
    );
}

#[tokio::test]
async fn storage_cleanup_removes_only_expired_rotated_logs() {
    let server = start().await;
    let paths = t3_server::bootstrap::derive_server_paths(server.home.path());
    std::fs::create_dir_all(&paths.logs_dir).expect("logs dir");
    let old = paths.logs_dir.join("server.log.1");
    let current = paths.logs_dir.join("server.log");
    std::fs::write(&old, "old").expect("old log");
    std::fs::write(&current, "current").expect("current log");
    let ancient = std::time::SystemTime::now() - Duration::from_secs(400 * 24 * 60 * 60);
    std::fs::File::options()
        .write(true)
        .open(&old)
        .expect("open old")
        .set_modified(ancient)
        .expect("age old log");
    let outside = server.home.path().join("outside.log.1");
    std::fs::write(&outside, "outside").expect("outside");
    std::os::unix::fs::symlink(&outside, paths.logs_dir.join("link.log.2")).expect("symlink");

    let mut ws = connect(&server, &server.full).await;
    // Log cleanup is off until the user picks a retention (TS default `logsAfterDays: null`).
    let enabled = call(
        &mut ws,
        "server.updateSettings",
        json!({ "patch": { "storageCleanup": { "logsAfterDays": 30 } } }),
    )
    .await;
    success(&enabled);
    let report = call(&mut ws, "server.runStorageCleanup", json!({})).await;
    let report = success(&report);
    assert!(report["counts"].is_object(), "case report {report}");
    assert!(!old.exists(), "case the expired rotated log is removed");
    assert!(current.exists(), "case the live log stays");
    assert!(outside.exists(), "case a symlink target outside stays");
    let streamed = first_chunk(&mut ws, "server.getStorageCleanupReport", json!({})).await;
    assert_eq!(streamed["trigger"], "manual", "case streamed {streamed}");
}

#[tokio::test]
async fn process_and_telemetry_diagnostics_answer_with_real_values() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let diagnostics = call(&mut ws, "server.getProcessDiagnostics", json!({})).await;
    assert_eq!(
        success(&diagnostics)["serverPid"],
        json!(std::process::id()),
        "case {diagnostics}"
    );
    for (method, payload) in [
        (
            "server.getProcessResourceHistory",
            json!({ "windowMs": 60_000, "bucketMs": 10_000 }),
        ),
        (
            "server.getResourceTelemetryHistory",
            json!({ "windowMs": 60_000, "bucketMs": 10_000 }),
        ),
        (
            "server.getUsageSummary",
            json!({ "sinceDay": "2026-12-01", "untilDay": "2026-12-08", "timeZone": "UTC" }),
        ),
        (
            "server.getProviderRuntimeModeLimits",
            json!({ "instanceId": "codex", "cwd": server.home.path().display().to_string() }),
        ),
        ("server.getTraceDiagnostics", json!({})),
    ] {
        let exit = call(&mut ws, method, payload).await;
        assert!(success(&exit).is_object(), "case {method}: {exit}");
    }
}

#[tokio::test]
async fn the_otlp_check_redacts_userinfo_and_refuses_other_schemes() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = closed.local_addr().expect("address").port();
    drop(closed);
    let exit = call(
        &mut ws,
        "server.checkOtlpEndpoint",
        json!({ "signal": "traces", "url": format!("http://user:hunter2@127.0.0.1:{port}/v1/traces") }),
    )
    .await;
    assert_eq!(success(&exit)["_tag"], "Unreachable", "case {exit}");
    assert!(
        !exit.to_string().contains("hunter2"),
        "case redacted {exit}"
    );
    let refused = call(
        &mut ws,
        "server.checkOtlpEndpoint",
        json!({ "signal": "traces", "url": "ftp://127.0.0.1/v1/traces" }),
    )
    .await;
    assert_eq!(refused["_tag"], "Failure", "case ftp {refused}");
}

// ── Wave 4A hardening regressions ────────────────────────────────────

/// One thread row in `project_id`, with extra payload keys merged over the defaults.
fn seed_thread_in(server: &Server, thread_id: &str, project_id: &str, extra: &Value) {
    let paths = t3_server::bootstrap::derive_server_paths(server.home.path());
    let conn = rusqlite::Connection::open(&paths.db_path).expect("open db");
    let at = "2026-01-01T00:00:00.000Z";
    let mut payload = json!({
        "id": thread_id,
        "projectId": project_id,
        "title": thread_id,
        "createdAt": at,
        "updatedAt": at,
        "lineage": { "rootThreadId": thread_id, "parentThreadId": null },
        "settledAt": at,
        "settledOverride": "settled",
    });
    if let (Some(payload), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
        payload.extend(extra.clone());
    }
    conn.execute(
        "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, \
         default_provider, runtime_mode, interaction_mode, created_at, updated_at, archived_at, \
         payload_json) VALUES (?1, ?2, ?1, 'codex', 'full-access', 'default', ?3, ?3, NULL, ?4)",
        rusqlite::params![thread_id, project_id, at, payload.to_string()],
    )
    .expect("thread");
}

/// One user message row whose text the thread search reads.
fn seed_message(server: &Server, thread_id: &str, message_id: &str, text: &str) {
    let paths = t3_server::bootstrap::derive_server_paths(server.home.path());
    let conn = rusqlite::Connection::open(&paths.db_path).expect("open db");
    conn.execute(
        "INSERT INTO orchestration_v2_projection_messages (message_id, thread_id, run_id, node_id, \
         role, streaming, created_at, updated_at, payload_json) VALUES (?1, ?2, NULL, NULL, 'user', \
         0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', ?3)",
        rusqlite::params![message_id, thread_id, json!({ "text": text }).to_string()],
    )
    .expect("message");
}

/// Opens a stream, acknowledges its first chunk and returns the request id with that value.
async fn open_stream(ws: &mut Ws, method: &str) -> (String, Value) {
    let id = request_id(method);
    let request =
        json!({ "_tag": "Request", "id": id, "tag": method, "payload": {}, "headers": [] });
    ws.send(Message::Text(request.to_string().into()))
        .await
        .expect("send");
    let value = next_chunk(ws, &id).await;
    (id, value)
}

/// The next `Chunk` value of an open stream, acknowledged so the next one can flow.
async fn next_chunk(ws: &mut Ws, id: &str) -> Value {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(30), ws.next())
            .await
            .expect("chunk in time")
            .expect("open socket")
            .expect("frame");
        let Message::Text(text) = message else {
            continue;
        };
        let frame: Value = serde_json::from_str(&text).expect("json frame");
        if frame["requestId"] != id || frame["_tag"] != "Chunk" {
            continue;
        }
        let ack = json!({ "_tag": "Ack", "requestId": id });
        ws.send(Message::Text(ack.to_string().into()))
            .await
            .expect("ack");
        return frame["values"][0].clone();
    }
}

/// An `UploadChatImageAttachment` carrying `PNG`, with overrides merged in.
fn png_attachment(overrides: &Value) -> Value {
    use base64::Engine as _;
    let mut attachment = json!({
        "type": "image",
        "name": "pixel.png",
        "mimeType": "image/png",
        "sizeBytes": PNG.len(),
        "dataUrl": format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(PNG)
        ),
    });
    if let (Some(attachment), Some(overrides)) = (attachment.as_object_mut(), overrides.as_object())
    {
        attachment.extend(overrides.clone());
    }
    attachment
}

// P0-1
#[tokio::test]
async fn older_settled_cursor_ids_are_bound_parameters_and_the_limit_is_bounded() {
    let server = start().await;
    seed_thread(&server, "thread-alpha", "Alpha", "/work/alpha");
    let mut ws = connect(&server, &server.read_only).await;
    let at = "2026-01-01T00:00:00.000Z";
    // Interpolated, this id would read `older.thread_id > 'z') OR 1=1 OR (''` and list every row.
    let injected = call(
        &mut ws,
        "orchestration.getOlderSettledThreads",
        json!({ "before": { "settledAt": at, "threadId": "z') OR 1=1 OR ('" }, "limit": 10 }),
    )
    .await;
    assert_eq!(success(&injected)["threads"], json!([]), "case {injected}");
    let quoted = call(
        &mut ws,
        "orchestration.getOlderSettledThreads",
        json!({ "before": { "settledAt": at, "threadId": "o'brien" }, "limit": 0 }),
    )
    .await;
    // `'thread-alpha' > 'o''brien'`: the quote is data, so the row below the cursor is counted.
    assert_eq!(
        success(&quoted)["counts"],
        json!([{ "projectId": "project-1", "count": 1 }]),
        "case {quoted}"
    );
    let paged = call(
        &mut ws,
        "orchestration.getOlderSettledThreads",
        json!({ "before": { "settledAt": at, "threadId": "thread-a" }, "limit": 10 }),
    )
    .await;
    let threads = success(&paged)["threads"].as_array().expect("threads");
    assert_eq!(threads.len(), 1, "case the cursor id still pages: {paged}");
    for limit in [-1, 51, 1_000_000] {
        let refused = call(
            &mut ws,
            "orchestration.getOlderSettledThreads",
            json!({ "before": { "settledAt": at }, "limit": limit }),
        )
        .await;
        assert_eq!(refused["_tag"], "Failure", "case limit {limit}: {refused}");
    }
    let not_a_date = call(
        &mut ws,
        "orchestration.getOlderSettledThreads",
        json!({ "before": { "settledAt": "1' OR '1'='1" }, "limit": 1 }),
    )
    .await;
    assert_eq!(not_a_date["_tag"], "Failure", "case {not_a_date}");
}

// P0-2 + P2-4
#[tokio::test]
async fn projects_mutate_over_http_enforces_every_scope_the_payload_needs() {
    let server = start().await;
    let root = workspace(&server, "scoped-project");
    let post = |token: String, body: Value| async move {
        let auth = bearer(&token);
        http(
            server.addr,
            "POST",
            "/api/projects/mutate",
            &[
                ("Authorization", auth.as_str()),
                ("Content-Type", "application/json"),
            ],
            body.to_string().as_bytes(),
        )
        .await
    };
    let create = |scripts: Value| {
        json!({
            "type": "project.create",
            "commandId": "command-scoped",
            "projectId": "project-scoped",
            "title": "Scoped",
            "workspaceRoot": root.display().to_string(),
            "scripts": scripts,
        })
    };
    let denied = post(server.operate_bearer.clone(), create(json!([]))).await;
    assert_eq!(denied.status, 403, "case scripts need settings:write");
    assert_eq!(denied.json()["requiredPermission"], "settings:write");
    assert_eq!(denied.header("cache-control"), Some("no-store"));
    let secret = json!([{
        "id": "script-1",
        "name": "Deploy",
        "command": "deploy",
        "env": { "TOKEN": { "provider": "env", "reference": "DEPLOY_TOKEN" } },
    }]);
    let denied = post(server.full_bearer.clone(), create(secret)).await;
    assert_eq!(
        denied.status, 403,
        "case secret references need providers:manage"
    );
    assert_eq!(denied.json()["requiredPermission"], "providers:manage");
    let paths = t3_server::bootstrap::derive_server_paths(server.home.path());
    let conn = rusqlite::Connection::open(&paths.db_path).expect("open db");
    let stored: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM projection_projects WHERE project_id = 'project-scoped'",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(stored, 0, "case no denied mutation committed");
    let mut plain = create(json!([]));
    plain.as_object_mut().expect("object").remove("scripts");
    let created = post(server.operate_bearer.clone(), plain).await;
    assert_eq!(
        created.status,
        200,
        "case no scripts needs only operate: {}",
        String::from_utf8_lossy(&created.body)
    );
    let invalid = post(server.operate_bearer.clone(), json!({ "type": "nope" })).await;
    assert_eq!(invalid.status, 400);
    assert_eq!(invalid.header("cache-control"), Some("no-store"));
}

// P0-3
#[tokio::test]
async fn storage_cleanup_never_follows_a_symlinked_logs_folder() {
    let server = start().await;
    let paths = t3_server::bootstrap::derive_server_paths(server.home.path());
    let elsewhere = tempfile::tempdir().expect("outside");
    let victim = elsewhere.path().join("precious.log.1");
    std::fs::write(&victim, "keep me").expect("victim");
    std::fs::File::options()
        .write(true)
        .open(&victim)
        .expect("open victim")
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(400 * 86_400))
        .expect("age victim");
    let _ = std::fs::remove_dir_all(&paths.logs_dir);
    std::os::unix::fs::symlink(elsewhere.path(), &paths.logs_dir).expect("symlink logs");
    let mut ws = connect(&server, &server.full).await;
    let enabled = call(
        &mut ws,
        "server.updateSettings",
        json!({ "patch": { "storageCleanup": { "logsAfterDays": 30 } } }),
    )
    .await;
    success(&enabled);
    let report = call(&mut ws, "server.runStorageCleanup", json!({})).await;
    let report = success(&report);
    assert!(victim.exists(), "case the file behind the symlink stays");
    assert_eq!(report["counts"]["failed"], json!(1), "case {report}");
    assert_eq!(report["counts"]["removed"], json!(0), "case {report}");
}

// P1-1 + P1-9
#[tokio::test]
async fn thread_search_answers_a_non_negative_index_and_honors_project_ids() {
    let server = start().await;
    seed_thread_in(&server, "thread-one", "project-1", &json!({}));
    seed_thread_in(&server, "thread-two", "project-2", &json!({}));
    seed_message(
        &server,
        "thread-one",
        "message-one",
        "the needle in project one",
    );
    seed_message(
        &server,
        "thread-two",
        "message-two",
        "the needle in project two",
    );
    let mut ws = connect(&server, &server.read_only).await;
    let none = call(
        &mut ws,
        "orchestration.searchThread",
        json!({ "threadId": "thread-one", "query": "absent-term" }),
    )
    .await;
    let none = success(&none);
    assert_eq!(none["totalMatches"], json!(0), "case {none}");
    assert_eq!(none["activeIndex"], json!(0), "case NonNegativeInt: {none}");
    let huge = call(
        &mut ws,
        "orchestration.searchThread",
        json!({ "threadId": "thread-one", "query": "absent-term", "offset": i64::MAX }),
    )
    .await;
    assert_eq!(success(&huge)["activeIndex"], json!(0), "case {huge}");

    let everywhere = call(
        &mut ws,
        "orchestration.searchThreads",
        json!({ "query": "needle" }),
    )
    .await;
    assert_eq!(
        success(&everywhere)["matches"].as_array().map(Vec::len),
        Some(2),
        "case {everywhere}"
    );
    let scoped = call(
        &mut ws,
        "orchestration.searchThreads",
        json!({ "query": "needle", "projectIds": ["project-2"] }),
    )
    .await;
    let matches = success(&scoped)["matches"].as_array().expect("matches");
    assert_eq!(matches.len(), 1, "case {scoped}");
    assert_eq!(matches[0]["projectId"], "project-2", "case {scoped}");
}

// P1-2
#[tokio::test]
async fn trace_diagnostics_scan_ten_down_to_one_and_keep_fast_spans() {
    let server = start().await;
    let paths = t3_server::bootstrap::derive_server_paths(server.home.path());
    std::fs::create_dir_all(&paths.logs_dir).expect("logs dir");
    let span = |name: &str, duration: u64, end_ms: u64| {
        json!({
            "name": name,
            "traceId": format!("trace-{name}"),
            "spanId": format!("span-{name}"),
            "durationMs": duration,
            "startTimeUnixNano": format!("{}", (end_ms - duration) * 1_000_000),
            "endTimeUnixNano": format!("{}", end_ms * 1_000_000),
            "exit": { "_tag": "Success" },
            "attributes": {},
        })
        .to_string()
    };
    let oldest = format!(
        "{}\n{}\n",
        span("fast", 12, 5_000),
        span("slower", 40, 6_000)
    );
    std::fs::write(paths.logs_dir.join("server.trace.ndjson.10"), oldest).expect("trace .10");
    std::fs::write(
        paths.logs_dir.join("server.trace.ndjson.0"),
        span("zero", 5, 10),
    )
    .expect(".0");
    let mut ws = connect(&server, &server.full).await;
    let exit = call(&mut ws, "server.getTraceDiagnostics", json!({})).await;
    let diagnostics = success(&exit);
    let scanned = diagnostics["scannedFilePaths"].as_array().expect("paths");
    assert!(
        scanned[0]
            .as_str()
            .is_some_and(|path| path.ends_with(".ndjson.10")),
        "case {diagnostics}"
    );
    assert!(
        !scanned
            .iter()
            .any(|path| path.as_str().is_some_and(|p| p.ends_with(".0")))
    );
    assert_eq!(diagnostics["recordCount"], json!(2), "case {diagnostics}");
    assert_eq!(diagnostics["slowSpanCount"], json!(0));
    let slowest: Vec<&str> = diagnostics["slowestSpans"]
        .as_array()
        .expect("slowest")
        .iter()
        .filter_map(|span| span["name"].as_str())
        .collect();
    assert_eq!(
        slowest,
        ["slower", "fast"],
        "case slowest first: {diagnostics}"
    );
}

// P1-3
#[tokio::test]
async fn a_favicon_override_into_server_state_is_never_signed() {
    let server = start().await;
    let paths = t3_server::bootstrap::derive_server_paths(server.home.path());
    let secrets = paths.state_dir.join("secrets");
    std::fs::create_dir_all(&secrets).expect("secrets dir");
    let secret_icon = std::fs::canonicalize(&secrets)
        .expect("canonical secrets")
        .join("icon.png");
    std::fs::write(&secret_icon, PNG).expect("secret icon");
    let root = workspace(&server, "favicon-internal");
    let mut ws = connect(&server, &server.full).await;
    create_project(&mut ws, "project-internal", &root).await;
    let updated = call(
        &mut ws,
        "projects.mutate",
        json!({
            "type": "project.update",
            "commandId": "command-favicon-internal",
            "projectId": "project-internal",
            "faviconPath": secret_icon.display().to_string(),
        }),
    )
    .await;
    success(&updated);
    let exit = favicon_url(&mut ws, &root).await;
    let url = success(&exit)["relativeUrl"]
        .as_str()
        .expect("url")
        .to_owned();
    assert!(
        url.ends_with("/project-favicon-missing"),
        "case a secrets-dir favicon is not signed: {url}"
    );
}

// P1-3
#[tokio::test]
async fn favicon_failures_carry_the_contract_cause() {
    let server = start().await;
    let root = workspace(&server, "favicon-gone");
    let mut ws = connect(&server, &server.full).await;
    create_project(&mut ws, "project-gone", &root).await;
    std::fs::remove_dir_all(&root).expect("remove root");
    let exit = favicon_url(&mut ws, &root).await;
    let error = &failure(&exit)["error"];
    assert_eq!(
        error["_tag"], "AssetWorkspaceRootNormalizationError",
        "case {exit}"
    );
    assert!(
        error["cause"].is_object(),
        "case the required cause: {exit}"
    );
}

// P1-4
#[tokio::test]
async fn project_creation_refuses_symlinked_managed_folders_and_slugs_like_ts() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    for (name, folder) in [("Foo   Bar", "foo-bar"), ("Café Déjà vu", "cafe-deja-vu")] {
        let created = call(&mut ws, "projects.createNew", json!({ "name": name })).await;
        let root = success(&created)["workspaceRoot"]
            .as_str()
            .expect("workspace root")
            .to_owned();
        assert!(
            root.ends_with(&format!("/projects/{folder}")),
            "case {name:?} → {root}"
        );
    }

    // `projects.createFromThread`: a scratch folder that is a symlink out of the scratch root.
    let scratch = call(&mut ws, "projects.ensureScratch", json!({})).await;
    let scratch_id = success(&scratch)["projectId"]
        .as_str()
        .expect("scratch id")
        .to_owned();
    let outside = tempfile::tempdir().expect("outside");
    let scratch_root = std::fs::canonicalize(server.home.path().join("scratch")).expect("scratch");
    let escape = scratch_root.join("escape");
    std::os::unix::fs::symlink(outside.path(), &escape).expect("symlink");
    seed_thread_in(
        &server,
        "thread-escape",
        &scratch_id,
        &json!({ "worktreePath": escape.display().to_string() }),
    );
    let promoted = call(
        &mut ws,
        "projects.createFromThread",
        json!({ "threadId": "thread-escape" }),
    )
    .await;
    assert_eq!(
        failure(&promoted)["error"]["message"],
        "Only a No project thread with its own folder can become a project.",
        "case {promoted}"
    );

    // `projects.createNew`: `<t3Home>/projects` repointed outside the home.
    let projects = server.home.path().join("projects");
    std::fs::remove_dir_all(&projects).expect("remove projects");
    let target = tempfile::tempdir().expect("target");
    std::os::unix::fs::symlink(target.path(), &projects).expect("symlink projects");
    let refused = call(&mut ws, "projects.createNew", json!({ "name": "Escape" })).await;
    assert_eq!(refused["_tag"], "Failure", "case {refused}");
    assert_eq!(
        std::fs::read_dir(target.path()).expect("target").count(),
        0,
        "case nothing was created outside the home"
    );
}

// P1-5
#[tokio::test]
async fn persisted_attachments_enforce_the_contract_bounds_before_decoding() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let persist = |thread_id: &str, attachments: Vec<Value>| json!({ "threadId": thread_id, "messageId": "message-1", "attachments": attachments });
    let message = |exit: &Value| {
        failure(exit)["error"]["message"]
            .as_str()
            .unwrap_or("")
            .to_owned()
    };

    let too_many = vec![png_attachment(&json!({})); 101];
    let exit = call(
        &mut ws,
        "assets.persistChatAttachments",
        persist("thread-a", too_many),
    )
    .await;
    assert!(message(&exit).contains("up to 100 files"), "case {exit}");

    let large = png_attachment(&json!({ "sizeBytes": 10 * 1024 * 1024 }));
    let exit = call(
        &mut ws,
        "assets.persistChatAttachments",
        persist("thread-a", vec![large; 9]),
    )
    .await;
    assert!(message(&exit).contains("80 MiB"), "case {exit}");

    let long_name = png_attachment(&json!({ "name": format!("{}.png", "n".repeat(252)) }));
    let exit = call(
        &mut ws,
        "assets.persistChatAttachments",
        persist("thread-a", vec![long_name]),
    )
    .await;
    assert!(message(&exit).contains("out of bounds"), "case {exit}");

    let exit = call(
        &mut ws,
        "assets.persistChatAttachments",
        persist("   ", vec![png_attachment(&json!({}))]),
    )
    .await;
    assert!(message(&exit).contains("non-empty"), "case {exit}");

    // A symlinked attachments folder must not redirect the write.
    let paths = t3_server::bootstrap::derive_server_paths(server.home.path());
    let outside = tempfile::tempdir().expect("outside");
    let _ = std::fs::remove_dir_all(paths.state_dir.join("attachments"));
    std::os::unix::fs::symlink(outside.path(), paths.state_dir.join("attachments"))
        .expect("symlink attachments");
    let exit = call(
        &mut ws,
        "assets.persistChatAttachments",
        persist("thread-a", vec![png_attachment(&json!({}))]),
    )
    .await;
    assert_eq!(exit["_tag"], "Failure", "case {exit}");
    assert_eq!(
        std::fs::read_dir(outside.path()).expect("outside").count(),
        0
    );
}

// P1-6
#[tokio::test]
async fn the_otlp_check_never_reaches_an_unspecified_or_link_local_host() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let listener = tokio::net::TcpListener::bind("0.0.0.0:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    for url in [
        format!("http://0.0.0.0:{port}/v1/traces"),
        "http://169.254.169.254/latest/meta-data".to_owned(),
        "http://[fe80::1]:4318/v1/traces".to_owned(),
    ] {
        let exit = call(
            &mut ws,
            "server.checkOtlpEndpoint",
            json!({ "signal": "traces", "url": url }),
        )
        .await;
        assert_eq!(
            success(&exit),
            &json!({ "_tag": "Unreachable", "timedOut": false }),
            "case {url}"
        );
    }
    let accepted = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
    assert!(accepted.is_err(), "case the probe never connected");
}

// P1-7
#[tokio::test]
async fn orchestration_http_requires_the_protocol_header_and_a_valid_history_cursor() {
    use base64::Engine as _;
    let server = start().await;
    seed_thread(&server, "thread-history", "History", "/work/history");
    let token = bearer(&server.read_only_bearer);
    let without = http(
        server.addr,
        "GET",
        "/api/orchestration/threads/thread-history",
        &[("Authorization", token.as_str())],
        b"",
    )
    .await;
    assert_eq!(without.status, 400, "case missing protocol header");
    let headers = [("Authorization", token.as_str()), PROTOCOL];
    for path in [
        "/api/orchestration/threads/thread-history/history",
        "/api/orchestration/threads/thread-history/history?cursor=garbage",
    ] {
        let reply = http(server.addr, "GET", path, &headers, b"").await;
        assert_eq!(reply.status, 400, "case {path}");
        let body = reply.json();
        assert_eq!(
            body["_tag"], "EnvironmentRequestInvalidError",
            "case {path}: {body}"
        );
        assert_eq!(body["code"], "invalid_request");
        assert_eq!(body["reason"], "invalid_history_cursor");
        assert!(body["traceId"].is_string());
    }
    let cursor = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
        json!({ "v": 1, "seq": 1, "st": "thread-history", "si": "item-1", "p": 0 }).to_string(),
    );
    let reply = http(
        server.addr,
        "GET",
        &format!("/api/orchestration/threads/thread-history/history?cursor={cursor}"),
        &headers,
        b"",
    )
    .await;
    assert_eq!(reply.status, 200, "case a well-formed cursor");
}

// P1-8
#[tokio::test]
async fn the_storage_cleanup_report_stream_sends_each_report_once() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let first = call(&mut ws, "server.runStorageCleanup", json!({})).await;
    let first = success(&first).clone();
    assert_eq!(first["entries"], json!([]));
    let (id, streamed) = open_stream(&mut ws, "server.getStorageCleanupReport").await;
    assert_eq!(streamed, first);
    let enabled = call(
        &mut ws,
        "server.updateSettings",
        json!({ "patch": { "storageCleanup": { "logsAfterDays": 30 } } }),
    )
    .await;
    success(&enabled);
    let second = call(&mut ws, "server.runStorageCleanup", json!({})).await;
    let second = success(&second).clone();
    assert_eq!(second["entries"].as_array().map(Vec::len), Some(1));
    // A re-sent first report would arrive here instead of the second run.
    let next = next_chunk(&mut ws, &id).await;
    assert_eq!(next, second, "case the stream skips the duplicate");
}

// P2-2
#[tokio::test]
async fn process_diagnostics_answer_only_contract_keys() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let diagnostics = call(&mut ws, "server.getProcessDiagnostics", json!({})).await;
    assert!(
        success(&diagnostics).get("runTimeMs").is_none(),
        "case {diagnostics}"
    );
    let history = call(
        &mut ws,
        "server.getProcessResourceHistory",
        json!({ "windowMs": 10_000, "bucketMs": 5_000 }),
    )
    .await;
    let bucket = &success(&history)["buckets"][0];
    assert!(bucket.get("ioReadBytes").is_none(), "case {history}");
    assert!(bucket.get("ioWriteBytes").is_none(), "case {history}");
}
