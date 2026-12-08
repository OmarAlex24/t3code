//! Wave 4B end-to-end coverage: scheduled tasks, webhook ingress, workflow storage, and MCP tools.

// reason: one end-to-end scenario keeps the server lifecycle and its wire assertions together.
#![allow(clippy::too_many_lines)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use hmac::{Hmac, Mac as _};
use serde_json::{Value, json};
use sha2::Sha256;
use t3_contracts::EnvironmentId;
use t3_contracts::auth::AuthEnvironmentScope;
use t3_contracts::base::WireString as _;
use t3_rpc::auth::{AuthConfig, MCP_CLIENT_SUBJECT};
use t3_rpc::ws::RpcState;
use t3_server::handlers::{ConfigInputs, ServerContext, build_server_config, rpc_router};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
type HmacSha256 = Hmac<Sha256>;

const FULL: [AuthEnvironmentScope; 4] = [
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::FilesystemRead,
    AuthEnvironmentScope::TerminalOperate,
];
const READ_ONLY: [AuthEnvironmentScope; 1] = [AuthEnvironmentScope::OrchestrationRead];

impl Server {
    fn home_path(&self) -> &std::path::Path {
        self.home.path()
    }
}

struct Server {
    home: tempfile::TempDir,
    db_path: PathBuf,
    addr: SocketAddr,
    full_ticket: String,
    read_only_ticket: String,
    mcp_token: String,
    full_token: String,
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

fn seed_projections(db: &PathBuf) {
    let conn = rusqlite::Connection::open(db).expect("open db");
    let at = "2026-01-01T00:00:00.000Z";
    conn.execute(
        "INSERT INTO projection_projects (project_id,title,workspace_root,scripts_json,created_at,updated_at,tracked_folders_json)
         VALUES ('project-1','Project','/tmp/project','[]',?1,?1,'[]')",
        [at],
    )
    .expect("project");
    let thread_payload = json!({
        "id":"thread-1","projectId":"project-1","title":"Thread","createdAt":at,"updatedAt":at,
        "runtimeMode":"full-access","interactionMode":"default","status":"idle"
    });
    conn.execute(
        "INSERT INTO orchestration_v2_projection_threads (thread_id,project_id,title,default_provider,runtime_mode,interaction_mode,created_at,updated_at,payload_json)
         VALUES ('thread-1','project-1','Thread','devReplay','full-access','default',?1,?1,?2)",
        rusqlite::params![at, thread_payload.to_string()],
    )
    .expect("thread");
    conn.execute(
        "INSERT INTO workflow_runs (run_id,workflow,version,engine_tag,idempotency_key,title,status,pauses,started_at,updated_at)
         VALUES ('run-1','example',1,'example@1','key-1','Example run','running',0,?1,?1)",
        [at],
    )
    .expect("workflow run");
    conn.execute(
        "INSERT INTO workflow_steps (run_id,name,kind,status,attempts,started_at)
         VALUES ('run-1','first','step','running',1,?1)",
        [at],
    )
    .expect("workflow step");
}

async fn start() -> Server {
    let home = tempfile::tempdir().expect("tempdir");
    let paths = t3_server::bootstrap::derive_server_paths(home.path());
    std::fs::create_dir_all(&paths.state_dir).expect("state dir");
    let mut conn = rusqlite::Connection::open(&paths.db_path).expect("open db");
    t3_sqlite::migrations::run_all(&mut conn).expect("migrate");
    drop(conn);
    seed_projections(&paths.db_path);

    let pool = Arc::new(t3_sqlite::pool::SqlitePool::open(&paths.db_path, 2).expect("pool"));
    let config = build_server_config(&ConfigInputs {
        environment_id: EnvironmentId::decode("env-wave4b").expect("environment id"),
        host: "127.0.0.1".to_owned(),
        desktop: false,
        cwd: home.path().display().to_string(),
        keybindings_config_path: paths.keybindings_config_path.clone(),
        logs_dir: paths.logs_dir.clone(),
        database_migration: None,
    })
    .expect("config");
    let auth = t3_server::auth::open_auth_store(&paths, AuthConfig::default()).expect("auth");
    let issue = |subject, scopes: &[AuthEnvironmentScope]| {
        auth.issue_session(subject, scopes, 3_600_000, None, now_ms())
            .expect("session")
    };
    let full_session = issue("wave4b-test", &FULL);
    let read_session = issue("wave4b-test", &READ_ONLY);
    let mcp_session = issue(MCP_CLIENT_SUBJECT, &FULL);
    let full_ticket = auth
        .issue_ws_ticket(&full_session.session, None, now_ms())
        .expect("ticket")
        .ticket;
    let read_only_ticket = auth
        .issue_ws_ticket(&read_session.session, None, now_ms())
        .expect("ticket")
        .ticket;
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
    tokio::spawn(async move {
        axum::serve(listener, t3_server::http::app(ctx, rpc))
            .await
            .expect("serve");
    });
    Server {
        home,
        db_path,
        addr,
        full_ticket,
        read_only_ticket,
        mcp_token: mcp_session.access_token,
        full_token: full_session.access_token,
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
        let frame = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("reply")
            .expect("socket")
            .expect("frame");
        if let Message::Text(text) = frame {
            let frame: Value = serde_json::from_str(&text).expect("json");
            if frame["_tag"] == "Exit" && frame["requestId"] == id {
                return frame["exit"].clone();
            }
        }
    }
}

fn success(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Success", "case success, got {exit}");
    &exit["value"]
}

fn failed(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Failure", "case failure, got {exit}");
    &exit["cause"][0]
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
        serde_json::from_slice(&self.body).expect("json body")
    }
}

async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    body: &[u8],
    headers: &[(&str, &str)],
) -> HttpReply {
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let mut extra = String::new();
    for (key, value) in headers {
        use std::fmt::Write as _;
        write!(extra, "{key}: {value}\r\n").expect("write header");
    }
    stream
        .write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: {}\r\nContent-Type: application/json\r\n{extra}\r\n",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .expect("head");
    stream.write_all(body).await.expect("body");
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw).await;
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("head end");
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
    HttpReply {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

async fn mcp_initialize(server: &Server, token: &str) -> (String, Value) {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}});
    let reply = http(
        server.addr,
        "POST",
        "/mcp",
        body.to_string().as_bytes(),
        &[("authorization", &format!("Bearer {token}"))],
    )
    .await;
    assert_eq!(
        reply.status,
        200,
        "case initialize body {}",
        String::from_utf8_lossy(&reply.body)
    );
    (
        reply
            .header("mcp-session-id")
            .expect("mcp session")
            .to_owned(),
        reply.json(),
    )
}

async fn mcp_call(
    server: &Server,
    session: &str,
    token: &str,
    id: i64,
    method: &str,
    params: Value,
) -> Value {
    let body = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
    let authorization = format!("Bearer {token}");
    let reply = http(
        server.addr,
        "POST",
        "/mcp",
        body.to_string().as_bytes(),
        &[
            ("authorization", &authorization),
            ("mcp-session-id", session),
        ],
    )
    .await;
    assert_eq!(
        reply.status,
        200,
        "case mcp status, body {}",
        String::from_utf8_lossy(&reply.body)
    );
    reply.json()
}

#[allow(clippy::needless_pass_by_value)]
fn scheduled_input(schedule: Value) -> Value {
    json!({
        "title":"Hook","prompt":"Review {{body}}","enabled":true,"projectId":"project-1",
        "schedule":schedule,"workspaceStrategy":{"type":"project"},"modelSelection":{},
        "runtimeMode":"full-access","interactionMode":"default"
    })
}

#[tokio::test]
async fn scheduled_tasks_webhooks_workflows_and_mcp_end_to_end() {
    let server = start().await;
    let mut full = connect(&server, &server.full_ticket).await;
    let mut read_only = connect(&server, &server.read_only_ticket).await;

    let schedule = json!({
        "type":"webhook",
        "signature":{"header":"x-hub-signature-256","encoding":"hex","prefix":"sha256=","secret":"hook-secret"}
    });
    let created = call(
        &mut full,
        "scheduledTasks.upsert",
        scheduled_input(schedule),
    )
    .await;
    let task = success(&created)["task"].clone();
    let task_id = task["id"].as_str().expect("task id").to_owned();
    let path = task["webhook"]["path"]
        .as_str()
        .expect("webhook path")
        .to_owned();
    assert!(
        !task.to_string().contains("hook-secret"),
        "case secret is not echoed"
    );
    assert!(path.starts_with("/api/hooks/"), "case hook path {path}");

    let listed = call(
        &mut full,
        "scheduledTasks.listWebhookDeliveries",
        json!({"id":task_id}),
    )
    .await;
    assert_eq!(
        success(&listed)["deliveries"]
            .as_array()
            .expect("deliveries")
            .len(),
        0
    );

    let denied = call(
        &mut read_only,
        "scheduledTasks.setEnabled",
        json!({"id":task_id,"enabled":false}),
    )
    .await;
    assert_eq!(
        failed(&denied)["error"]["_tag"],
        "EnvironmentAuthorizationError"
    );

    let wrong = http(
        server.addr,
        "POST",
        &format!("{}-wrong", path.trim_end_matches(|ch: char| ch != '/')),
        b"{}",
        &[],
    )
    .await;
    assert_eq!(
        wrong.status, 404,
        "case a wrong token is indistinguishable from an unknown hook"
    );

    let body = br#"{"action":"opened"}"#;
    let mut mac = HmacSha256::new_from_slice(b"hook-secret").expect("hmac");
    mac.update(body);
    let signature = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
    let bad_sig = http(
        server.addr,
        "POST",
        &path,
        body,
        &[("x-hub-signature-256", "sha256=00")],
    )
    .await;
    assert_eq!(bad_sig.status, 401, "case invalid signature");
    assert_eq!(bad_sig.json()["error"], "invalid_signature");
    let accepted = http(
        server.addr,
        "POST",
        &path,
        body,
        &[("x-hub-signature-256", &signature)],
    )
    .await;
    assert_eq!(
        accepted.status,
        202,
        "case accepted, body {}",
        String::from_utf8_lossy(&accepted.body)
    );
    let delivery_id = accepted.json()["deliveryId"]
        .as_str()
        .expect("delivery id")
        .to_owned();

    let deliveries = call(
        &mut full,
        "scheduledTasks.listWebhookDeliveries",
        json!({"id":task_id}),
    )
    .await;
    let rows = success(&deliveries)["deliveries"]
        .as_array()
        .expect("deliveries");
    assert_eq!(
        rows.len(),
        2,
        "case rejected and accepted deliveries persist"
    );
    assert!(
        rows.iter()
            .any(|row| row["outcome"] == "accepted" && row["signatureVerified"] == true)
    );
    assert!(
        rows.iter()
            .any(|row| row["outcome"] == "rejected_signature")
    );
    let detail = call(
        &mut full,
        "scheduledTasks.getWebhookDelivery",
        json!({"id":task_id,"deliveryId":delivery_id}),
    )
    .await;
    assert_eq!(
        success(&detail)["delivery"]["body"],
        String::from_utf8_lossy(body).as_ref()
    );
    assert_eq!(
        success(&detail)["delivery"]["headers"]["x-hub-signature-256"],
        "[redacted]"
    );

    let oversized = vec![b'x'; 1024 * 1024 + 10];
    let too_large = http(
        server.addr,
        "POST",
        &path,
        &oversized,
        &[("x-hub-signature-256", "sha256=00")],
    )
    .await;
    assert!(
        matches!(too_large.status, 400 | 413),
        "case oversized body got {}",
        too_large.status
    );

    let rotated = call(
        &mut full,
        "scheduledTasks.rotateWebhookToken",
        json!({"id":task_id}),
    )
    .await;
    let new_path = success(&rotated)["task"]["webhook"]["path"]
        .as_str()
        .expect("rotated path")
        .to_owned();
    assert_ne!(new_path, path, "case rotation changes the path");
    let old = http(server.addr, "POST", &path, body, &[]).await;
    assert_eq!(old.status, 404, "case the old token dies");
    let delete = call(&mut full, "scheduledTasks.delete", json!({"id":task_id})).await;
    assert_eq!(success(&delete)["id"], task_id);

    // Definitions are confined to the server's workflows folder; traversal never reaches disk.
    let save = call(
        &mut full,
        "workflows.saveDefinition",
        json!({"name":"example.ts","source":"export default {}\n"}),
    )
    .await;
    assert_eq!(success(&save)["changed"], true);
    let traversal = call(
        &mut full,
        "workflows.saveDefinition",
        json!({"name":"../evil.ts","source":"bad"}),
    )
    .await;
    assert_eq!(failed(&traversal)["error"]["_tag"], "WorkflowRequestError");
    let definition = call(&mut full, "workflows.getDefinition", json!({})).await;
    assert_eq!(success(&definition)["files"][0]["name"], "example.ts");
    let counts = call(&mut full, "workflows.get", json!({"runId":"run-1"})).await;
    assert_eq!(success(&counts)["run"]["status"], "running");
    assert_eq!(success(&counts)["steps"][0]["name"], "first");
    let cancel = call(
        &mut full,
        "workflows.cancel",
        json!({"runId":"run-1","reason":"done"}),
    )
    .await;
    assert!(success(&cancel).is_null(), "case cancel succeeds");
    let after = call(&mut full, "workflows.get", json!({"runId":"run-1"})).await;
    assert_eq!(success(&after)["run"]["status"], "cancelled");
    let remove = call(
        &mut full,
        "workflows.deleteDefinition",
        json!({"name":"example.ts"}),
    )
    .await;
    assert_eq!(success(&remove)["changed"], true);

    // Streamable HTTP MCP: only mcp-client bearer sessions enter, and 20+ tools are exposed.
    let rejected = http(
        server.addr,
        "POST",
        "/mcp",
        b"{}",
        &[("authorization", &format!("Bearer {}", server.full_token))],
    )
    .await;
    assert_eq!(rejected.status, 401, "case non-mcp-client token rejected");
    let (session, _) = mcp_initialize(&server, &server.mcp_token).await;
    let tools = mcp_call(
        &server,
        &session,
        &server.mcp_token,
        2,
        "tools/list",
        json!({}),
    )
    .await;
    let names = tools["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect::<Vec<_>>();
    assert!(names.len() >= 20, "case 20+ tools, got {}", names.len());
    for name in [
        "t3_project_list",
        "t3_thread_list",
        "t3_thread_read",
        "t3_thread_launch",
        "t3_thread_send",
        "t3_thread_interrupt",
        "t3_thread_organize",
        "create_threads",
        "orchestrator_capabilities",
        "delegate_task",
        "task_status",
        "task_cancel",
        "list_scheduled_tasks",
        "schedule_task",
        "delete_scheduled_task",
        "link_pull_request",
        "link_pull_requests",
        "list_thread_pull_requests",
        "link_issue",
        "list_thread_issues",
    ] {
        assert!(names.contains(&name), "case {name} registered");
    }

    let projects = mcp_call(
        &server,
        &session,
        &server.mcp_token,
        3,
        "tools/call",
        json!({"name":"t3_project_list","arguments":{}}),
    )
    .await;
    assert_eq!(
        projects["result"]["structuredContent"]["projects"][0]["id"],
        "project-1"
    );
    let threads = mcp_call(
        &server,
        &session,
        &server.mcp_token,
        4,
        "tools/call",
        json!({"name":"t3_thread_list","arguments":{"allProjects":true}}),
    )
    .await;
    assert_eq!(
        threads["result"]["isError"], false,
        "case thread list {threads}"
    );
    let read = mcp_call(
        &server,
        &session,
        &server.mcp_token,
        5,
        "tools/call",
        json!({"name":"t3_thread_read","arguments":{"threadId":"thread-1"}}),
    )
    .await;
    assert_eq!(read["result"]["isError"], false, "case thread read {read}");
    let caps = mcp_call(
        &server,
        &session,
        &server.mcp_token,
        6,
        "tools/call",
        json!({"name":"orchestrator_capabilities","arguments":{}}),
    )
    .await;
    assert_eq!(
        caps["result"]["structuredContent"]["features"]["scheduledTasks"],
        true
    );

    let task_call = mcp_call(&server, &session, &server.mcp_token, 7, "tools/call", json!({
        "name":"schedule_task",
        "arguments":{"projectId":"project-1","prompt":"hello","schedule":{"type":"interval","everyMs":60000},"title":"MCP task"}
    })).await;
    assert_eq!(
        task_call["result"]["isError"], false,
        "case schedule task {task_call}"
    );
    let mcp_task_id = task_call["result"]["structuredContent"]["scheduledTaskId"]
        .as_str()
        .expect("mcp task id")
        .to_owned();
    let list_tasks = mcp_call(
        &server,
        &session,
        &server.mcp_token,
        8,
        "tools/call",
        json!({"name":"list_scheduled_tasks","arguments":{"projectId":"project-1"}}),
    )
    .await;
    assert!(
        list_tasks["result"]["structuredContent"]["tasks"]
            .as_array()
            .expect("tasks")
            .iter()
            .any(|task| task["scheduledTaskId"] == mcp_task_id)
    );
    let delete_task = mcp_call(
        &server,
        &session,
        &server.mcp_token,
        9,
        "tools/call",
        json!({"name":"delete_scheduled_task","arguments":{"scheduledTaskId":mcp_task_id}}),
    )
    .await;
    assert_eq!(delete_task["result"]["structuredContent"]["deleted"], true);

    let link = mcp_call(
        &server,
        &session,
        &server.mcp_token,
        10,
        "tools/call",
        json!({
            "name":"link_pull_request",
            "arguments":{"threadId":"thread-1","url":"https://github.com/pingdotgg/t3code/pull/123"}
        }),
    )
    .await;
    assert_eq!(link["result"]["isError"], false, "case pr link {link}");
    let prs = mcp_call(
        &server,
        &session,
        &server.mcp_token,
        11,
        "tools/call",
        json!({"name":"list_thread_pull_requests","arguments":{"threadId":"thread-1"}}),
    )
    .await;
    assert_eq!(
        prs["result"]["structuredContent"]["pullRequests"][0]["number"],
        123
    );
    let issue = mcp_call(&server, &session, &server.mcp_token, 12, "tools/call", json!({
        "name":"link_issue",
        "arguments":{"threadId":"thread-1","url":"https://github.com/pingdotgg/t3code/issues/42"}
    })).await;
    assert_eq!(issue["result"]["isError"], false, "case issue link {issue}");
    let issues = mcp_call(
        &server,
        &session,
        &server.mcp_token,
        13,
        "tools/call",
        json!({"name":"list_thread_issues","arguments":{"threadId":"thread-1"}}),
    )
    .await;
    assert_eq!(
        issues["result"]["structuredContent"]["issues"][0]["key"],
        "42"
    );

    // The test database stayed local to the temporary T3 home.
    assert!(
        server.db_path.starts_with(server.home_path()),
        "case isolated SQLite"
    );
}
