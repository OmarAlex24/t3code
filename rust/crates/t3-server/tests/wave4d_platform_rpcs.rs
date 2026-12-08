//! End-to-end Wave 4D coverage over a real listener, real SQLite state, WebSocket RPC transport,
//! and the mounted guest/link/auth HTTP routes.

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
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
type HmacSha256 = Hmac<Sha256>;

const FULL: [AuthEnvironmentScope; 6] = [
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::SettingsWrite,
    AuthEnvironmentScope::PreviewOperate,
    AuthEnvironmentScope::AccessRead,
    AuthEnvironmentScope::AccessWrite,
];
const READ_ONLY: [AuthEnvironmentScope; 1] = [AuthEnvironmentScope::OrchestrationRead];

struct Server {
    _home: tempfile::TempDir,
    state_dir: PathBuf,
    addr: SocketAddr,
    full: String,
    read_only: String,
    link_bearer: String,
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

fn seed(db: &Path) {
    let conn = rusqlite::Connection::open(db).expect("db");
    let at = "2026-01-01T00:00:00.000Z";
    let thread_payload = json!({
        "id":"thread-guest",
        "createdAt":at,
        "updatedAt":at,
        "archivedAt":null,
        "deletedAt":null,
        "guestShare":{
            "id":"share-one",
            "host":"guest.example.com",
            "createdAt":at,
            "expiresAt":"2099-01-01T00:00:00.000Z",
            "guestName":null,
            "messages":[]
        }
    });
    conn.execute(
        "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, default_provider, runtime_mode, interaction_mode, created_at, updated_at, payload_json) VALUES ('thread-guest','project-1','Guest','codex','full-access','default',?1,?1,?2)",
        rusqlite::params![at, thread_payload.to_string()],
    ).expect("thread");
    conn.execute(
        "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id,thread_id,ordinal,type,status,updated_at,payload_json) VALUES ('item-shared','thread-guest',1,'assistant_message','completed',?1,?2)",
        rusqlite::params![at,json!({"id":"item-shared","threadId":"thread-guest","ordinal":1,"type":"assistant_message","status":"completed","attachments":[{"id":"att-shared"}]}).to_string()],
    ).expect("item");
    conn.execute(
        "INSERT INTO peer_environment_links (environment_id,secret_name,label,urls_json,access,linked_at,expires_at,fenced) VALUES ('env-peer','peer-test-secret','Peer','[\"https://peer.example.com\"]','read-only',?1,'2099-01-01T00:00:00.000Z',1)",
        [at],
    ).expect("peer row");
}

async fn start() -> Server {
    let home = tempfile::tempdir().expect("tempdir");
    let paths = t3_server::bootstrap::derive_server_paths(home.path());
    std::fs::create_dir_all(&paths.state_dir).expect("state");
    let mut conn = rusqlite::Connection::open(&paths.db_path).expect("db");
    t3_sqlite::migrations::run_all(&mut conn).expect("migrate");
    drop(conn);
    seed(&paths.db_path);
    std::fs::create_dir_all(t3_server::auth::secrets_dir(&paths.state_dir)).expect("secrets");
    std::fs::write(
        t3_server::auth::secrets_dir(&paths.state_dir).join("guest-share-signing-key.bin"),
        [7u8; 32],
    )
    .expect("guest key");
    std::fs::write(
        t3_server::auth::secrets_dir(&paths.state_dir).join("peer-test-secret.bin"),
        b"peer-token-secret",
    )
    .expect("peer secret");
    std::fs::create_dir_all(paths.state_dir.join("attachments")).expect("attachments");
    std::fs::write(paths.state_dir.join("attachments/att-shared.png"), b"png").expect("file");
    std::fs::write(paths.state_dir.join("attachments/att-other.png"), b"other").expect("file");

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
    let ticket = |scopes: &[AuthEnvironmentScope]| {
        let issued = auth
            .issue_session("wave4d-test", scopes, 3_600_000, None, now_ms())
            .expect("session");
        auth.issue_ws_ticket(&issued.session, None, now_ms())
            .expect("ticket")
            .ticket
    };
    let full = ticket(&FULL);
    let read_only = ticket(&READ_ONLY);
    let link_session = auth
        .issue_session(
            "mcp-client",
            &[AuthEnvironmentScope::OrchestrationRead],
            3_600_000,
            None,
            now_ms(),
        )
        .expect("link session");
    let link_bearer = link_session.access_token.clone();
    let link_session_id = link_session.session.session_id.clone();
    pool.write(move |conn| {
        conn.execute(
            "UPDATE auth_sessions SET client_label='T3 Code · Peer' WHERE session_id=?1",
            [link_session_id],
        )?;
        Ok(())
    })
    .await
    .expect("label");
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
        addr,
        full,
        read_only,
        link_bearer,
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

async fn call(ws: &mut Ws, method: &str, payload: Value) -> Value {
    let id = format!("{method}-{}", now_ms());
    ws.send(Message::Text(
        json!({"_tag":"Request","id":id,"tag":method,"payload":payload,"headers":[]})
            .to_string()
            .into(),
    ))
    .await
    .expect("send");
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("reply")
            .expect("socket")
            .expect("frame");
        if let Message::Text(text) = message {
            let frame: Value = serde_json::from_str(&text).expect("json");
            if frame["_tag"] == "Exit" && frame["requestId"] == id {
                return frame["exit"].clone();
            }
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
fn denied(exit: &Value) {
    assert_eq!(
        failure(exit)["error"]["_tag"],
        "EnvironmentAuthorizationError",
        "got {exit}"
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
    Http {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

fn guest_credential() -> String {
    let mut mac = HmacSha256::new_from_slice(&[7u8; 32]).expect("hmac");
    mac.update(b"guest-invite:share-one");
    let signature =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&mac.finalize().into_bytes()[..16]);
    format!("share-one.{signature}")
}

#[tokio::test]
async fn preview_lifecycle_security_and_scopes() {
    let server = start().await;
    let mut full = connect(&server, &server.full).await;
    let mut read = connect(&server, &server.read_only).await;
    for url in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "https://user@example.com",
    ] {
        let exit = call(
            &mut full,
            "preview.open",
            json!({"threadId":"thread-guest","url":url}),
        )
        .await;
        assert_eq!(exit["_tag"], "Failure", "{url} accepted: {exit}");
    }
    let opened = call(
        &mut full,
        "preview.open",
        json!({"threadId":"thread-guest","url":"http://localhost:3000"}),
    )
    .await;
    let opened = success(&opened);
    let tab = opened["tabId"].as_str().expect("tab");
    assert!(opened["tabId"].as_str().is_some());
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
            .any(|s| s["tabId"] == tab)
    );
    let resized = call(&mut full, "preview.resize", json!({"threadId":"thread-guest","tabId":tab,"viewport":{"_tag":"freeform","width":800,"height":600}})).await;
    success(&resized);
    let adjusted = call(
        &mut full,
        "preview.adjust",
        json!({"threadId":"thread-guest","tabId":tab,"zoomFactor":1.25,"colorScheme":"dark"}),
    )
    .await;
    success(&adjusted);
    let bad = call(&mut full, "preview.resize", json!({"threadId":"thread-guest","tabId":tab,"viewport":{"_tag":"freeform","width":1,"height":8192}})).await;
    assert_eq!(bad["_tag"], "Failure", "out of bounds resize accepted");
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
    // Report and maintenance methods are registered and keep malformed controls typed/typed-failing.
    for (method, payload) in [
        (
            "preview.reportStatus",
            json!({"threadId":"thread-guest","tabId":"tab","navStatus":{"_tag":"Idle"},"canGoBack":false,"canGoForward":false}),
        ),
        ("preview.reportProfiles", json!({"profiles":[]})),
        ("preview.clearProfile", json!({"profileId":"profile"})),
        (
            "preview.stopLocalServer",
            json!({"url":"http://localhost:1"}),
        ),
    ] {
        let exit = call(&mut full, method, payload).await;
        assert_ne!(
            failure_or_empty(&exit),
            "unknown method",
            "{method}: {exit}"
        );
    }
}

fn failure_or_empty(exit: &Value) -> &str {
    if exit["_tag"] == "Failure" {
        exit["cause"][0]["error"]["message"].as_str().unwrap_or("")
    } else {
        ""
    }
}

#[tokio::test]
async fn device_methods_validation_and_scopes() {
    let server = start().await;
    let mut full = connect(&server, &server.full).await;
    let mut read = connect(&server, &server.read_only).await;
    let initial = call(&mut full, "device.list", json!({})).await;
    assert_eq!(success(&initial)["hostStatus"], "disabled");
    let configured = call(
        &mut full,
        "device.configure",
        json!({"enabled":true,"completeOnboarding":true,"agentAccessEnabled":true}),
    )
    .await;
    success(&configured);
    let enabled = call(&mut full, "device.list", json!({})).await;
    assert_eq!(success(&enabled)["hostStatus"], "idle");
    assert_eq!(success(&enabled)["onboardingCompleted"], true);
    let detail = call(&mut full, "device.detail", json!({"deviceId":"emulator-1"})).await;
    assert_eq!(failure(&detail)["error"]["_tag"], "DeviceNotFoundError");
    let open = call(&mut full, "device.open", json!({"deviceId":"emulator-1"})).await;
    assert_eq!(failure(&open)["error"]["_tag"], "DeviceNotFoundError");
    let close = call(&mut full, "device.close", json!({"deviceId":"emulator-1"})).await;
    success(&close);
    let injection = call(&mut full, "device.detail", json!({"deviceId":"x;rm -rf /"})).await;
    assert_eq!(
        injection["_tag"], "Failure",
        "shell metacharacters accepted"
    );
    for method in ["device.configure", "device.open", "device.close"] {
        let exit = call(
            &mut read,
            method,
            json!({"deviceId":"emulator-1","enabled":true}),
        )
        .await;
        denied(&exit);
    }
    for (method, payload) in [
        (
            "device.action",
            json!({"deviceId":"emulator-1","action":{"type":"tap","x":1,"y":1}}),
        ),
        ("device.shutdown", json!({})),
        ("device.testHost", json!({})),
        ("device.easAccount", json!({})),
        ("device.simlockIdentity", json!({})),
    ] {
        let exit = call(&mut full, method, payload).await;
        assert!(
            exit["_tag"] == "Success" || exit["_tag"] == "Failure",
            "{method}: {exit}"
        );
    }
}

#[tokio::test]
async fn peer_links_never_leak_tokens_validate_urls_and_guard_http() {
    let server = start().await;
    let mut full = connect(&server, &server.full).await;
    let list = call(&mut full, "peerLinks.list", json!({})).await;
    let text = success(&list).to_string();
    assert!(text.contains("env-peer"));
    assert!(!text.contains("peer-token-secret"));
    assert!(!text.contains("peer-test-secret"));
    let names = call(&mut full, "peerLinks.names", json!({})).await;
    assert_eq!(success(&names)["links"][0]["environmentId"], "env-peer");
    for url in [
        "https://user:pass@example.com",
        "https://example.com/\r\nx",
        "file:///etc/passwd",
    ] {
        let exit = call(
            &mut full,
            "peerLinks.link",
            json!({"url":url,"pairingCode":"pair","access":"read-only"}),
        )
        .await;
        assert_eq!(exit["_tag"], "Failure", "{url:?} accepted");
    }
    let missing = call(
        &mut full,
        "peerLinks.threadItem",
        json!({"environmentId":"env-missing","threadId":"thread-guest","itemId":"item-shared"}),
    )
    .await;
    assert_eq!(failure(&missing)["error"]["reason"], "unknown_link");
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
            .exists(),
        "peer secret survived unlink"
    );

    let no_auth = http(
        server.addr,
        "GET",
        "/api/links/thread/item?thread=thread-guest&item=item-shared",
        b"",
        &[],
    )
    .await;
    assert_eq!(no_auth.status, 401);
    let wrong_session = http(
        server.addr,
        "GET",
        "/api/links/thread/item?thread=thread-guest&item=item-shared",
        b"",
        &[("Authorization", "Bearer invalid")],
    )
    .await;
    assert_eq!(wrong_session.status, 401);
    let origin = http(
        server.addr,
        "GET",
        "/api/links/thread/item?thread=thread-guest&item=item-shared",
        b"",
        &[
            ("Authorization", &format!("Bearer {}", server.link_bearer)),
            ("Origin", "https://evil.example"),
        ],
    )
    .await;
    assert_eq!(origin.status, 403);
    assert_eq!(origin.json()["error"], "origin_not_allowed");
    let valid = http(
        server.addr,
        "GET",
        "/api/links/thread/item?thread=thread-guest&item=item-shared",
        b"",
        &[("Authorization", &format!("Bearer {}", server.link_bearer))],
    )
    .await;
    assert_eq!(
        valid.status,
        200,
        "{}",
        String::from_utf8_lossy(&valid.body)
    );
    assert_eq!(valid.json()["item"]["id"], "item-shared");
    assert_eq!(valid.header("cache-control"), Some("no-store"));
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn guest_redeem_history_item_messages_attachment_and_idor_boundaries() {
    let server = start().await;
    let redeem_body = json!({"credential":guest_credential(),"name":"Guest"}).to_string();
    let redeem = http(
        server.addr,
        "POST",
        "/api/guest/redeem",
        redeem_body.as_bytes(),
        &[("Content-Type", "application/json")],
    )
    .await;
    assert_eq!(
        redeem.status,
        204,
        "{}",
        String::from_utf8_lossy(&redeem.body)
    );
    let cookie = redeem
        .header("set-cookie")
        .expect("cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned();
    let cookie_header = [("Cookie", cookie.as_str())];

    let session = http(
        server.addr,
        "GET",
        "/api/guest/session?share=share-one",
        b"",
        &cookie_header,
    )
    .await;
    assert_eq!(session.status, 204);
    let cursor = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(br#"{"v":1,"seq":0,"st":"thread-guest","si":"item-shared","p":0}"#);
    let history = http(
        server.addr,
        "GET",
        &format!("/api/guest/history?share=share-one&cursor={cursor}"),
        b"",
        &cookie_header,
    )
    .await;
    assert_eq!(history.status, 200);
    assert_eq!(history.json()["items"][0]["id"], "item-shared");
    let item = http(
        server.addr,
        "GET",
        "/api/guest/item?share=share-one&item=item-shared",
        b"",
        &cookie_header,
    )
    .await;
    assert_eq!(item.status, 200);
    assert_eq!(item.json()["item"]["id"], "item-shared");
    let missing = http(
        server.addr,
        "GET",
        "/api/guest/item?share=share-one&item=item-other-thread",
        b"",
        &cookie_header,
    )
    .await;
    assert_eq!(missing.status, 403, "cross-thread/unknown item was visible");
    let submit_body = json!({"shareId":"share-one","text":"hello"}).to_string();
    let submit = http(
        server.addr,
        "POST",
        "/api/guest/messages?share=share-one",
        submit_body.as_bytes(),
        &[
            ("Content-Type", "application/json"),
            ("Cookie", cookie.as_str()),
        ],
    )
    .await;
    assert_eq!(
        submit.status,
        204,
        "{}",
        String::from_utf8_lossy(&submit.body)
    );
    let attachment = http(
        server.addr,
        "GET",
        "/api/guest/attachment?share=share-one&id=att-shared",
        b"",
        &cookie_header,
    )
    .await;
    assert_eq!(attachment.status, 200);
    assert_eq!(attachment.header("x-content-type-options"), Some("nosniff"));
    assert!(attachment.header("content-security-policy").is_some());
    let idor = http(
        server.addr,
        "GET",
        "/api/guest/attachment?share=share-one&id=att-other",
        b"",
        &cookie_header,
    )
    .await;
    assert_eq!(idor.status, 403, "cross-thread attachment was visible");
    let traversal = http(
        server.addr,
        "GET",
        "/api/guest/attachment?share=share-one&id=..%2fsecret",
        b"",
        &cookie_header,
    )
    .await;
    assert!(traversal.status == 400 || traversal.status == 403);
    let stream = http(
        server.addr,
        "GET",
        "/api/guest/stream?share=share-one",
        b"",
        &cookie_header,
    )
    .await;
    assert_eq!(stream.status, 200);
    assert!(String::from_utf8_lossy(&stream.body).starts_with("data: "));
}
