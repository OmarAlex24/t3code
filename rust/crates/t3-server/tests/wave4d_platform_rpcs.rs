//! End-to-end Wave 4D coverage over a real listener, real SQLite state, WebSocket RPC transport,
//! and the mounted guest/link/auth HTTP routes, including the hardening regressions: guest file
//! reads, diff stripping, invite verification, link-session claims, link fencing, connect-device
//! scopes and `preview.stopLocalServer` process ownership.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use futures_util::{SinkExt as _, StreamExt as _};
use hmac::{Hmac, Mac as _};
use serde_json::{Value, json};
use sha2::Sha256;
use t3_contracts::EnvironmentId;
use t3_contracts::auth::AuthEnvironmentScope;
use t3_contracts::base::WireString as _;
use t3_rpc::auth::AuthConfig;
use t3_rpc::ws::RpcState;
use t3_server::handlers::{ConfigInputs, ServerContext, build_server_config, rpc_router};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
type HmacSha256 = Hmac<Sha256>;

const FULL: [AuthEnvironmentScope; 7] = [
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::TerminalOperate,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::SettingsWrite,
    AuthEnvironmentScope::PreviewOperate,
    AuthEnvironmentScope::AccessRead,
    AuthEnvironmentScope::AccessWrite,
];
const READ_ONLY: [AuthEnvironmentScope; 1] = [AuthEnvironmentScope::OrchestrationRead];
/// Everything but `access:write`, which the connect-device routes require on their own.
const MAINTAIN_NO_ACCESS_WRITE: [AuthEnvironmentScope; 3] = [
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::AccessRead,
    AuthEnvironmentScope::EnvironmentMaintain,
];

const ATTACHMENT_SHARED: &str = "thread-guest-11111111-1111-4111-8111-111111111111";
const ATTACHMENT_DISMISSED: &str = "thread-guest-22222222-2222-4222-8222-222222222222";
const ATTACHMENT_UNLISTED: &str = "thread-guest-44444444-4444-4444-8444-444444444444";
const RENDER_ATTACHMENT: &str = "thread-guest-33333333-3333-4333-8333-333333333333-html";
const PNG: [u8; 12] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
const AT: &str = "2026-01-01T00:00:00.000Z";
const FUTURE: &str = "2099-01-01T00:00:00.000Z";

struct Server {
    _home: tempfile::TempDir,
    state_dir: PathBuf,
    db_path: PathBuf,
    addr: SocketAddr,
    full: String,
    read_only: String,
    full_bearer: String,
    maintain_bearer: String,
    read_bearer: String,
    link_bearer: String,
    spoofed_link_bearer: String,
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

fn insert_item(conn: &rusqlite::Connection, ordinal: i64, item: &Value) {
    conn.execute(
        "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id,thread_id,ordinal,type,status,updated_at,payload_json) VALUES (?1,?2,?3,?4,'completed',?5,?6)",
        rusqlite::params![
            item["id"].as_str().expect("id"),
            item["threadId"].as_str().expect("thread"),
            ordinal,
            item["type"].as_str().expect("type"),
            AT,
            item.to_string()
        ],
    )
    .expect("item");
}

fn insert_thread(conn: &rusqlite::Connection, id: &str, payload: &Value) {
    conn.execute(
        "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, default_provider, runtime_mode, interaction_mode, created_at, updated_at, payload_json) VALUES (?1,'project-1','Guest','codex','full-access','default',?2,?2,?3)",
        rusqlite::params![id, AT, payload.to_string()],
    )
    .expect("thread");
}

fn shots(state_dir: &Path) -> PathBuf {
    state_dir.join("shots")
}

#[allow(clippy::too_many_lines)]
fn seed(db: &Path, state_dir: &Path) {
    let conn = rusqlite::Connection::open(db).expect("db");
    let image = |id: &str| json!({"type":"image","id":id,"name":"a.png","mimeType":"image/png","sizeBytes":12});
    insert_thread(
        &conn,
        "thread-guest",
        &json!({
            "id":"thread-guest","title":"Shared","createdAt":AT,"updatedAt":AT,"archivedAt":null,"deletedAt":null,
            "modelSelection":{"instanceId":"codex","model":"gpt-test"},
            "guestShare":{
                "id":"share-one","host":"guest.example.com","createdAt":AT,"expiresAt":FUTURE,"guestName":null,
                "messages":[
                    {"id":"m-sent","text":"hi","status":"sent","submittedAt":AT,"attachments":[image(ATTACHMENT_SHARED)]},
                    {"id":"m-dismissed","text":"no","status":"dismissed","submittedAt":AT,"attachments":[image(ATTACHMENT_DISMISSED)]}
                ]
            }
        }),
    );
    insert_thread(
        &conn,
        "thread-deleted",
        &json!({"id":"thread-deleted","createdAt":AT,"updatedAt":AT,"archivedAt":null,"deletedAt":AT}),
    );
    let real = shots(state_dir).join("real.png");
    let fake = shots(state_dir).join("fake.png");
    let link = shots(state_dir).join("link.png");
    let reply = format!(
        "Here: ![real]({}) ![fake]({}) ![link]({}) ![passwd](/etc/passwd) and {ATTACHMENT_UNLISTED}",
        real.display(),
        fake.display(),
        link.display()
    );
    for (ordinal, item) in [
        json!({"id":"item-shared","threadId":"thread-guest","ordinal":1,"type":"assistant_message","status":"completed","text":reply}),
        json!({"id":"item-user","threadId":"thread-guest","ordinal":2,"type":"user_message","status":"completed","text":format!("![x]({}/user.png) {ATTACHMENT_UNLISTED}", shots(state_dir).display())}),
        json!({"id":"item-diff","threadId":"thread-guest","ordinal":3,"type":"file_change","status":"completed","path":"src/a.rs","diffStr":"SECRET-DIFF","oldStr":"SECRET-OLD","newStr":"SECRET-NEW"}),
        json!({"id":"item-command","threadId":"thread-guest","ordinal":4,"type":"command_execution","status":"completed","command":"ls","aggregatedOutput":"a.txt\n"}),
        json!({"id":"item-render","threadId":"thread-guest","ordinal":5,"type":"dynamic_tool","status":"completed","toolName":"mcp__t3-code__html_render","output":{"structuredContent":{"htmlRender":{"attachmentId":RENDER_ATTACHMENT,"title":"Chart","height":300}}}}),
        json!({"id":"item-tool","threadId":"thread-guest","ordinal":6,"type":"dynamic_tool","status":"completed","toolName":"mcp__other__html_render","output":{"htmlRender":{"attachmentId":RENDER_ATTACHMENT,"title":"x","height":1}}}),
    ]
    .iter()
    .enumerate()
    {
        insert_item(&conn, i64::try_from(ordinal).expect("ordinal"), item);
    }
    conn.execute(
        "INSERT INTO peer_environment_links (environment_id,secret_name,label,urls_json,access,linked_at,expires_at,fenced) VALUES ('env-peer','peer-test-secret','Peer','[\"https://peer.example.com\"]','read-only',?1,?2,1)",
        [AT, FUTURE],
    )
    .expect("peer row");
    // A link minted before fencing: its future `expires_at` must never revive it.
    conn.execute(
        "INSERT INTO peer_environment_links (environment_id,secret_name,label,urls_json,access,linked_at,expires_at,fenced) VALUES ('env-legacy','legacy-secret','Legacy','[\"http://127.0.0.1:9\"]','read-only',?1,?2,0)",
        [AT, FUTURE],
    )
    .expect("legacy row");
}

fn write_files(state_dir: &Path) {
    let secrets = t3_server::auth::secrets_dir(state_dir);
    std::fs::create_dir_all(&secrets).expect("secrets");
    std::fs::write(secrets.join("guest-share-signing-key.bin"), [7u8; 32]).expect("guest key");
    std::fs::write(secrets.join("peer-test-secret.bin"), b"peer-token-secret").expect("peer");
    std::fs::write(secrets.join("legacy-secret.bin"), b"legacy-token").expect("legacy");
    let attachments = state_dir.join("attachments");
    std::fs::create_dir_all(&attachments).expect("attachments");
    for id in [ATTACHMENT_SHARED, ATTACHMENT_DISMISSED, ATTACHMENT_UNLISTED] {
        std::fs::write(attachments.join(format!("{id}.png")), PNG).expect("attachment");
    }
    std::fs::write(
        attachments.join(format!("{RENDER_ATTACHMENT}.html")),
        "<h1>chart</h1>",
    )
    .expect("render");
    std::fs::create_dir_all(shots(state_dir)).expect("shots");
    std::fs::write(shots(state_dir).join("real.png"), PNG).expect("real");
    std::fs::write(shots(state_dir).join("fake.png"), b"root:x:0:0:root").expect("fake");
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/passwd", shots(state_dir).join("link.png")).expect("link");
}

async fn start() -> Server {
    start_with(true).await
}

#[allow(clippy::too_many_lines)]
async fn start_with(betas_on: bool) -> Server {
    let home = tempfile::tempdir().expect("tempdir");
    let paths = t3_server::bootstrap::derive_server_paths(home.path());
    std::fs::create_dir_all(&paths.state_dir).expect("state");
    let mut conn = rusqlite::Connection::open(&paths.db_path).expect("db");
    t3_sqlite::migrations::run_all(&mut conn).expect("migrate");
    drop(conn);
    write_files(&paths.state_dir);
    seed(&paths.db_path, &paths.state_dir);
    std::fs::write(
        paths.state_dir.join("settings.json"),
        json!({"guestSharingEnabled":betas_on,"linkedEnvironmentsEnabled":betas_on}).to_string(),
    )
    .expect("settings");

    let pool = Arc::new(t3_sqlite::pool::SqlitePool::open(&paths.db_path, 2).expect("pool"));
    let config = build_server_config(&ConfigInputs {
        environment_id: EnvironmentId::decode("env-wave4d").expect("environment"),
        host: "127.0.0.1".to_owned(),
        desktop: false,
        cwd: home.path().display().to_string(),
        keybindings_config_path: paths.keybindings_config_path.clone(),
        logs_dir: paths.logs_dir.clone(),
        database_migration: None,
    })
    .expect("config");
    let auth = t3_server::auth::open_auth_store(&paths, AuthConfig::default()).expect("auth");
    let bearer = |scopes: &[AuthEnvironmentScope]| {
        auth.issue_session("wave4d-test", scopes, 3_600_000, None, now_ms())
            .expect("session")
    };
    let ticket = |scopes: &[AuthEnvironmentScope]| {
        auth.issue_ws_ticket(&bearer(scopes).session, None, now_ms())
            .expect("ticket")
            .ticket
    };
    let full = ticket(&FULL);
    let read_only = ticket(&READ_ONLY);
    let full_bearer = bearer(&FULL).access_token;
    let maintain_bearer = bearer(&MAINTAIN_NO_ACCESS_WRITE).access_token;
    let read_bearer = bearer(&READ_ONLY).access_token;
    let link_bearer = auth
        .issue_peer_link_session(&READ_ONLY, 3_600_000, now_ms())
        .expect("link session")
        .access_token;
    // An ordinary agent session whose label claims to be a link: the label must not matter.
    let spoofed = auth
        .issue_session("mcp-client", &READ_ONLY, 3_600_000, None, now_ms())
        .expect("agent session");
    let spoofed_id = spoofed.session.session_id.clone();
    pool.write(move |conn| {
        conn.execute(
            "UPDATE auth_sessions SET client_label='T3 Code · Peer' WHERE session_id=?1",
            [spoofed_id],
        )?;
        Ok(())
    })
    .await
    .expect("label");
    let state_dir = paths.state_dir.clone();
    let db_path = paths.db_path.clone();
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
    let addr = listener.local_addr().expect("addr");
    let app = t3_server::http::app(ctx, rpc);
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    Server {
        _home: home,
        state_dir,
        db_path,
        addr,
        full,
        read_only,
        full_bearer,
        maintain_bearer,
        read_bearer,
        link_bearer,
        spoofed_link_bearer: spoofed.access_token,
    }
}

async fn connect(server: &Server, ticket: &str) -> Ws {
    connect_async(format!(
        "ws://{}/ws?orchestrationProtocol=2&wsTicket={ticket}",
        server.addr
    ))
    .await
    .expect("connect")
    .0
}

async fn send_request(ws: &mut Ws, method: &str, payload: Value) -> String {
    let id = format!("{method}-{}", now_ms());
    ws.send(Message::Text(
        json!({"_tag":"Request","id":id,"tag":method,"payload":payload,"headers":[]})
            .to_string()
            .into(),
    ))
    .await
    .expect("send");
    id
}

async fn next_frame(ws: &mut Ws) -> Value {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(15), ws.next())
            .await
            .expect("reply")
            .expect("socket")
            .expect("frame");
        if let Message::Text(text) = message {
            return serde_json::from_str(&text).expect("json");
        }
    }
}

async fn call(ws: &mut Ws, method: &str, payload: Value) -> Value {
    let id = send_request(ws, method, payload).await;
    loop {
        let frame = next_frame(ws).await;
        if frame["_tag"] == "Exit" && frame["requestId"] == id {
            return frame["exit"].clone();
        }
    }
}

/// A streamed call's chunk values, acknowledged one by one, and its exit.
async fn call_stream(ws: &mut Ws, method: &str, payload: Value) -> (Vec<Value>, Value) {
    let id = send_request(ws, method, payload).await;
    let mut values = Vec::new();
    loop {
        let frame = next_frame(ws).await;
        if frame["requestId"] != id {
            continue;
        }
        match frame["_tag"].as_str() {
            Some("Chunk") => {
                values.extend(frame["values"].as_array().cloned().unwrap_or_default());
                ws.send(Message::Text(
                    json!({"_tag":"Ack","requestId":id}).to_string().into(),
                ))
                .await
                .expect("ack");
            }
            Some("Exit") => return (values, frame["exit"].clone()),
            _ => {}
        }
    }
}

fn success(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Success", "got {exit}");
    &exit["value"]
}
fn failure(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Failure", "got {exit}");
    &exit["cause"][0]
}
fn failed_error(exit: &Value) -> &Value {
    &failure(exit)["error"]
}
fn denied(exit: &Value) {
    assert_eq!(
        failed_error(exit)["_tag"],
        "EnvironmentAuthorizationError",
        "got {exit}"
    );
}
fn defected(exit: &Value, what: &str) {
    assert_eq!(exit["_tag"], "Failure", "{what} accepted: {exit}");
    assert_eq!(
        exit["cause"][0]["_tag"], "Die",
        "{what} was not a defect: {exit}"
    );
}

struct Http {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}
impl Http {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("json body")
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    fn no_store(&self) -> bool {
        self.header("cache-control")
            .is_some_and(|value| value.starts_with("no-store"))
    }
}

async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    body: &[u8],
    extra_headers: &[(&str, &str)],
) -> Http {
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.expect("head");
    stream.write_all(body).await.expect("body");
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw).await;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("split");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("status");
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect();
    let mut body = raw[split + 4..].to_vec();
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        body = dechunk(&body);
    }
    Http {
        status,
        headers,
        body,
    }
}

fn dechunk(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = raw;
    while let Some(line_end) = rest.windows(2).position(|w| w == b"\r\n") {
        let size = usize::from_str_radix(
            String::from_utf8_lossy(&rest[..line_end])
                .split(';')
                .next()
                .unwrap_or("0")
                .trim(),
            16,
        )
        .unwrap_or(0);
        if size == 0 {
            break;
        }
        let start = line_end + 2;
        out.extend_from_slice(&rest[start..start + size]);
        rest = &rest[start + size + 2..];
    }
    out
}

fn invite_tag(share: &str, length: usize) -> String {
    let mut mac = HmacSha256::new_from_slice(&[7u8; 32]).expect("hmac");
    mac.update(format!("guest-invite:{share}").as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&mac.finalize().into_bytes()[..length])
}

fn guest_credential() -> String {
    format!("share-one.{}", invite_tag("share-one", 16))
}

fn encode(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

async fn redeem(server: &Server, credential: &str, name: &str) -> Http {
    let body = json!({"credential":credential,"name":name}).to_string();
    http(
        server.addr,
        "POST",
        "/api/guest/redeem",
        body.as_bytes(),
        &[("Content-Type", "application/json")],
    )
    .await
}

/// Redeems the seeded invite and returns the guest's `Cookie` pair.
async fn guest_cookie(server: &Server) -> String {
    let redeemed = redeem(server, &guest_credential(), "  Ada  ").await;
    assert_eq!(redeemed.status, 204, "{}", redeemed.text());
    assert!(redeemed.no_store());
    redeemed
        .header("set-cookie")
        .expect("cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned()
}

async fn guest_get(server: &Server, cookie: &str, path: &str) -> Http {
    http(server.addr, "GET", path, b"", &[("Cookie", cookie)]).await
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn preview_lifecycle_security_and_scopes() {
    let server = start().await;
    let mut full = connect(&server, &server.full).await;
    let mut read = connect(&server, &server.read_only).await;
    for url in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "javascript:123",
        "data:80/foo",
        "vbscript:msgbox",
        "https://user@example.com",
    ] {
        let exit = call(
            &mut full,
            "preview.open",
            json!({"threadId":"thread-guest","url":url}),
        )
        .await;
        assert_eq!(
            failed_error(&exit)["_tag"],
            "PreviewInvalidUrlError",
            "{url} accepted: {exit}"
        );
    }
    let protocol = call(
        &mut full,
        "preview.open",
        json!({"threadId":"thread-guest","url":"javascript:123"}),
    )
    .await;
    assert_eq!(failed_error(&protocol)["reason"], "unsupported-protocol");
    assert_eq!(failed_error(&protocol)["protocol"], "javascript:");
    // TS `normalizePreviewUrl`: remote hosts default to https, loopback names to http.
    for (input, expected) in [
        ("example.com", "https://example.com/"),
        ("localhost:3000", "http://localhost:3000/"),
        ("app.localhost:5173/x", "http://app.localhost:5173/x"),
        ("0.0.0.0:8080", "http://0.0.0.0:8080/"),
        ("http://example.com", "http://example.com/"),
    ] {
        let opened = call(
            &mut full,
            "preview.open",
            json!({"threadId":"thread-guest","url":input}),
        )
        .await;
        assert_eq!(
            success(&opened)["navStatus"]["url"],
            expected,
            "{input} normalized wrongly"
        );
    }
    let null_url = call(
        &mut full,
        "preview.open",
        json!({"threadId":"thread-guest","url":null}),
    )
    .await;
    defected(&null_url, "a null optional url");
    let opened = call(
        &mut full,
        "preview.open",
        json!({"threadId":"thread-guest","url":"http://localhost:3000"}),
    )
    .await;
    let tab = success(&opened)["tabId"].as_str().expect("tab").to_owned();
    let listed = call(
        &mut full,
        "preview.list",
        json!({"threadId":"thread-guest"}),
    )
    .await;
    assert!(
        success(&listed)["sessions"]
            .as_array()
            .expect("sessions")
            .iter()
            .any(|s| s["tabId"] == tab.as_str())
    );
    let resized = call(&mut full, "preview.resize", json!({"threadId":"thread-guest","tabId":tab,"viewport":{"_tag":"freeform","width":800,"height":600}})).await;
    success(&resized);
    let bad = call(&mut full, "preview.resize", json!({"threadId":"thread-guest","tabId":tab,"viewport":{"_tag":"freeform","width":1,"height":8192}})).await;
    assert_eq!(bad["_tag"], "Failure", "out of bounds resize accepted");
    let null_tab = call(
        &mut full,
        "preview.close",
        json!({"threadId":"thread-guest","tabId":null}),
    )
    .await;
    defected(&null_tab, "a null optional tabId");
    let closed = call(
        &mut full,
        "preview.close",
        json!({"threadId":"thread-guest","tabId":tab}),
    )
    .await;
    success(&closed);
    let denied_open = call(
        &mut read,
        "preview.open",
        json!({"threadId":"thread-guest","url":"https://example.com"}),
    )
    .await;
    denied(&denied_open);
}

/// Spawns `sh` running a Python listener, optionally in its own process group, and returns
/// the shell, the listener's pid and its port.
async fn spawn_listener(own_group: bool) -> Option<(tokio::process::Child, i64, i64)> {
    let script = format!(
        "import os,socket,time\n{}s=socket.socket()\ns.bind(('127.0.0.1',0))\ns.listen()\nprint(s.getsockname()[1],os.getpid(),flush=True)\ntime.sleep(60)\n",
        if own_group { "os.setpgid(0,0)\n" } else { "" }
    );
    // `; true` keeps `sh` as the listener's parent instead of exec-ing it.
    let mut child = tokio::process::Command::new("sh")
        .arg("-c")
        .arg("python3 -c \"$0\"; true")
        .arg(script)
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut line = String::new();
    tokio::io::BufReader::new(child.stdout.take()?)
        .read_line(&mut line)
        .await
        .ok()?;
    let mut fields = line.split_whitespace().map(str::parse::<i64>);
    let (Some(Ok(port)), Some(Ok(pid))) = (fields.next(), fields.next()) else {
        return None;
    };
    Some((child, pid, port))
}

fn alive(pid: i64) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|stat| stat.split_whitespace().nth(2) != Some("Z"))
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stop_local_server_signals_only_an_owned_listener_in_its_own_group() {
    let server = start().await;
    let mut full = connect(&server, &server.full).await;
    let own_pid = i64::from(std::process::id());
    let port = i64::from(server.addr.port());
    let stop = |pid: i64, port: i64| json!({"pid":pid,"port":port});
    // This server itself, on its own port: never.
    let itself = call(&mut full, "preview.stopLocalServer", stop(own_pid, port)).await;
    assert_eq!(failed_error(&itself)["reason"], "shared-group", "{itself}");
    // A pid the port does not belong to (init): never signaled.
    let init = call(&mut full, "preview.stopLocalServer", stop(1, port)).await;
    assert_eq!(failed_error(&init)["reason"], "not-found", "{init}");
    if std::process::Command::new("ss").arg("-V").output().is_err() {
        eprintln!("skipping process-tree checks: `ss` is not installed");
        return;
    }
    let Some((mut shared, shared_pid, shared_port)) = spawn_listener(false).await else {
        eprintln!("skipping process-tree checks: python3 is not available");
        return;
    };
    // An owned listener still in this server's process group would take the server down.
    let refused = call(
        &mut full,
        "preview.stopLocalServer",
        stop(shared_pid, shared_port),
    )
    .await;
    assert_eq!(
        failed_error(&refused)["reason"],
        "shared-group",
        "{refused}"
    );
    assert!(alive(shared_pid), "a shared-group listener was signaled");
    let _ = shared.kill().await;
    // The pid must be the listener on that exact port.
    let (mut own, own_listener, own_port) = spawn_listener(true).await.expect("listener");
    let wrong_port = call(
        &mut full,
        "preview.stopLocalServer",
        stop(own_listener, port),
    )
    .await;
    assert_eq!(failed_error(&wrong_port)["reason"], "not-found");
    let stopped = call(
        &mut full,
        "preview.stopLocalServer",
        stop(own_listener, own_port),
    )
    .await;
    success(&stopped);
    let _ = tokio::time::timeout(Duration::from_secs(10), own.wait()).await;
    assert!(!alive(own_listener), "the owned listener survived");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn device_methods_follow_the_contract() {
    let server = start().await;
    let mut full = connect(&server, &server.full).await;
    let mut read = connect(&server, &server.read_only).await;
    let initial = call(&mut full, "device.list", json!({})).await;
    let initial = success(&initial);
    assert_eq!(initial["hostStatus"], "disabled");
    assert!(initial["hosts"][0].get("tooling").is_none(), "{initial}");
    assert!(initial["hosts"][0].get("tools").is_none());
    let configured = call(
        &mut full,
        "device.configure",
        json!({"enabled":true,"onboardingCompleted":true,"agentAccessEnabled":true}),
    )
    .await;
    let configured = success(&configured);
    assert_eq!(configured["hostStatus"], "idle", "configure returns state");
    assert_eq!(configured["onboardingCompleted"], true);
    let partial = call(&mut full, "device.configure", json!({})).await;
    assert_eq!(success(&partial)["agentAccessEnabled"], true);
    let update = call(&mut full, "device.list", json!({"updateTool":"hub"})).await;
    assert_eq!(failed_error(&update)["_tag"], "DeviceHostUnavailableError");
    let detail = call(&mut full, "device.detail", json!({"deviceId":"emulator-1"})).await;
    assert_eq!(failed_error(&detail)["_tag"], "DeviceNotFoundError");
    let open = call(
        &mut full,
        "device.open",
        json!({"threadId":"thread-guest","deviceId":"emulator-1","platform":"android"}),
    )
    .await;
    assert_eq!(failed_error(&open)["_tag"], "DeviceNotFoundError");
    let open_missing = call(&mut full, "device.open", json!({"deviceId":"emulator-1"})).await;
    defected(&open_missing, "device.open without threadId/platform");
    let close_all = call(
        &mut full,
        "device.close",
        json!({"threadId":"thread-guest"}),
    )
    .await;
    success(&close_all);
    let close_missing = call(&mut full, "device.close", json!({"deviceId":"emulator-1"})).await;
    defected(&close_missing, "device.close without threadId");
    for device in [
        "x;rm -rf /",
        "-oProxyCommand=x",
        "a b",
        "a'b",
        "a\"b",
        "a(b)",
    ] {
        let exit = call(&mut full, "device.detail", json!({"deviceId":device})).await;
        defected(&exit, device);
    }
    let bad_host = call(
        &mut full,
        "device.detail",
        json!({"hostId":"-bad","deviceId":"emulator-1"}),
    )
    .await;
    defected(&bad_host, "a flag-like host id");
    let shutdown = call(
        &mut full,
        "device.shutdown",
        json!({"deviceId":"emulator-1","platform":"ios"}),
    )
    .await;
    assert_eq!(failed_error(&shutdown)["_tag"], "DeviceNotFoundError");
    let action = call(
        &mut full,
        "device.action",
        json!({"deviceId":"emulator-1","type":"shake"}),
    )
    .await;
    assert_eq!(failed_error(&action)["_tag"], "DeviceNotFoundError");
    let host = call(
        &mut full,
        "device.testHost",
        json!({"kind":"ssh","id":"mac-mini","label":"Mac mini","target":"me@mac","port":22}),
    )
    .await;
    let host = success(&host);
    assert_eq!(host["kind"], "ssh");
    assert_eq!(host["id"], "mac-mini");
    assert_eq!(host["hubInstalled"], false);
    for config in [
        json!({"id":"local","label":"L","target":"me@mac"}),
        json!({"id":"mac","label":"L","target":"-oProxyCommand=evil"}),
        json!({"id":"mac","label":"L","target":"me@mac evil"}),
        json!({"id":"-mac","label":"L","target":"me@mac"}),
        json!({"id":"mac","label":"L","target":"me@mac","port":70000}),
    ] {
        let exit = call(&mut full, "device.testHost", config.clone()).await;
        defected(&exit, &config.to_string());
    }
    let eas = call(&mut full, "device.easAccount", json!({})).await;
    assert_eq!(failed_error(&eas)["_tag"], "DeviceEasAccountError");
    assert!(failed_error(&eas)["reason"].is_string());
    let simlock = call(&mut full, "device.simlockIdentity", json!({})).await;
    assert_eq!(failed_error(&simlock)["_tag"], "DeviceSimlockIdentityError");
    for method in ["device.configure", "device.open", "device.close"] {
        let exit = call(
            &mut read,
            method,
            json!({"threadId":"thread-guest","deviceId":"emulator-1","enabled":true}),
        )
        .await;
        denied(&exit);
    }
}

/// A stand-in linked environment on loopback: its descriptor's capabilities, a thread item
/// that renews the link, and a thread stream with heartbeat, multi-line and unknown events.
async fn fake_peer(environment_id: &'static str, capabilities: Value) -> SocketAddr {
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use axum::response::IntoResponse as _;
    let authorized = |headers: &HeaderMap| {
        headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            == Some("Bearer fake-token")
    };
    let app = axum::Router::new()
        .route(
            "/.well-known/t3/environment",
            axum::routing::get(move || {
                let capabilities = capabilities.clone();
                async move {
                    axum::Json(json!({"environmentId":environment_id,"label":"Fake","capabilities":capabilities}))
                }
            }),
        )
        .route(
            "/api/links/thread/item",
            axum::routing::get(move |headers: HeaderMap| async move {
                if !authorized(&headers) {
                    return (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(json!({"error":"unauthorized"})),
                    )
                        .into_response();
                }
                let mut response =
                    axum::Json(json!({"item":{"id":"remote-item"}})).into_response();
                response.headers_mut().insert(
                    "t3-link-expires-at",
                    HeaderValue::from_static("2099-06-01T00:00:00.000Z"),
                );
                response
            }),
        )
        .route(
            "/api/links/thread/history",
            axum::routing::get(|| async {
                (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({"error":"thread_not_found"})),
                )
            }),
        )
        .route(
            "/api/links/thread/stream",
            axum::routing::get(|| async {
                ": ping\n\ndata: {\"kind\":\ndata: \"snapshot\"}\n\ndata: {\"kind\":\"unknown-event\"}\n\ndata: not-json\n\n"
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind peer");
    let addr = listener.local_addr().expect("peer addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("peer") });
    addr
}

fn add_peer(server: &Server, environment_id: &str, origin: &str) {
    let conn = rusqlite::Connection::open(&server.db_path).expect("db");
    let secret = format!("{environment_id}-secret");
    conn.execute(
        "INSERT INTO peer_environment_links (environment_id,secret_name,label,urls_json,access,linked_at,expires_at,fenced) VALUES (?1,?2,'Fake',?3,'read-only',?4,?5,1)",
        rusqlite::params![environment_id, secret, json!([origin]).to_string(), AT, FUTURE],
    )
    .expect("peer");
    std::fs::write(
        t3_server::auth::secrets_dir(&server.state_dir).join(format!("{secret}.bin")),
        b"fake-token",
    )
    .expect("secret");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn peer_links_fence_legacy_links_check_capabilities_and_relay_frames() {
    let server = start().await;
    let mut full = connect(&server, &server.full).await;
    let list = call(&mut full, "peerLinks.list", json!({})).await;
    let text = success(&list).to_string();
    assert!(text.contains("env-peer"));
    assert!(!text.contains("peer-token-secret") && !text.contains("peer-test-secret"));
    let legacy = success(&list)["links"]
        .as_array()
        .expect("links")
        .iter()
        .find(|link| link["environmentId"] == "env-legacy")
        .cloned()
        .expect("legacy listed");
    assert_eq!(legacy["status"], "expired", "{legacy}");
    assert_eq!(
        legacy["expiresAt"], AT,
        "an unfenced link ends when it was made"
    );
    let names = call(&mut full, "peerLinks.names", json!({})).await;
    let names = success(&names).to_string();
    assert!(names.contains("env-peer"));
    assert!(!names.contains("env-legacy"), "an unfenced link was named");
    // The legacy link is never resolved, so its token is never sent anywhere.
    let blocked = call(
        &mut full,
        "peerLinks.threadItem",
        json!({"environmentId":"env-legacy","threadId":"t","itemId":"i"}),
    )
    .await;
    assert_eq!(failed_error(&blocked)["_tag"], "PeerLinkThreadReadError");
    assert_eq!(failed_error(&blocked)["reason"], "expired", "{blocked}");
    for url in [
        "https://user:pass@example.com",
        "https://example.com/\r\nx",
        "file:///etc/passwd",
        "http://example.com",
        "http://[fd7a:115c:a1e1::1]",
    ] {
        let exit = call(
            &mut full,
            "peerLinks.link",
            json!({"url":url,"pairingCode":"pair","access":"read-only"}),
        )
        .await;
        assert_eq!(exit["_tag"], "Failure", "{url:?} accepted");
    }
    let tailnet_v6 = call(
        &mut full,
        "peerLinks.link",
        json!({"url":"http://[fd7a:115c:a1e0::1]:1","pairingCode":"pair","access":"approval-required"}),
    )
    .await;
    assert!(
        !failed_error(&tailnet_v6)["message"]
            .as_str()
            .unwrap_or_default()
            .contains("plain http"),
        "a Tailscale IPv6 address was refused as plain http: {tailnet_v6}"
    );
    let plan = call(
        &mut full,
        "peerLinks.link",
        json!({"url":"https://example.com","pairingCode":"pair","access":"plan"}),
    )
    .await;
    defected(&plan, "the invalid `plan` access level");
    let missing = call(
        &mut full,
        "peerLinks.threadItem",
        json!({"environmentId":"env-missing","threadId":"thread-guest","itemId":"item-shared"}),
    )
    .await;
    assert_eq!(failed_error(&missing)["reason"], "unknown_link");

    // A peer that cannot fence linked work is refused before its token is sent.
    let old = fake_peer("env-old", json!({"linkThreadStream":true})).await;
    add_peer(&server, "env-old", &format!("http://{old}"));
    let incompatible = call(
        &mut full,
        "peerLinks.threadItem",
        json!({"environmentId":"env-old","threadId":"t","itemId":"i"}),
    )
    .await;
    assert_eq!(
        failed_error(&incompatible)["reason"],
        "incompatible",
        "{incompatible}"
    );

    let fake = fake_peer(
        "env-fake",
        json!({"mcpModeLimitHeader":true,"linkFence":true,"linkThreadStream":true}),
    )
    .await;
    add_peer(&server, "env-fake", &format!("http://{fake}"));
    let item = call(
        &mut full,
        "peerLinks.threadItem",
        json!({"environmentId":"env-fake","threadId":"t","itemId":"remote-item"}),
    )
    .await;
    assert_eq!(success(&item)["item"]["id"], "remote-item");
    let renewed: String = rusqlite::Connection::open(&server.db_path)
        .expect("db")
        .query_row(
            "SELECT expires_at FROM peer_environment_links WHERE environment_id='env-fake'",
            [],
            |row| row.get(0),
        )
        .expect("row");
    assert_eq!(
        renewed, "2099-06-01T00:00:00.000Z",
        "the peer's renewal was not recorded"
    );
    let history = call(
        &mut full,
        "peerLinks.threadHistoryPage",
        json!({"environmentId":"env-fake","threadId":"t","cursor":"c"}),
    )
    .await;
    assert_eq!(failed_error(&history)["reason"], "thread_not_found");
    let (frames, exit) = call_stream(
        &mut full,
        "peerLinks.subscribeThread",
        json!({"environmentId":"env-fake","threadId":"t"}),
    )
    .await;
    assert_eq!(frames, vec![json!({"kind":"snapshot"})], "{frames:?}");
    assert_eq!(failed_error(&exit)["reason"], "unreachable");

    let unlinked = call(
        &mut full,
        "peerLinks.unlink",
        json!({"environmentId":"env-peer"}),
    )
    .await;
    assert_eq!(success(&unlinked)["removed"], true);
    assert!(
        !server
            .state_dir
            .join("secrets/peer-test-secret.bin")
            .exists()
    );
}

#[tokio::test]
async fn peer_link_reads_and_links_respect_the_linked_environments_beta() {
    let server = start_with(false).await;
    let mut full = connect(&server, &server.full).await;
    let read = call(
        &mut full,
        "peerLinks.threadItem",
        json!({"environmentId":"env-peer","threadId":"t","itemId":"i"}),
    )
    .await;
    assert_eq!(failed_error(&read)["reason"], "disabled");
    let link = call(
        &mut full,
        "peerLinks.link",
        json!({"url":"https://example.com","pairingCode":"p","access":"read-only"}),
    )
    .await;
    assert_eq!(failed_error(&link)["reason"], "disabled");
    let route = http(
        server.addr,
        "GET",
        "/api/links/thread/item?thread=thread-guest&item=item-shared",
        b"",
        &[("Authorization", &format!("Bearer {}", server.link_bearer))],
    )
    .await;
    assert_eq!(route.status, 403);
    assert_eq!(route.json()["error"], "linked_environments_off");
}

#[tokio::test]
async fn link_thread_routes_admit_only_signed_link_sessions() {
    let server = start().await;
    let item = "/api/links/thread/item?thread=thread-guest&item=item-shared";
    let no_auth = http(server.addr, "GET", item, b"", &[]).await;
    assert_eq!(no_auth.status, 401);
    let wrong = http(
        server.addr,
        "GET",
        item,
        b"",
        &[("Authorization", "Bearer invalid")],
    )
    .await;
    assert_eq!(wrong.status, 401);
    let spoofed = http(
        server.addr,
        "GET",
        item,
        b"",
        &[(
            "Authorization",
            &format!("Bearer {}", server.spoofed_link_bearer),
        )],
    )
    .await;
    assert_eq!(
        spoofed.status, 403,
        "a client_label claim admitted an agent"
    );
    assert_eq!(spoofed.json()["error"], "not_a_link_session");
    let origin = http(
        server.addr,
        "GET",
        item,
        b"",
        &[
            ("Authorization", &format!("Bearer {}", server.link_bearer)),
            ("Origin", "https://evil.example"),
        ],
    )
    .await;
    assert_eq!(origin.json()["error"], "origin_not_allowed");
    // The scheme matches in any case.
    let valid = http(
        server.addr,
        "GET",
        item,
        b"",
        &[("Authorization", &format!("bearer {}", server.link_bearer))],
    )
    .await;
    assert_eq!(valid.status, 200, "{}", valid.text());
    assert_eq!(valid.json()["item"]["id"], "item-shared");
    assert!(valid.no_store());
    assert!(valid.header("t3-link-expires-at").is_some());
    let deleted = http(
        server.addr,
        "GET",
        "/api/links/thread/item?thread=thread-deleted&item=x",
        b"",
        &[("Authorization", &format!("Bearer {}", server.link_bearer))],
    )
    .await;
    assert_eq!(deleted.status, 404);
    assert_eq!(deleted.json()["error"], "thread_not_found");
    let stream = http(
        server.addr,
        "GET",
        "/api/links/thread/stream?thread=thread-guest",
        b"",
        &[("Authorization", &format!("Bearer {}", server.link_bearer))],
    )
    .await;
    assert_eq!(stream.status, 200);
    assert_eq!(stream.header("x-accel-buffering"), Some("no"));
    assert!(stream.text().starts_with("data: {\"kind\":\"snapshot\""));
}

#[tokio::test]
async fn guest_invites_verify_in_constant_time_and_redeem_once() {
    let server = start().await;
    let long_tag = format!("share-one.{}", invite_tag("share-one", 32));
    let long = redeem(&server, &long_tag, "Ada").await;
    assert_eq!(long.status, 403, "a full 32-byte tag was accepted");
    assert_eq!(long.json()["reason"], "invalid");
    let other = redeem(
        &server,
        &format!("share-two.{}", invite_tag("share-one", 16)),
        "Ada",
    )
    .await;
    assert_eq!(other.json()["reason"], "invalid");
    for name in [
        "Ada\u{2028}Eve",
        "Ada\u{202E}Eve",
        "Ada\u{2066}",
        "   ",
        &"a".repeat(41),
    ] {
        let bad = redeem(&server, &guest_credential(), name).await;
        assert_eq!(bad.status, 400, "{name:?} accepted");
        assert_eq!(bad.json()["reason"], "invalid");
        assert!(bad.no_store());
    }
    let cookie = guest_cookie(&server).await;
    let again = redeem(&server, &guest_credential(), "Eve").await;
    assert_eq!(again.status, 409);
    assert_eq!(again.json()["reason"], "used");
    let guest_name: String = rusqlite::Connection::open(&server.db_path)
        .expect("db")
        .query_row(
            "SELECT json_extract(payload_json,'$.guestShare.guestName') FROM orchestration_v2_projection_threads WHERE thread_id='thread-guest'",
            [],
            |row| row.get(0),
        )
        .expect("name");
    assert_eq!(guest_name, "Ada", "the name was not trimmed");
    // Every Cookie header counts.
    let session = http(
        server.addr,
        "GET",
        "/api/guest/session?share=share-one",
        b"",
        &[("Cookie", "other=1"), ("Cookie", &cookie)],
    )
    .await;
    assert_eq!(session.status, 204);
    // Expiring or archiving the share ends the session at once.
    let conn = rusqlite::Connection::open(&server.db_path).expect("db");
    conn.execute(
        "UPDATE orchestration_v2_projection_threads SET payload_json=json_set(payload_json,'$.guestShare.expiresAt','2000-01-01T00:00:00.000Z') WHERE thread_id='thread-guest'",
        [],
    )
    .expect("expire");
    let expired = guest_get(&server, &cookie, "/api/guest/session?share=share-one").await;
    assert_eq!(expired.status, 403);
    assert_eq!(expired.json()["reason"], "inactive");
    conn.execute(
        "UPDATE orchestration_v2_projection_threads SET payload_json=json_set(payload_json,'$.guestShare.expiresAt',?1,'$.archivedAt',?2) WHERE thread_id='thread-guest'",
        [FUTURE, AT],
    )
    .expect("archive");
    let archived = guest_get(&server, &cookie, "/api/guest/session?share=share-one").await;
    assert_eq!(archived.json()["reason"], "inactive");
}

#[tokio::test]
async fn guest_sharing_beta_off_refuses_every_guest() {
    let server = start_with(false).await;
    let redeemed = redeem(&server, &guest_credential(), "Ada").await;
    assert_eq!(redeemed.status, 403);
    assert_eq!(redeemed.json()["reason"], "inactive");
}

#[tokio::test]
async fn guest_key_is_created_private_and_reused() {
    let server = start().await;
    let path = t3_server::auth::secrets_dir(&server.state_dir).join("guest-share-signing-key.bin");
    std::fs::remove_file(&path).expect("remove seeded key");
    let forged = redeem(&server, &guest_credential(), "Ada").await;
    assert_eq!(
        forged.json()["reason"],
        "invalid",
        "the old key still verified"
    );
    let created = std::fs::read(&path).expect("key created");
    assert_eq!(created.len(), 32);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "key mode {mode:o}");
        let dir = std::fs::metadata(path.parent().expect("dir"))
            .expect("dir meta")
            .permissions()
            .mode();
        assert_eq!(dir & 0o777, 0o700, "secrets dir mode {dir:o}");
    }
    let _ = redeem(&server, &guest_credential(), "Ada").await;
    assert_eq!(
        std::fs::read(&path).expect("key"),
        created,
        "the key was replaced"
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn guest_reads_strip_diffs_and_serve_only_shared_files() {
    let server = start().await;
    let cookie = guest_cookie(&server).await;
    let cursor = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(br#"{"v":1,"seq":0,"st":"thread-guest","si":"item-shared","p":0}"#);
    let history = guest_get(
        &server,
        &cookie,
        &format!("/api/guest/history?share=share-one&cursor={cursor}"),
    )
    .await;
    assert_eq!(history.status, 200);
    assert!(history.no_store());
    let item = guest_get(
        &server,
        &cookie,
        "/api/guest/item?share=share-one&item=item-diff",
    )
    .await;
    assert_eq!(item.status, 200);
    assert_eq!(item.json()["item"]["path"], "src/a.rs");
    let stream = guest_get(&server, &cookie, "/api/guest/stream?share=share-one").await;
    assert_eq!(stream.status, 200);
    for (route, response) in [("history", &history), ("item", &item), ("stream", &stream)] {
        let text = response.text();
        assert!(
            !text.contains("SECRET-") && !text.contains("diffStr"),
            "{route} leaked file text"
        );
    }
    let frames: Vec<Value> = stream
        .text()
        .split("\n\n")
        .filter_map(|frame| frame.strip_prefix("data: "))
        .map(|data| serde_json::from_str(data).expect("frame"))
        .collect();
    assert_eq!(frames[0]["type"], "view");
    assert_eq!(frames[0]["view"]["guestName"], "Ada");
    assert_eq!(frames[0]["view"]["shareId"], "share-one");
    assert_eq!(frames[1]["type"], "thread");
    assert_eq!(frames[1]["item"]["kind"], "snapshot");
    let missing = guest_get(
        &server,
        &cookie,
        "/api/guest/item?share=share-one&item=nope",
    )
    .await;
    assert_eq!(missing.status, 403);

    let attachment = |id: &str| format!("/api/guest/attachment?share=share-one&id={id}");
    let shared = guest_get(&server, &cookie, &attachment(ATTACHMENT_SHARED)).await;
    assert_eq!(shared.status, 200);
    assert_eq!(shared.header("content-type"), Some("image/png"));
    assert_eq!(shared.header("x-content-type-options"), Some("nosniff"));
    assert!(shared.no_store());
    for (id, why) in [
        (ATTACHMENT_DISMISSED, "a dismissed message's file"),
        (ATTACHMENT_UNLISTED, "a file whose id only appears in text"),
        ("thread-guest", "a substring of an attachment id"),
        ("..%2fsecrets%2fguest-share-signing-key", "a traversal"),
    ] {
        let refused = guest_get(&server, &cookie, &attachment(id)).await;
        assert_eq!(refused.status, 403, "{why} was served");
    }
    let empty = guest_get(&server, &cookie, &attachment("")).await;
    assert_eq!(empty.status, 400);

    let media = |path: &str| format!("/api/guest/media?share=share-one&path={}", encode(path));
    let real = shots(&server.state_dir).join("real.png");
    let real_image = guest_get(&server, &cookie, &media(&real.display().to_string())).await;
    assert_eq!(real_image.status, 200, "{}", real_image.text());
    assert_eq!(real_image.header("content-type"), Some("image/png"));
    assert_eq!(real_image.body, PNG);
    let shot = |name: &str| shots(&server.state_dir).join(name).display().to_string();
    for (path, why) in [
        ("/etc/passwd".to_owned(), "a host file shown as an image"),
        (shot("fake.png"), "text named .png"),
        (shot("link.png"), "a symlink to /etc/passwd"),
        (shot("user.png"), "an image only a user message shows"),
        (
            server
                .state_dir
                .join("attachments")
                .join(format!("{ATTACHMENT_SHARED}.png"))
                .display()
                .to_string(),
            "an image no reply shows",
        ),
    ] {
        let refused = guest_get(&server, &cookie, &media(&path)).await;
        assert_eq!(refused.status, 403, "{why} was served");
        assert!(!refused.text().contains("root:"), "{why} leaked bytes");
    }

    let render = guest_get(
        &server,
        &cookie,
        "/api/guest/render?share=share-one&item=item-render",
    )
    .await;
    assert_eq!(render.status, 200, "{}", render.text());
    assert_eq!(
        render.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert!(
        render
            .header("content-security-policy")
            .is_some_and(|csp| csp.starts_with("sandbox"))
    );
    assert!(render.no_store());
    assert_eq!(render.text(), "<h1>chart</h1>");
    let no_item = guest_get(&server, &cookie, "/api/guest/render?share=share-one").await;
    assert_eq!(no_item.status, 400);
    for item in ["item-command", "item-tool", "item-shared"] {
        let refused = guest_get(
            &server,
            &cookie,
            &format!("/api/guest/render?share=share-one&item={item}"),
        )
        .await;
        assert_eq!(refused.status, 403, "{item} rendered");
    }
    let output = guest_get(
        &server,
        &cookie,
        "/api/guest/command-output?share=share-one&item=item-command",
    )
    .await;
    assert_eq!(output.status, 200);
    assert!(output.no_store());
    assert_eq!(output.header("content-type"), Some("text/event-stream"));
    assert!(output.text().contains("\"running\":false"));
    let no_output_item = guest_get(
        &server,
        &cookie,
        "/api/guest/command-output?share=share-one",
    )
    .await;
    assert_eq!(no_output_item.status, 400);
    let not_command = guest_get(
        &server,
        &cookie,
        "/api/guest/command-output?share=share-one&item=item-shared",
    )
    .await;
    assert_eq!(not_command.status, 403);
    let anonymous = http(
        server.addr,
        "GET",
        "/api/guest/render?share=share-one&item=item-render",
        b"",
        &[],
    )
    .await;
    assert_eq!(anonymous.status, 403);
}

type FormPart<'a> = (&'a str, Option<(&'a str, &'a str)>, &'a [u8]);

fn multipart(parts: &[FormPart<'_>]) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    for (name, file, data) in parts {
        body.extend_from_slice(b"--XyZ\r\n");
        match file {
            Some((file_name, content_type)) => body.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\nContent-Type: {content_type}\r\n\r\n").as_bytes(),
            ),
            None => body.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
            ),
        }
        body.extend_from_slice(data);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--XyZ--\r\n");
    ("multipart/form-data; boundary=XyZ".to_owned(), body)
}

async fn post_message(server: &Server, cookie: &str, content_type: &str, body: &[u8]) -> Http {
    http(
        server.addr,
        "POST",
        "/api/guest/messages?share=share-one",
        body,
        &[("Content-Type", content_type), ("Cookie", cookie)],
    )
    .await
}

fn message_json(share: &str, text: &str) -> Vec<u8> {
    json!({"shareId":share,"text":text})
        .to_string()
        .into_bytes()
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn guest_messages_take_json_or_multipart_with_ts_reasons() {
    let server = start().await;
    let cookie = guest_cookie(&server).await;
    let reason = |response: &Http| (response.status, response.json()["reason"].clone());
    let json_type = "application/json";
    let long = post_message(
        &server,
        &cookie,
        json_type,
        &message_json("share-one", &"a".repeat(4_001)),
    )
    .await;
    assert_eq!(reason(&long), (400, json!("invalid")));
    let mismatched = post_message(
        &server,
        &cookie,
        json_type,
        &message_json("share-two", "hi"),
    )
    .await;
    assert_eq!(reason(&mismatched), (400, json!("invalid")));
    let empty = post_message(
        &server,
        &cookie,
        json_type,
        &message_json("share-one", "   "),
    )
    .await;
    assert_eq!(reason(&empty), (400, json!("empty")));
    let png = PNG.to_vec();
    let (content_type, five) = multipart(&[
        ("shareId", None, b"share-one"),
        ("file", Some(("1.png", "image/png")), &png),
        ("file", Some(("2.png", "image/png")), &png),
        ("file", Some(("3.png", "image/png")), &png),
        ("file", Some(("4.png", "image/png")), &png),
        ("file", Some(("5.png", "image/png")), &png),
    ]);
    let too_many = post_message(&server, &cookie, &content_type, &five).await;
    assert_eq!(reason(&too_many), (400, json!("too_many_files")));
    let (content_type, renamed) = multipart(&[
        ("shareId", None, b"share-one"),
        (
            "file",
            Some(("page.png", "image/png")),
            b"<html>not an image</html>",
        ),
    ]);
    let unsupported = post_message(&server, &cookie, &content_type, &renamed).await;
    assert_eq!(reason(&unsupported), (400, json!("unsupported_file")));
    let (content_type, good) = multipart(&[
        ("shareId", None, b"share-one"),
        ("text", None, b"line one\r\nline two"),
        ("file", Some(("shot.png", "image/png")), &png),
        ("file", Some(("notes.txt", "text/plain")), b"notes"),
    ]);
    let sent = post_message(&server, &cookie, &content_type, &good).await;
    assert_eq!(sent.status, 204, "{}", sent.text());
    assert!(sent.no_store());
    let payload: String = rusqlite::Connection::open(&server.db_path)
        .expect("db")
        .query_row(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id='thread-guest'",
            [],
            |row| row.get(0),
        )
        .expect("payload");
    let payload: Value = serde_json::from_str(&payload).expect("json");
    let message = payload["guestShare"]["messages"]
        .as_array()
        .expect("messages")
        .last()
        .cloned()
        .expect("message");
    assert_eq!(message["text"], "line one\nline two");
    assert_eq!(message["status"], "pending");
    let attachments = message["attachments"].as_array().expect("attachments");
    assert_eq!(attachments.len(), 2);
    let stored = attachments[0]["id"].as_str().expect("id");
    assert!(stored.starts_with("thread-guest-"));
    let fetched = guest_get(
        &server,
        &cookie,
        &format!("/api/guest/attachment?share=share-one&id={stored}"),
    )
    .await;
    assert_eq!(
        fetched.body, PNG,
        "the guest's own image did not round-trip"
    );
    let notes_id = attachments[1]["id"].as_str().expect("id");
    let notes = guest_get(
        &server,
        &cookie,
        &format!("/api/guest/attachment?share=share-one&id={notes_id}"),
    )
    .await;
    assert_eq!(
        notes.header("content-type"),
        Some("application/octet-stream")
    );
    assert!(
        notes
            .header("content-disposition")
            .is_some_and(|value| value.starts_with("attachment;"))
    );
    for text in ["two", "three"] {
        let ok = post_message(
            &server,
            &cookie,
            json_type,
            &message_json("share-one", text),
        )
        .await;
        assert_eq!(ok.status, 204);
    }
    let busy = post_message(
        &server,
        &cookie,
        json_type,
        &message_json("share-one", "four"),
    )
    .await;
    assert_eq!(reason(&busy), (409, json!("busy")));
}

async fn post_auth(server: &Server, path: &str, bearer: &str, body: &Value) -> Http {
    let auth = format!("Bearer {bearer}");
    http(
        server.addr,
        "POST",
        path,
        body.to_string().as_bytes(),
        &[
            ("Content-Type", "application/json"),
            ("Authorization", auth.as_str()),
        ],
    )
    .await
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn connect_device_routes_need_access_write_and_follow_the_ts_schema() {
    let server = start().await;
    let conn = rusqlite::Connection::open(&server.db_path).expect("db");
    conn.execute(
        "INSERT INTO auth_pairing_links (id,credential,method,scopes,subject,label,created_at,expires_at,proof_key_thumbprint,requires_connect_approval,requested_client_json) VALUES ('link-wait','cred-wait','one-time-token','[]','t3-connect','T3 Connect',?1,?2,'pk-1',1,'{\"label\":\"Phone\"}')",
        [AT, FUTURE],
    )
    .expect("waiting link");
    conn.execute(
        "INSERT INTO auth_pairing_links (id,credential,method,scopes,subject,label,created_at,expires_at,proof_key_thumbprint,requires_connect_approval) VALUES ('link-plain','cred-plain','one-time-token','[]','t3-connect','T3 Connect',?1,?2,'pk-2',0)",
        [AT, FUTURE],
    )
    .expect("plain link");
    conn.execute(
        "INSERT INTO auth_sessions (session_id,subject,scopes,method,issued_at,expires_at,proof_key_thumbprint) VALUES ('dpop-session','t3-connect','[]','dpop-access-token',?1,?2,'pk-1')",
        [AT, FUTURE],
    )
    .expect("device session");
    let approve = "/api/auth/connect-devices/approve";
    let revoke = "/api/auth/connect-devices/revoke";
    for bearer in [&server.read_bearer, &server.maintain_bearer] {
        for (path, body) in [
            (approve, json!({"pairingLinkId":"link-wait"})),
            (revoke, json!({"proofKeyThumbprint":"pk-1"})),
        ] {
            let refused = post_auth(&server, path, bearer, &body).await;
            assert_eq!(
                refused.status,
                403,
                "{path} without access:write: {}",
                refused.text()
            );
        }
    }
    let devices = |conn: &rusqlite::Connection| -> i64 {
        conn.query_row("SELECT COUNT(*) FROM auth_connect_devices", [], |row| {
            row.get(0)
        })
        .expect("count")
    };
    assert_eq!(devices(&conn), 0, "a refused caller trusted a device");
    let old_schema = post_auth(
        &server,
        approve,
        &server.full_bearer,
        &json!({"proofKeyThumbprint":"pk-1"}),
    )
    .await;
    assert_eq!(old_schema.status, 400);
    for (id, approved) in [
        ("link-plain", false),
        ("link-missing", false),
        ("link-wait", true),
    ] {
        let answer = post_auth(
            &server,
            approve,
            &server.full_bearer,
            &json!({"pairingLinkId":id}),
        )
        .await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.json(), json!({"approved":approved}), "{id}");
    }
    let client: String = conn
        .query_row(
            "SELECT client_json FROM auth_connect_devices WHERE proof_key_thumbprint='pk-1'",
            [],
            |row| row.get(0),
        )
        .expect("trusted");
    assert!(client.contains("Phone"));
    let blank = post_auth(
        &server,
        revoke,
        &server.full_bearer,
        &json!({"proofKeyThumbprint":"  "}),
    )
    .await;
    assert_eq!(blank.status, 400);
    let revoked = post_auth(
        &server,
        revoke,
        &server.full_bearer,
        &json!({"proofKeyThumbprint":"pk-1"}),
    )
    .await;
    assert_eq!(revoked.json(), json!({"revoked":true}));
    assert_eq!(devices(&conn), 0);
    let (session_revoked, link_revoked): (Option<String>, Option<String>) = conn
        .query_row(
            "SELECT (SELECT revoked_at FROM auth_sessions WHERE session_id='dpop-session'), (SELECT revoked_at FROM auth_pairing_links WHERE id='link-wait')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("revocations");
    assert!(session_revoked.is_some(), "the device's session survived");
    assert!(link_revoked.is_some(), "the device's unspent link survived");
    let again = post_auth(
        &server,
        revoke,
        &server.full_bearer,
        &json!({"proofKeyThumbprint":"pk-1"}),
    )
    .await;
    assert_eq!(again.json(), json!({"revoked":false}));
}
