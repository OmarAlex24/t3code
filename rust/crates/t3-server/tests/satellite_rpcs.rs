//! End to end over a real listener: checkpoint diffs, MCP gateway reads, and attachment upload and
//! serving, each through the WebSocket RPC transport and the HTTP routes the server mounts.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt as _, StreamExt as _};
use hmac::Mac as _;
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

const THREAD: &str = "thread-diff";
const SCOPE: &str = "scope-root";
const FULL_ACCESS: [AuthEnvironmentScope; 4] = [
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::SettingsWrite,
    AuthEnvironmentScope::ProvidersManage,
];
const READ_ONLY: [AuthEnvironmentScope; 1] = [AuthEnvironmentScope::OrchestrationRead];

struct Server {
    _home: tempfile::TempDir,
    state_dir: PathBuf,
    repo: PathBuf,
    addr: SocketAddr,
    full: String,
    read_only: String,
    terminal_only: String,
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

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .expect("run git");
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout)
        .expect("utf8")
        .trim()
        .to_owned()
}

/// A repository with a baseline commit and a turn-1 commit behind the checkpoint refs.
fn checkpointed_repository(dir: &Path) -> PathBuf {
    let repo = dir.join("workspace");
    std::fs::create_dir_all(&repo).expect("workspace");
    git(&repo, &["init", "--quiet"]);
    std::fs::write(repo.join("file.txt"), "first line\n").expect("write");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "baseline"]);
    let baseline = git(&repo, &["rev-parse", "HEAD"]);
    std::fs::write(repo.join("file.txt"), "first line\nchanged line\n").expect("write");
    git(&repo, &["commit", "--quiet", "-am", "turn 1"]);
    let turn = git(&repo, &["rev-parse", "HEAD"]);
    for (ordinal, commit) in [(0, &baseline), (1, &turn)] {
        let reference = t3_git::checkpoint::checkpoint_ref_for_scope_ordinal(SCOPE, ordinal);
        git(&repo, &["update-ref", &reference, commit]);
    }
    std::fs::canonicalize(repo).expect("canonical workspace")
}

/// A thread with one completed run, its root scope in `repo`, and checkpoints 0 and 1.
fn seed_projection(db: &Path, thread_id: &str, repo: &Path, turn_ref: &str) {
    let conn = rusqlite::Connection::open(db).expect("open db");
    let at = "2026-01-01T00:00:00.000Z";
    let scope = format!("{SCOPE}-{thread_id}");
    let run = format!("run-{thread_id}");
    conn.execute(
        "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, \
         default_provider, runtime_mode, interaction_mode, created_at, updated_at, payload_json) \
         VALUES (?1, 'project-1', 'Diff', 'codex', 'full-access', 'default', ?2, ?2, '{}')",
        rusqlite::params![thread_id, at],
    )
    .expect("thread");
    conn.execute(
        "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, provider, \
         status, requested_at, payload_json) VALUES (?1, ?2, 1, 'codex', 'completed', ?3, '{}')",
        rusqlite::params![run, thread_id, at],
    )
    .expect("run");
    // The scope id is shared by the refs, so the projection names the ref's scope.
    let scope_id = if thread_id == THREAD { SCOPE } else { &scope };
    conn.execute(
        "INSERT INTO orchestration_v2_projection_checkpoint_scopes (scope_id, thread_id, run_id, \
         node_id, kind, ordinal_within_parent, advances_app_run_count, created_at, payload_json) \
         VALUES (?1, ?2, ?3, 'node-1', 'root_run', 0, 1, ?4, ?5)",
        rusqlite::params![
            scope_id,
            thread_id,
            run,
            at,
            json!({ "cwd": repo.display().to_string() }).to_string()
        ],
    )
    .expect("scope");
    let baseline_ref = t3_git::checkpoint::checkpoint_ref_for_scope_ordinal(scope_id, 0);
    for (ordinal, run_id, app_run, reference) in [
        (0, None, None, baseline_ref.as_str()),
        (1, Some(run.as_str()), Some(1), turn_ref),
    ] {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_checkpoints (checkpoint_id, thread_id, \
             scope_id, run_id, node_id, ordinal_within_scope, app_run_ordinal, status, \
             captured_at, payload_json) VALUES (?1, ?2, ?3, ?4, 'node-1', ?5, ?6, 'ready', ?7, ?8)",
            rusqlite::params![
                format!("checkpoint-{thread_id}-{ordinal}"),
                thread_id,
                scope_id,
                run_id,
                ordinal,
                app_run,
                at,
                json!({ "ref": reference }).to_string()
            ],
        )
        .expect("checkpoint");
    }
}

async fn start() -> Server {
    let home = tempfile::tempdir().expect("tempdir");
    let paths = t3_server::bootstrap::derive_server_paths(home.path());
    std::fs::create_dir_all(&paths.state_dir).expect("state dir");
    let mut conn = rusqlite::Connection::open(&paths.db_path).expect("open db");
    t3_sqlite::migrations::run_all(&mut conn).expect("migrate");
    drop(conn);

    let repo = checkpointed_repository(home.path());
    let turn_ref = t3_git::checkpoint::checkpoint_ref_for_scope_ordinal(SCOPE, 1);
    seed_projection(&paths.db_path, THREAD, &repo, &turn_ref);
    // A ref that git would read as an option must never reach git.
    seed_projection(
        &paths.db_path,
        "thread-injected",
        &repo,
        "--output=/tmp/t3-satellite-injected",
    );

    let pool = Arc::new(t3_sqlite::pool::SqlitePool::open(&paths.db_path, 2).expect("pool"));
    let config = build_server_config(&ConfigInputs {
        environment_id: EnvironmentId::decode("env-satellite").expect("environment id"),
        host: "127.0.0.1".to_owned(),
        desktop: false,
        cwd: home.path().display().to_string(),
        keybindings_config_path: paths.keybindings_config_path.clone(),
        logs_dir: paths.logs_dir.clone(),
        database_migration: None,
    })
    .expect("config");
    let auth = t3_server::auth::open_auth_store(&paths, AuthConfig::default()).expect("auth");
    let ticket = |scopes: &[AuthEnvironmentScope]| {
        let issued = auth
            .issue_session("satellite-test", scopes, 3_600_000, None, now_ms())
            .expect("session");
        auth.issue_ws_ticket(&issued.session, None, now_ms())
            .expect("ticket")
            .ticket
    };
    let (full, read_only, terminal_only) = (
        ticket(&FULL_ACCESS),
        ticket(&READ_ONLY),
        ticket(&[AuthEnvironmentScope::TerminalRead]),
    );
    let state_dir = paths.state_dir.clone();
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
        _home: home,
        state_dir,
        repo,
        addr,
        full,
        read_only,
        terminal_only,
    }
}

async fn connect(server: &Server, ticket: &str) -> Ws {
    let url = format!(
        "ws://{}/ws?orchestrationProtocol=2&wsTicket={ticket}",
        server.addr
    );
    connect_async(url).await.expect("connect").0
}

/// One unary call: the `Exit` frame's `exit` value.
async fn call(ws: &mut Ws, method: &str, payload: Value) -> Value {
    let id = format!("{method}-{}", now_ms());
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

fn success(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Success", "case success, got {exit}");
    &exit["value"]
}

fn failure(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Failure", "case failure, got {exit}");
    &exit["cause"][0]
}

fn assert_scope_denied(exit: &Value, scope: &str) {
    let cause = failure(exit);
    assert_eq!(cause["_tag"], "Fail", "case denial cause {cause}");
    assert_eq!(cause["error"]["_tag"], "EnvironmentAuthorizationError");
    assert_eq!(cause["error"]["requiredPermission"], scope, "case {cause}");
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
}

/// One HTTP/1.1 exchange; `body` is sent with a Content-Length unless `chunked`.
async fn http(addr: SocketAddr, method: &str, path: &str, body: &[u8], chunked: bool) -> HttpReply {
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let framing = if chunked {
        "Transfer-Encoding: chunked".to_owned()
    } else {
        format!("Content-Length: {}", body.len())
    };
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\
         Content-Type: application/octet-stream\r\n{framing}\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.expect("head");
    if chunked {
        stream
            .write_all(format!("{:x}\r\n", body.len()).as_bytes())
            .await
            .expect("chunk size");
        stream.write_all(body).await.expect("chunk");
        stream
            .write_all(b"\r\n0\r\n\r\n")
            .await
            .expect("last chunk");
    } else {
        stream.write_all(body).await.expect("body");
    }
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

// ── Checkpoint diffs ─────────────────────────────────────────────────

#[tokio::test]
async fn turn_and_full_thread_diffs_come_from_the_real_checkpoint_refs() {
    let server = start().await;
    let mut ws = connect(&server, &server.read_only).await;

    let turn = call(
        &mut ws,
        "orchestration.getTurnDiff",
        json!({ "threadId": THREAD, "fromTurnCount": 0, "toTurnCount": 1 }),
    )
    .await;
    let value = success(&turn);
    let diff = value["diff"].as_str().expect("diff text");
    assert!(
        diff.contains("a/file.txt"),
        "case the patch path, got {diff}"
    );
    assert!(
        diff.contains("+changed line"),
        "case the added line, got {diff}"
    );
    assert_eq!(value["fromTurnCount"], 0);
    assert_eq!(value["toTurnCount"], 1);
    assert_eq!(value["threadId"], THREAD);
    assert!(value.get("repositories").is_none(), "case {value}");

    let full = call(
        &mut ws,
        "orchestration.getFullThreadDiff",
        json!({ "threadId": THREAD, "toTurnCount": 1 }),
    )
    .await;
    assert_eq!(success(&full)["diff"], value["diff"]);

    let empty = call(
        &mut ws,
        "orchestration.getTurnDiff",
        json!({ "threadId": THREAD, "fromTurnCount": 1, "toTurnCount": 1 }),
    )
    .await;
    assert_eq!(success(&empty)["diff"], "");
    let _ = &server.repo;
}

#[tokio::test]
async fn diff_failures_carry_their_typed_causes() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;

    let missing = call(
        &mut ws,
        "orchestration.getTurnDiff",
        json!({ "threadId": "thread-unknown", "fromTurnCount": 0, "toTurnCount": 1 }),
    )
    .await;
    let error = &failure(&missing)["error"];
    assert_eq!(
        error["_tag"], "OrchestrationGetTurnDiffError",
        "case {error}"
    );
    assert_eq!(error["cause"]["_tag"], "CheckpointThreadNotFoundError");

    let beyond = call(
        &mut ws,
        "orchestration.getFullThreadDiff",
        json!({ "threadId": THREAD, "toTurnCount": 7 }),
    )
    .await;
    let error = &failure(&beyond)["error"];
    assert_eq!(error["_tag"], "OrchestrationGetFullThreadDiffError");
    assert_eq!(
        error["cause"]["_tag"],
        "CheckpointTurnRangeUnavailableError"
    );
    assert_eq!(error["cause"]["availableTurnCount"], 1);

    let reversed = call(
        &mut ws,
        "orchestration.getTurnDiff",
        json!({ "threadId": THREAD, "fromTurnCount": 2, "toTurnCount": 1 }),
    )
    .await;
    let cause = failure(&reversed);
    assert_ne!(cause["_tag"], "Success", "case {cause}");
    assert!(
        cause.to_string().contains("fromTurnCount"),
        "case the range check, got {cause}"
    );

    let injected = call(
        &mut ws,
        "orchestration.getTurnDiff",
        json!({ "threadId": "thread-injected", "fromTurnCount": 0, "toTurnCount": 1 }),
    )
    .await;
    let error = &failure(&injected)["error"];
    assert_eq!(error["cause"]["_tag"], "VcsError", "case {error}");
    assert!(
        error["cause"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("invalid checkpoint ref")),
        "case the ref is refused before git runs, got {error}"
    );
    assert!(!Path::new("/tmp/t3-satellite-injected").exists());
}

#[tokio::test]
async fn diffs_need_the_orchestration_read_scope() {
    let server = start().await;
    let mut ws = connect(&server, &server.terminal_only).await;
    let denied = call(
        &mut ws,
        "orchestration.getTurnDiff",
        json!({ "threadId": THREAD, "fromTurnCount": 0, "toTurnCount": 1 }),
    )
    .await;
    assert_scope_denied(&denied, "orchestration:read");
}

// ── MCP gateway ──────────────────────────────────────────────────────

fn write_mcp_settings(state_dir: &Path) {
    let settings = json!({
        "mcpGatewayEnabled": true,
        "mcpServers": {
            "github": { "enabled": true, "transport": {
                "type": "http", "url": "https://api.example.com/mcp",
                "headers": [{ "name": "Authorization", "value": "Bearer SECRET-HEADER", "sensitive": true }],
                "oauth": { "clientId": "client", "clientSecret": { "value": "SECRET-OAUTH", "sensitive": true } },
            }},
            "local": { "transport": {
                "type": "stdio", "command": "node", "args": ["server.js", "--port", "1"],
                "env": [{ "name": "API_KEY", "value": "SECRET-ENV", "sensitive": true }],
            }},
            "plain": { "transport": { "type": "http", "url": "http://mcp.example.com/mcp" } },
            "off": { "enabled": false, "transport": { "type": "http", "url": "https://off.example.com" } },
            "t3-code": { "transport": { "type": "http", "url": "https://reserved.example.com" } },
        },
    });
    std::fs::write(state_dir.join("settings.json"), settings.to_string()).expect("settings");
}

#[tokio::test]
async fn gateway_servers_list_every_server_without_any_secret() {
    let server = start().await;
    write_mcp_settings(&server.state_dir);
    let mut ws = connect(&server, &server.read_only).await;

    let listed = call(&mut ws, "mcpGateway.servers", json!({})).await;
    let value = success(&listed);
    let text = value.to_string();
    for secret in [
        "SECRET-HEADER",
        "SECRET-OAUTH",
        "SECRET-ENV",
        "Authorization",
        "API_KEY",
    ] {
        assert!(!text.contains(secret), "case {secret} leaked in {text}");
    }
    assert_eq!(
        value,
        &json!({
            "enabled": true,
            "servers": [
                { "name": "github", "summary": "https://api.example.com/mcp", "signIn": "no-sign-in" },
                { "name": "local", "summary": "node server.js --port 1", "signIn": "no-sign-in", "unavailable": "runs-locally" },
                { "name": "off", "summary": "https://off.example.com", "signIn": "no-sign-in", "unavailable": "turned-off" },
                { "name": "plain", "summary": "http://mcp.example.com/mcp", "signIn": "no-sign-in", "unavailable": "insecure-address" },
            ],
        })
    );

    let icons = call(&mut ws, "mcpGateway.serverIcons", json!({})).await;
    assert_eq!(success(&icons), &json!({ "icons": {} }));
}

#[tokio::test]
async fn servers_added_and_removed_through_settings_show_in_the_gateway_list() {
    let server = start().await;
    let mut full = connect(&server, &server.full).await;
    let mut read_only = connect(&server, &server.read_only).await;
    let added = json!({ "patch": { "mcpServers": { "docs": { "enabled": true, "transport": {
        "type": "http", "url": "https://docs.example.com/mcp", "headers": [] } } } } });

    let denied = call(&mut read_only, "server.updateSettings", added.clone()).await;
    assert_scope_denied(&denied, "providers:manage");

    success(&call(&mut full, "server.updateSettings", added).await);
    let listed = call(&mut read_only, "mcpGateway.servers", json!({})).await;
    assert_eq!(
        success(&listed)["servers"],
        json!([{ "name": "docs", "summary": "https://docs.example.com/mcp", "signIn": "no-sign-in", "unavailable": "labs-off" }])
    );

    let removed = json!({ "patch": { "mcpServers": { "docs": null } } });
    success(&call(&mut full, "server.updateSettings", removed).await);
    let listed = call(&mut read_only, "mcpGateway.servers", json!({})).await;
    assert_eq!(success(&listed)["servers"], json!([]));
}

// ── Attachments ──────────────────────────────────────────────────────

async fn upload_url(ws: &mut Ws, payload: Value) -> (String, String) {
    let issued = call(ws, "attachments.createUploadUrl", payload).await;
    let value = success(&issued);
    (
        value["attachmentId"].as_str().expect("id").to_owned(),
        value["relativeUrl"].as_str().expect("url").to_owned(),
    )
}

async fn asset_url(ws: &mut Ws, resource: Value) -> String {
    let exit = call(ws, "assets.createUrl", json!({ "resource": resource })).await;
    success(&exit)["relativeUrl"]
        .as_str()
        .expect("asset url")
        .to_owned()
}

#[tokio::test]
async fn an_uploaded_file_round_trips_with_safe_headers() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let html = b"<script>alert(document.cookie)</script>";
    let (id, url) = upload_url(
        &mut ws,
        json!({ "type": "file", "name": "page.html", "mimeType": "text/html", "sizeBytes": html.len() }),
    )
    .await;
    assert!(
        id.starts_with("pending-") && id.ends_with("-html"),
        "case {id}"
    );
    assert_eq!(
        http(server.addr, "POST", &url, html, false).await.status,
        204
    );
    // A retry of the same bytes passes; other bytes can't replace them.
    assert_eq!(
        http(server.addr, "POST", &url, html, false).await.status,
        204
    );
    let other = b"<script>alert('replaced!!!!!!!!!')</script>";
    let other = &other[..html.len()];
    assert_eq!(
        http(server.addr, "POST", &url, other, false).await.status,
        409
    );

    let download = asset_url(
        &mut ws,
        json!({ "_tag": "attachment", "attachmentId": id, "fileName": "page.html", "mimeType": "text/html" }),
    )
    .await;
    let reply = http(server.addr, "GET", &download, b"", false).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, html);
    assert_eq!(
        reply.header("content-type"),
        Some("application/octet-stream")
    );
    assert_eq!(
        reply.header("content-disposition"),
        Some("attachment; filename=\"page.html\"")
    );
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(
        reply.header("content-security-policy"),
        Some("default-src 'none'; sandbox")
    );

    // A non-ASCII Unicode suffix must never satisfy the video MIME pattern and skip download
    // hardening.
    let unicode_video = asset_url(
        &mut ws,
        json!({ "_tag": "attachment", "attachmentId": id, "fileName": "page.html", "mimeType": "video/mp4é" }),
    )
    .await;
    let reply = http(server.addr, "GET", &unicode_video, b"", false).await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.header("content-type"),
        Some("application/octet-stream")
    );
    assert_eq!(
        reply.header("content-disposition"),
        Some("attachment; filename=\"page.html\"")
    );
    assert_eq!(
        reply.header("content-security-policy"),
        Some("default-src 'none'; sandbox")
    );

    let inline = asset_url(
        &mut ws,
        json!({ "_tag": "attachment", "attachmentId": id, "disposition": "inline" }),
    )
    .await;
    let reply = http(server.addr, "GET", &inline, b"", false).await;
    assert_eq!(
        reply.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(
        reply.header("content-security-policy"),
        Some("sandbox allow-scripts allow-forms allow-popups allow-downloads")
    );
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
}

#[tokio::test]
async fn svg_and_image_uploads_serve_with_their_policies() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>";
    let (svg_id, url) = upload_url(
        &mut ws,
        json!({ "type": "file", "name": "logo", "mimeType": "image/svg+xml", "sizeBytes": svg.len() }),
    )
    .await;
    assert!(
        svg_id.ends_with("-svg"),
        "case an svg keeps its extension, got {svg_id}"
    );
    assert_eq!(
        http(server.addr, "POST", &url, svg, false).await.status,
        204
    );
    let inline = asset_url(
        &mut ws,
        json!({ "_tag": "attachment", "attachmentId": svg_id, "disposition": "inline" }),
    )
    .await;
    let reply = http(server.addr, "GET", &inline, b"", false).await;
    assert_eq!(reply.header("content-type"), Some("image/svg+xml"));
    assert_eq!(
        reply.header("content-security-policy"),
        Some("default-src 'none'; style-src 'unsafe-inline'; sandbox")
    );
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));

    let png = b"\x89PNG\r\n\x1a\nfake image bytes";
    let (png_id, url) = upload_url(
        &mut ws,
        json!({ "name": "shot.png", "mimeType": "image/png", "sizeBytes": png.len() }),
    )
    .await;
    assert_eq!(
        http(server.addr, "POST", &url, png, false).await.status,
        204
    );
    assert!(
        server
            .state_dir
            .join("attachments")
            .join(format!("{png_id}.png"))
            .is_file()
    );
    let image = asset_url(
        &mut ws,
        json!({ "_tag": "attachment", "attachmentId": png_id }),
    )
    .await;
    let reply = http(server.addr, "GET", &image, b"", false).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, png);
    assert_eq!(reply.header("content-type"), Some("image/png"));
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    assert!(reply.header("content-disposition").is_none());

    success(
        &call(
            &mut ws,
            "attachments.delete",
            json!({ "attachmentId": png_id }),
        )
        .await,
    );
    assert_eq!(
        http(server.addr, "GET", &image, b"", false).await.status,
        404
    );
}

#[tokio::test]
async fn oversized_and_mismatched_bodies_are_refused() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let (id, url) = upload_url(
        &mut ws,
        json!({ "type": "file", "name": "notes.txt", "mimeType": "text/plain", "sizeBytes": 4 }),
    )
    .await;
    let longer = http(server.addr, "POST", &url, b"12345", false).await;
    assert_eq!(longer.status, 400, "case a longer Content-Length");
    let streamed = http(server.addr, "POST", &url, &vec![b'x'; 64 * 1024], true).await;
    assert_eq!(streamed.status, 400, "case a chunked body past the size");
    assert!(
        String::from_utf8_lossy(&streamed.body).contains("more than 4 bytes"),
        "case {:?}",
        String::from_utf8_lossy(&streamed.body)
    );
    let shorter = http(server.addr, "POST", &url, b"12", true).await;
    assert_eq!(shorter.status, 400, "case a short body");
    let dir = server.state_dir.join("attachments");
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .map(|entries| entries.flatten().map(|entry| entry.file_name()).collect())
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "case nothing stored for {id}: {leftovers:?}"
    );

    let too_big = call(
        &mut ws,
        "attachments.createUploadUrl",
        json!({ "name": "huge.png", "mimeType": "image/png", "sizeBytes": 10 * 1024 * 1024 + 1 }),
    )
    .await;
    assert_eq!(failure(&too_big)["_tag"], "Die", "case {too_big}");
    let svg_image = call(
        &mut ws,
        "attachments.createUploadUrl",
        json!({ "name": "x.svg", "mimeType": "image/svg+xml", "sizeBytes": 3 }),
    )
    .await;
    assert_eq!(failure(&svg_image)["_tag"], "Die", "case {svg_image}");

    let explicit_null_type = call(
        &mut ws,
        "attachments.createUploadUrl",
        json!({ "type": null, "name": "x.png", "mimeType": "image/png", "sizeBytes": 1 }),
    )
    .await;
    assert_eq!(
        explicit_null_type["_tag"], "Failure",
        "case {explicit_null_type}"
    );
    let blank_delete = call(
        &mut ws,
        "attachments.delete",
        json!({ "attachmentId": "  " }),
    )
    .await;
    assert_eq!(blank_delete["_tag"], "Failure", "case {blank_delete}");
}

/// Signs claims with the server's own asset key, to forge what only a bug could produce.
fn signed(state_dir: &Path, claims: &Value) -> String {
    let key = std::fs::read(state_dir.join("secrets/asset-access-signing-key.bin")).expect("key");
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(&key).expect("hmac");
    mac.update(payload.as_bytes());
    format!(
        "{payload}.{}",
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    )
}

#[tokio::test]
async fn forged_expired_and_traversing_requests_are_refused() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let (_, url) = upload_url(
        &mut ws,
        json!({ "type": "file", "name": "a.txt", "mimeType": "text/plain", "sizeBytes": 1 }),
    )
    .await;

    let mut tampered = url.clone();
    tampered.pop();
    tampered.push(if url.ends_with('A') { 'B' } else { 'A' });
    assert_eq!(
        http(server.addr, "POST", &tampered, b"x", false)
            .await
            .status,
        404
    );
    assert_eq!(
        http(
            server.addr,
            "POST",
            "/api/attachments/upload/not-a-token",
            b"x",
            false
        )
        .await
        .status,
        404
    );

    let expired = signed(
        &server.state_dir,
        &json!({ "version": 1, "kind": "attachment-upload", "type": "file",
            "attachmentId": "pending-0f8fad5b-d9cb-469f-a165-70867728950e-txt",
            "name": "a.txt", "mimeType": "text/plain", "sizeBytes": 1, "expiresAt": now_ms() - 1 }),
    );
    let expired_url = format!("/api/attachments/upload/{expired}");
    assert_eq!(
        http(server.addr, "POST", &expired_url, b"x", false)
            .await
            .status,
        404
    );

    // A signed id that tries to leave the attachments folder is never joined to a path.
    let escaping = signed(
        &server.state_dir,
        &json!({ "version": 1, "kind": "attachment", "attachmentId": "../../etc/passwd",
            "expiresAt": now_ms() + 60_000 }),
    );
    let escaping_url = format!("/api/assets/{escaping}/passwd");
    assert_eq!(
        http(server.addr, "GET", &escaping_url, b"", false)
            .await
            .status,
        404
    );

    let traversal = call(
        &mut ws,
        "assets.createUrl",
        json!({ "resource": { "_tag": "attachment", "attachmentId": "../etc/passwd" } }),
    )
    .await;
    assert_eq!(
        failure(&traversal)["error"]["_tag"],
        "AssetAttachmentNotFoundError"
    );

    // A symlink planted under a valid id never resolves to its target.
    let dir = server.state_dir.join("attachments");
    std::fs::create_dir_all(&dir).expect("attachments dir");
    let planted = "pending-0f8fad5b-d9cb-469f-a165-70867728950e";
    std::os::unix::fs::symlink("/etc/passwd", dir.join(format!("{planted}.png"))).expect("symlink");
    let symlinked = call(
        &mut ws,
        "assets.createUrl",
        json!({ "resource": { "_tag": "attachment", "attachmentId": planted } }),
    )
    .await;
    assert_eq!(
        failure(&symlinked)["error"]["_tag"],
        "AssetAttachmentNotFoundError"
    );
    let planted_asset = signed(
        &server.state_dir,
        &json!({ "version": 1, "kind": "attachment", "attachmentId": planted,
            "expiresAt": now_ms() + 60_000 }),
    );
    let planted_url = format!("/api/assets/{planted_asset}/passwd");
    assert_eq!(
        http(server.addr, "GET", &planted_url, b"", false)
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn asset_resources_are_typed_and_first_use_signing_is_concurrency_safe() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    for resource in [
        json!({ "_tag": "not-a-resource" }),
        json!({ "_tag": "attachment" }),
        json!({ "_tag": "attachment", "attachmentId": null }),
    ] {
        let invalid = call(&mut ws, "assets.createUrl", json!({ "resource": resource })).await;
        assert_eq!(invalid["_tag"], "Failure", "case {invalid}");
    }

    let mut tasks = Vec::new();
    for _ in 0..32 {
        let server_full = server.full.clone();
        let addr = server.addr;
        tasks.push(tokio::spawn(async move {
            let mut ws = connect_async(format!(
                "ws://{addr}/ws?orchestrationProtocol=2&wsTicket={server_full}"
            ))
            .await
            .expect("connect")
            .0;
            let issued = call(
                &mut ws,
                "attachments.createUploadUrl",
                json!({ "name": "a.png", "mimeType": "image/png", "sizeBytes": 1 }),
            )
            .await;
            assert_eq!(issued["_tag"], "Success", "case {issued}");
        }));
    }
    for task in tasks {
        task.await.expect("upload url task");
    }
    let key = std::fs::read(
        server
            .state_dir
            .join("secrets/asset-access-signing-key.bin"),
    )
    .expect("asset signing key");
    assert_eq!(key.len(), 32);
}

#[tokio::test]
async fn unreadable_gateway_settings_are_not_silently_swallowed() {
    let server = start().await;
    write_mcp_settings(&server.state_dir);
    let path = server.state_dir.join("settings.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    }
    let mut ws = connect(&server, &server.read_only).await;
    for method in ["mcpGateway.servers", "mcpGateway.serverIcons"] {
        let result = call(&mut ws, method, json!({})).await;
        assert_eq!(result["_tag"], "Failure", "case {method}: {result}");
        assert!(
            result.to_string().contains("ServerSettingsError"),
            "case {method} propagates the I/O failure: {result}"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("restore");
    }
}

#[tokio::test]
async fn attachment_rpcs_need_their_scopes_and_a_session() {
    let server = start().await;
    let mut read_only = connect(&server, &server.read_only).await;
    let denied = call(
        &mut read_only,
        "attachments.createUploadUrl",
        json!({ "name": "a.png", "mimeType": "image/png", "sizeBytes": 1 }),
    )
    .await;
    assert_scope_denied(&denied, "orchestration:operate");
    let denied = call(
        &mut read_only,
        "attachments.delete",
        json!({ "attachmentId": "pending-0f8fad5b-d9cb-469f-a165-70867728950e" }),
    )
    .await;
    assert_scope_denied(&denied, "orchestration:operate");

    let unauthenticated =
        connect_async(format!("ws://{}/ws?orchestrationProtocol=2", server.addr)).await;
    let Err(tokio_tungstenite::tungstenite::Error::Http(response)) = unauthenticated else {
        panic!("case a socket without a ticket must be refused");
    };
    assert_eq!(response.status().as_u16(), 401);
}
