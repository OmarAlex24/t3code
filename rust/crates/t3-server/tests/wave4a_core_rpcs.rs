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
    let ctx = Arc::new(ServerContext {
        pool,
        config,
        paths,
        desktop_readiness_secret: None,
        shell_bus: Arc::new(t3_server::shell_bus::ShellBus::new()),
        terminals: Arc::new(t3_pty::manager::TerminalManager::new()),
        effects_available: Arc::new(tokio::sync::Notify::new()),
        asset_signing_key: Arc::new(std::sync::OnceLock::new()),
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
            &[("Content-Type", "application/json")],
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
    let reclaim = call(&mut ws, "server.reclaimDatabaseSpace", json!({})).await;
    success(&reclaim);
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
