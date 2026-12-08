//! Wave 4F end to end through `t3_server::http::app`: the full 99-tool `/mcp` surface against the
//! TS-exported `tools/list` golden, read-only / plan-mode / injection refusals, and the remaining
//! HTTP routes (MCP OAuth discovery and flow, T3 Connect, voice) with their auth and cache rules.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use sha2::Digest as _;
use t3_contracts::EnvironmentId;
use t3_contracts::auth::AuthEnvironmentScope;
use t3_contracts::base::WireString as _;
use t3_rpc::auth::{AuthConfig, AuthStore};
use t3_rpc::ws::RpcState;
use t3_server::handlers::{ConfigInputs, ServerContext, build_server_config, rpc_router};
use tower::ServiceExt as _;

const ALL_SCOPES: [AuthEnvironmentScope; 6] = [
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::SettingsWrite,
    AuthEnvironmentScope::AccessWrite,
    AuthEnvironmentScope::RelayRead,
    AuthEnvironmentScope::RelayWrite,
];

/// The 33 routes this wave mounts.
const NEW_ROUTES: [(&str, &str); 33] = [
    ("GET", "/.well-known/oauth-protected-resource"),
    ("GET", "/.well-known/oauth-protected-resource/mcp"),
    ("GET", "/.well-known/oauth-authorization-server"),
    ("POST", "/oauth/mcp/register"),
    ("GET", "/oauth/mcp/authorize"),
    ("POST", "/oauth/mcp/approval"),
    ("POST", "/oauth/mcp/decision"),
    ("POST", "/oauth/mcp/token"),
    ("POST", "/oauth/mcp/revoke"),
    ("POST", "/api/connect/link-proof"),
    ("POST", "/api/connect/relay-config"),
    ("GET", "/api/connect/link-state"),
    ("POST", "/api/connect/reachability"),
    ("POST", "/api/connect/unlink"),
    ("POST", "/api/connect/preferences"),
    ("POST", "/api/connect/live-activity-preference"),
    ("GET", "/api/voice/status"),
    ("GET", "/api/voice/models"),
    ("GET", "/api/voice/cloud/keys"),
    ("GET", "/api/voice/cloud/openrouter/models"),
    ("POST", "/api/voice/cloud/openai/key"),
    ("POST", "/api/voice/cloud/openai/transcribe"),
    ("POST", "/api/voice/acceleration"),
    ("POST", "/api/voice/model-unload-timeout"),
    ("POST", "/api/voice/models/prepare"),
    ("POST", "/api/voice/models/unload"),
    ("POST", "/api/voice/models/download"),
    ("POST", "/api/voice/models/select"),
    ("POST", "/api/voice/models/cancel"),
    ("POST", "/api/voice/models/remove"),
    ("POST", "/api/voice/models/link"),
    ("POST", "/api/voice/transcribe"),
    ("POST", "/api/voice/post-process"),
];

/// Routes the brief lists that earlier waves already mount; they must still answer.
const EXISTING_ROUTES: [(&str, &str); 7] = [
    ("GET", "/.well-known/t3/desktop-readiness"),
    ("GET", "/.well-known/t3/environment"),
    ("POST", "/api/auth/browser-session"),
    ("POST", "/api/auth/clients/revoke"),
    ("POST", "/api/auth/clients/revoke-others"),
    ("POST", "/api/auth/websocket-ticket"),
    ("POST", "/api/auth/websocket-ticket/rpc"),
];

struct Harness {
    _home: tempfile::TempDir,
    app: axum::Router,
    auth: Arc<AuthStore>,
    ctx: Arc<ServerContext>,
    rpc: RpcState,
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

/// The thread the live (database-backed) link tools act on: an `mcp-client` token has no calling
/// thread, so those tools name one.
const THREAD: &str = "thread-4f";

fn seed_thread(conn: &rusqlite::Connection) {
    let at = "2026-01-01T00:00:00.000Z";
    conn.execute(
        "INSERT INTO projection_projects (project_id,title,workspace_root,scripts_json,created_at,updated_at,tracked_folders_json)
         VALUES ('project-4f','Project','/tmp/project-4f','[]',?1,?1,'[]')",
        [at],
    )
    .expect("project");
    let payload = json!({
        "id": THREAD, "projectId": "project-4f", "title": "Thread", "createdAt": at, "updatedAt": at,
        "runtimeMode": "full-access", "interactionMode": "default", "status": "idle"
    });
    conn.execute(
        "INSERT INTO orchestration_v2_projection_threads (thread_id,project_id,title,default_provider,runtime_mode,interaction_mode,created_at,updated_at,payload_json)
         VALUES (?1,'project-4f','Thread','devReplay','full-access','default',?2,?2,?3)",
        rusqlite::params![THREAD, at, payload.to_string()],
    )
    .expect("thread");
}

fn harness() -> Harness {
    let home = tempfile::tempdir().expect("tempdir");
    let paths = t3_server::bootstrap::derive_server_paths(home.path());
    std::fs::create_dir_all(&paths.state_dir).expect("state dir");
    let mut conn = rusqlite::Connection::open(&paths.db_path).expect("open db");
    t3_sqlite::migrations::run_all(&mut conn).expect("migrate");
    seed_thread(&conn);
    drop(conn);
    let pool = Arc::new(t3_sqlite::pool::SqlitePool::open(&paths.db_path, 2).expect("pool"));
    let config = build_server_config(&ConfigInputs {
        environment_id: EnvironmentId::decode("env-wave4f").expect("environment id"),
        host: "127.0.0.1".to_owned(),
        desktop: false,
        cwd: home.path().display().to_string(),
        keybindings_config_path: paths.keybindings_config_path.clone(),
        logs_dir: paths.logs_dir.clone(),
        database_migration: None,
    })
    .expect("config");
    let auth =
        Arc::new(t3_server::auth::open_auth_store(&paths, AuthConfig::default()).expect("auth"));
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
        auth: Arc::clone(&auth),
        router: Arc::new(rpc_router(&ctx)),
    };
    Harness {
        _home: home,
        app: t3_server::http::app(Arc::clone(&ctx), rpc.clone()),
        auth,
        ctx,
        rpc,
    }
}

impl Harness {
    /// The same server started again over the same state directory, as after a restart.
    fn restart(&mut self) {
        self.app = t3_server::http::app(Arc::clone(&self.ctx), self.rpc.clone());
    }

    fn secrets_dir(&self) -> std::path::PathBuf {
        t3_server::auth::secrets_dir(&self.ctx.paths.state_dir)
    }

    /// A request with arbitrary headers and a raw body.
    async fn raw(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        let mut builder = Request::builder().method(method).uri(path);
        if !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("host"))
        {
            builder = builder.header("host", "127.0.0.1:3773");
        }
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request = builder.body(Body::from(body.to_owned())).expect("request");
        let (status, headers, bytes) = self.send(request).await;
        (
            status,
            headers,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// Registers a public PKCE client and hands back its client id.
    async fn register(&self, redirect_uris: &[&str]) -> String {
        let (status, _, client) = self
            .http(
                "POST",
                "/oauth/mcp/register",
                None,
                Some(json!({ "redirect_uris": redirect_uris, "client_name": "wave4f" })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "register: {client}");
        client["client_id"].as_str().expect("client id").to_owned()
    }

    async fn call_tool_limited(
        &self,
        token: &str,
        session: &str,
        mode_limit: &str,
        name: &str,
        arguments: Value,
    ) -> Value {
        let (status, body) = self
            .mcp(
                token,
                session,
                Some(mode_limit),
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "tools/call {name}");
        body["result"].clone()
    }

    fn token(&self, subject: &str, scopes: &[AuthEnvironmentScope]) -> String {
        self.auth
            .issue_session(subject, scopes, 3_600_000, None, now_ms())
            .expect("session")
            .access_token
    }

    async fn send(&self, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let response = self.app.clone().oneshot(request).await.expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes()
            .to_vec();
        (status, headers, body)
    }

    async fn http(
        &self,
        method: &str,
        path: &str,
        bearer: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "127.0.0.1:3773");
        if let Some(bearer) = bearer {
            builder = builder.header("authorization", format!("Bearer {bearer}"));
        }
        let request = match body {
            Some(body) => builder
                .header("content-type", "application/json")
                .body(Body::from(body.to_string())),
            None => builder.body(Body::empty()),
        }
        .expect("request");
        let (status, headers, bytes) = self.send(request).await;
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, headers, value)
    }

    async fn form(
        &self,
        path: &str,
        fields: &[(&str, &str)],
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header("host", "127.0.0.1:3773")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .expect("request");
        let (status, headers, bytes) = self.send(request).await;
        (
            status,
            headers,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// An `initialize`d `/mcp` session for `token`, optionally narrowed with `T3-Mode-Limit`.
    async fn mcp_session(&self, token: &str) -> String {
        let request = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})
                    .to_string(),
            ))
            .expect("request");
        let (status, headers, _) = self.send(request).await;
        assert_eq!(status, StatusCode::OK, "initialize");
        headers
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .expect("session id")
            .to_owned()
    }

    async fn mcp(
        &self,
        token: &str,
        session: &str,
        mode_limit: Option<&str>,
        method: &str,
        params: Value,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .header("mcp-session-id", session);
        if let Some(limit) = mode_limit {
            builder = builder.header("t3-mode-limit", limit);
        }
        let request = builder
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string(),
            ))
            .expect("request");
        let (status, _, bytes) = self.send(request).await;
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn call_tool(&self, token: &str, session: &str, name: &str, arguments: Value) -> Value {
        let (status, body) = self
            .mcp(
                token,
                session,
                None,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "tools/call {name}");
        body["result"].clone()
    }
}

fn golden_tools() -> Vec<Value> {
    let golden: Value =
        serde_json::from_str(include_str!("../../../golden/mcp/tools_list.json")).expect("golden");
    golden["tools"].as_array().expect("tools").clone()
}

/// Every tool the TS `McpToolAccess` table makes a write when called with no arguments.
fn writes(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .filter(|name| t3_mcp::tools::tool_tier(name, &json!({})) != t3_mcp::tools::ToolTier::Reads)
        .map(str::to_owned)
        .collect()
}

/// The ten TS `McpToolAccess.writesEnvironment` tools.
const WRITES_ENVIRONMENT: [&str; 10] = [
    "t3_mcp_server_update",
    "t3_theme_set",
    "t3_environment_preferences_update",
    "t3_environment_link",
    "t3_environment_unlink",
    "t3_project_create",
    "t3_project_update",
    "t3_project_delete",
    "t3_project_clone",
    "run_scheduled_task_now",
];

const OPERATE: [AuthEnvironmentScope; 2] = [
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
];

const FULL_ACCESS: [AuthEnvironmentScope; 4] = [
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::SettingsWrite,
    AuthEnvironmentScope::SourceControlWrite,
];

/// An owner session that may approve every access level, full access included.
const APPROVER: [AuthEnvironmentScope; 5] = [
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::SettingsWrite,
    AuthEnvironmentScope::SourceControlWrite,
    AuthEnvironmentScope::AccessWrite,
];

fn challenge_for(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()))
}

fn authorization_for(client_id: &str, redirect: &str, challenge: &str) -> Value {
    json!({
        "client_id": client_id,
        "redirect_uri": redirect,
        "response_type": "code",
        "code_challenge": challenge,
        "code_challenge_method": "S256",
        "state": "st-1",
    })
}

fn authorize_query(authorization: &Value) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(
            authorization
                .as_object()
                .expect("object")
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str().unwrap_or_default())),
        )
        .finish()
}

fn header<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn is_refused(result: &Value) -> bool {
    result["isError"] == json!(true)
}

fn error_text(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test]
async fn tools_list_serves_all_99_tools_with_the_ts_schemas() {
    let h = harness();
    let token = h.token("mcp-client", &[AuthEnvironmentScope::OrchestrationRead]);
    let session = h.mcp_session(&token).await;
    let (status, body) = h.mcp(&token, &session, None, "tools/list", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let served = body["result"]["tools"].as_array().expect("tools").clone();
    let golden = golden_tools();
    assert_eq!(golden.len(), 99, "the TS toolkits define 99 tools");
    assert_eq!(served.len(), 99, "every TS tool is served exactly once");
    let served_names: BTreeSet<&str> = served.iter().filter_map(|t| t["name"].as_str()).collect();
    let golden_names: BTreeSet<&str> = golden.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(served_names, golden_names, "tool names match TS");
    let mut compared = 0;
    for tool in &golden {
        let name = tool["name"].as_str().expect("name");
        if matches!(
            name,
            "orchestrator_capabilities" | "t3_project_list" | "t3_thread_list" | "t3_thread_read"
        ) {
            continue;
        }
        let served = served
            .iter()
            .find(|t| t["name"] == tool["name"])
            .expect("served");
        assert_eq!(
            served["inputSchema"], tool["inputSchema"],
            "inputSchema of {name}"
        );
        assert_eq!(
            served["description"], tool["description"],
            "description of {name}"
        );
        assert_eq!(
            served["annotations"], tool["annotations"],
            "annotations of {name}"
        );
        assert!(
            served.get("toolkit").is_none(),
            "{name} leaks the fixture key"
        );
        compared += 1;
    }
    assert_eq!(compared, 95, "every wave 4F descriptor is compared");
}

#[tokio::test]
async fn a_read_only_client_is_refused_every_write_tool() {
    let h = harness();
    let token = h.token("mcp-client", &[AuthEnvironmentScope::OrchestrationRead]);
    let session = h.mcp_session(&token).await;
    let writes = writes(&golden_tools());
    assert!(
        writes.len() > 40,
        "most tools change state: {}",
        writes.len()
    );
    for name in &writes {
        let result = h.call_tool(&token, &session, name, json!({})).await;
        assert!(
            is_refused(&result),
            "{name} must be refused for a read-only client"
        );
        assert!(
            error_text(&result).contains("read-only"),
            "{name} names the read-only refusal: {}",
            error_text(&result)
        );
    }
}

#[tokio::test]
async fn a_plan_mode_limit_refuses_writes_and_a_malformed_one_is_rejected() {
    let h = harness();
    let token = h.token(
        "mcp-client",
        &[
            AuthEnvironmentScope::OrchestrationRead,
            AuthEnvironmentScope::OrchestrationOperate,
        ],
    );
    let session = h.mcp_session(&token).await;
    let params = json!({"name": "t3_theme_set", "arguments": {"appearance": "dark"}});
    let (status, body) = h
        .mcp(
            &token,
            &session,
            Some("auto/plan"),
            "tools/call",
            params.clone(),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(is_refused(&body["result"]), "plan mode refuses a write");
    assert!(error_text(&body["result"]).contains("plan mode"));

    let (status, _) = h
        .mcp(
            &token,
            &session,
            Some("auto/default"),
            "tools/call",
            params.clone(),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "a well-formed limit is accepted");

    for malformed in ["auto", "auto/plan/x", "root/default", "auto/yolo"] {
        let (status, body) = h
            .mcp(
                &token,
                &session,
                Some(malformed),
                "tools/call",
                params.clone(),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{malformed} is refused");
        assert_eq!(body["error"], "invalid_mode_limit");
    }
}

#[tokio::test]
async fn read_only_tools_still_answer_a_read_only_client() {
    let h = harness();
    let token = h.token("mcp-client", &[AuthEnvironmentScope::OrchestrationRead]);
    let session = h.mcp_session(&token).await;
    for (name, arguments) in [
        ("tool_search", json!({"query": "Markdown"})),
        ("t3_preview_list", json!({})),
        ("device_list", json!({})),
        ("t3_theme_read", json!({})),
    ] {
        let result = h.call_tool(&token, &session, name, arguments).await;
        assert!(!is_refused(&result), "{name}: {}", error_text(&result));
    }
}

#[tokio::test]
async fn url_and_path_injection_is_refused() {
    let h = harness();
    let token = h.token(
        "mcp-client",
        &[
            AuthEnvironmentScope::OrchestrationRead,
            AuthEnvironmentScope::OrchestrationOperate,
        ],
    );
    let session = h.mcp_session(&token).await;
    let hostile_urls = [
        "javascript:alert(1)",
        " JavaScript:alert(1)",
        "data:text/html,<b>x</b>",
        "file:///etc/passwd",
        "vbscript:msgbox(1)",
    ];
    let mut checked = 0;
    for url in hostile_urls {
        for (name, arguments) in [
            ("preview_open", json!({ "url": url })),
            ("link_pull_request", json!({ "url": url })),
        ] {
            let result = h.call_tool(&token, &session, name, arguments).await;
            assert!(is_refused(&result), "{name} refuses {url}");
            checked += 1;
        }
    }
    for (name, arguments, field) in [
        (
            "html_preview",
            json!({ "path": "../../etc/passwd.html" }),
            "..",
        ),
        (
            "t3_attachment_prepare_upload",
            json!({ "upload": {
                "type": "file",
                "name": "../escape.txt",
                "mimeType": "text/plain",
                "sizeBytes": 10,
            } }),
            "upload.name",
        ),
    ] {
        let result = h.call_tool(&token, &session, name, arguments).await;
        assert!(is_refused(&result), "{name} refuses a traversing path");
        assert!(
            error_text(&result).contains(field),
            "{name} is refused by its path check, not by schema validation: {}",
            error_text(&result)
        );
        checked += 1;
    }
    assert_eq!(checked, 12);
}

#[tokio::test]
async fn issue_links_unlink_through_the_same_store() {
    let h = harness();
    let token = h.token("mcp-client", &OPERATE);
    let session = h.mcp_session(&token).await;
    let issue = "https://github.com/example/repo/issues/9";
    let linked = h
        .call_tool(
            &token,
            &session,
            "link_issue",
            json!({ "threadId": THREAD, "url": issue }),
        )
        .await;
    assert!(!is_refused(&linked), "link issue: {}", error_text(&linked));
    let unlinked = h
        .call_tool(
            &token,
            &session,
            "unlink_issue",
            json!({ "threadId": THREAD, "url": issue }),
        )
        .await;
    assert_eq!(
        unlinked["structuredContent"]["wasLinked"], true,
        "unlink issue: {unlinked}"
    );
    let listed = h
        .call_tool(
            &token,
            &session,
            "list_thread_issues",
            json!({ "threadId": THREAD }),
        )
        .await;
    assert_eq!(
        listed["structuredContent"]["issues"],
        json!([]),
        "the issue unlinked through the same store it was linked in"
    );
}

#[tokio::test]
async fn pull_request_links_and_preview_tabs_keep_state() {
    let h = harness();
    let token = h.token(
        "mcp-client",
        &[
            AuthEnvironmentScope::OrchestrationRead,
            AuthEnvironmentScope::OrchestrationOperate,
        ],
    );
    let session = h.mcp_session(&token).await;
    let pr = "https://github.com/example/repo/pull/7";
    let linked = h
        .call_tool(
            &token,
            &session,
            "link_pull_request",
            json!({ "threadId": THREAD, "url": pr }),
        )
        .await;
    assert!(!is_refused(&linked), "link: {}", error_text(&linked));
    let listed = h
        .call_tool(
            &token,
            &session,
            "list_thread_pull_requests",
            json!({ "threadId": THREAD }),
        )
        .await;
    assert!(
        listed["structuredContent"].to_string().contains(pr),
        "listed: {listed}"
    );
    let unlinked = h
        .call_tool(
            &token,
            &session,
            "unlink_pull_request",
            json!({ "threadId": THREAD, "url": pr }),
        )
        .await;
    assert!(!is_refused(&unlinked), "unlink: {}", error_text(&unlinked));
    assert_eq!(unlinked["structuredContent"]["wasLinked"], true);
    let listed = h
        .call_tool(
            &token,
            &session,
            "list_thread_pull_requests",
            json!({ "threadId": THREAD }),
        )
        .await;
    assert!(
        !listed["structuredContent"].to_string().contains(pr),
        "after unlink: {listed}"
    );

    let opened = h
        .call_tool(
            &token,
            &session,
            "preview_open",
            json!({ "url": "http://localhost:5173" }),
        )
        .await;
    assert!(!is_refused(&opened), "open: {}", error_text(&opened));
    let listed = h
        .call_tool(&token, &session, "t3_preview_list", json!({}))
        .await;
    assert!(
        listed["structuredContent"]
            .to_string()
            .contains("localhost:5173"),
        "tabs: {listed}"
    );
}

#[tokio::test]
async fn every_new_route_is_mounted_and_never_cached() {
    let h = harness();
    let owner = h.token("owner", &ALL_SCOPES);
    let mut checked = 0;
    for (method, path) in NEW_ROUTES {
        let body = (method == "POST").then(|| json!({}));
        let (status, headers, _) = h.http(method, path, Some(&owner), body).await;
        assert_ne!(status, StatusCode::NOT_FOUND, "{method} {path} is mounted");
        assert_ne!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path} method"
        );
        assert_eq!(
            headers.get("cache-control").and_then(|v| v.to_str().ok()),
            Some("no-store"),
            "{method} {path} is no-store ({status})"
        );
        checked += 1;
    }
    for (method, path) in EXISTING_ROUTES {
        let (status, _, _) = h.http(method, path, None, None).await;
        assert_ne!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path} still mounted"
        );
        checked += 1;
    }
    assert_eq!(checked, 40);
}

#[tokio::test]
async fn connect_and_voice_routes_need_a_credential_and_their_scope() {
    let h = harness();
    let scopeless = h.token("owner", &[AuthEnvironmentScope::TerminalRead]);
    let mut checked = 0;
    for (method, path) in NEW_ROUTES
        .iter()
        .filter(|(_, path)| path.starts_with("/api/connect/") || path.starts_with("/api/voice/"))
    {
        let body = (*method == "POST").then(|| json!({}));
        let (status, headers, _) = h.http(method, path, None, body.clone()).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{method} {path} without a credential"
        );
        assert_eq!(
            headers.get("cache-control").and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        let (status, _, _) = h.http(method, path, Some(&scopeless), body).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{method} {path} without the scope"
        );
        checked += 1;
    }
    assert_eq!(checked, 24);
}

#[tokio::test]
async fn cloud_voice_keys_report_only_whether_a_key_is_configured() {
    let h = harness();
    let owner = h.token("owner", &ALL_SCOPES);
    let secret = "sk-wave4f-super-secret-value-0123456789";
    let (status, _, _) = h
        .http(
            "POST",
            "/api/voice/cloud/openai/key",
            Some(&owner),
            Some(json!({ "key": secret })),
        )
        .await;
    assert!(status.is_success(), "store a key: {status}");
    let (status, _, body) = h
        .http("GET", "/api/voice/cloud/keys", Some(&owner), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let text = body.to_string();
    assert!(!text.contains(secret), "the key never leaves: {text}");
    assert!(!text.contains("sk-wave4f"), "no key prefix leaves: {text}");
    assert_eq!(
        body["openai"],
        json!(true),
        "openai reads as configured: {text}"
    );
    assert_eq!(
        body["xai"],
        json!(false),
        "xai reads as unconfigured: {text}"
    );
    for provider in ["..%2f..%2fetc", "%2e%2e", "OPENAI", "not-a-provider"] {
        let path = format!("/api/voice/cloud/{provider}/key");
        let (status, _, _) = h
            .http("POST", &path, Some(&owner), Some(json!({ "key": "x" })))
            .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "provider {provider} is refused"
        );
    }
}

#[tokio::test]
async fn oauth_discovery_metadata_names_this_server() {
    let h = harness();
    let (status, headers, metadata) = h
        .http("GET", "/.well-known/oauth-authorization-server", None, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(metadata["issuer"], "http://127.0.0.1:3773");
    assert_eq!(
        metadata["authorization_endpoint"],
        "http://127.0.0.1:3773/oauth/mcp/authorize"
    );
    assert_eq!(
        metadata["token_endpoint"],
        "http://127.0.0.1:3773/oauth/mcp/token"
    );
    assert_eq!(
        metadata["code_challenge_methods_supported"],
        json!(["S256"])
    );
    for path in [
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp",
    ] {
        let (status, _, resource) = h.http("GET", path, None, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(resource["resource"], "http://127.0.0.1:3773/mcp", "{path}");
        assert_eq!(
            resource["authorization_servers"],
            json!(["http://127.0.0.1:3773"])
        );
    }
}

#[tokio::test]
async fn oauth_registration_refuses_unsafe_redirect_uris() {
    let h = harness();
    for uri in [
        "javascript:alert(1)",
        "data:text/html,x",
        "file:///tmp/x",
        "http://evil.example/cb",
        "https://user:pass@example.com/cb",
        "https://example.com/cb#frag",
        "custom-scheme://cb",
    ] {
        let (status, headers, _) = h
            .http(
                "POST",
                "/oauth/mcp/register",
                None,
                Some(json!({ "redirect_uris": [uri] })),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri} is refused");
        assert_eq!(
            headers.get("cache-control").and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
    }
    for uri in [
        "http://127.0.0.1:3000/cb",
        "http://localhost/cb",
        "https://client.example/cb",
    ] {
        let (status, _, body) = h
            .http(
                "POST",
                "/oauth/mcp/register",
                None,
                Some(json!({ "redirect_uris": [uri] })),
            )
            .await;
        assert!(status.is_success(), "{uri} registers: {status} {body}");
        assert!(body["client_id"].as_str().is_some_and(|id| id.len() >= 16));
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one end-to-end flow reads best as one test
async fn oauth_code_flow_issues_a_working_mcp_token_once() {
    let h = harness();
    let redirect = "http://127.0.0.1:4000/callback";
    let (_, _, client) = h
        .http(
            "POST",
            "/oauth/mcp/register",
            None,
            Some(json!({ "redirect_uris": [redirect], "client_name": "wave4f" })),
        )
        .await;
    let client_id = client["client_id"].as_str().expect("client id").to_owned();
    let verifier = "wave4f-verifier-0123456789-abcdefghijklmnopqrstuvwxyz";
    let challenge = URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    let authorization = json!({
        "client_id": client_id,
        "redirect_uri": redirect,
        "response_type": "code",
        "code_challenge": challenge,
        "code_challenge_method": "S256",
        "state": "st-1",
    });
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(
            authorization
                .as_object()
                .expect("object")
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str().unwrap_or_default())),
        )
        .finish();
    let (status, headers, _) = h
        .http("GET", &format!("/oauth/mcp/authorize?{query}"), None, None)
        .await;
    assert!(
        status.is_redirection(),
        "authorize redirects to approval: {status}"
    );
    assert_eq!(
        headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );

    let owner = h.token("owner", &ALL_SCOPES);
    let (status, _, approval) = h
        .http(
            "POST",
            "/oauth/mcp/approval",
            Some(&owner),
            Some(authorization.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "approval: {approval}");
    let csrf = approval["csrfToken"]
        .as_str()
        .expect("csrf for the owner")
        .to_owned();

    let (status, _, _) = h
        .http(
            "POST",
            "/oauth/mcp/decision",
            None,
            Some(json!({ "authorization": authorization, "decision": { "_tag": "browser-session", "access": "read-only", "csrfToken": csrf } })),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a browser-session decision needs the owner session"
    );
    let (status, _, _) = h
        .http(
            "POST",
            "/oauth/mcp/decision",
            Some(&owner),
            Some(json!({ "authorization": authorization, "decision": { "_tag": "browser-session", "access": "read-only", "csrfToken": "forged" } })),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a forged csrf token is refused with an AuthMcpApprovalError"
    );
    let (status, _, decision) = h
        .http(
            "POST",
            "/oauth/mcp/decision",
            Some(&owner),
            Some(json!({ "authorization": authorization, "decision": { "_tag": "browser-session", "access": "read-only", "csrfToken": csrf } })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "decision: {decision}");
    let redirect_to =
        url::Url::parse(decision["redirectTo"].as_str().expect("redirectTo")).expect("url");
    assert!(redirect_to.as_str().starts_with(redirect));
    let pairs: std::collections::HashMap<String, String> =
        redirect_to.query_pairs().into_owned().collect();
    assert_eq!(pairs.get("state").map(String::as_str), Some("st-1"));
    let code = pairs.get("code").expect("code").clone();

    let exchange = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", redirect),
        ("client_id", client_id.as_str()),
        ("code_verifier", verifier),
    ];
    let wrong_verifier = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", redirect),
        ("client_id", client_id.as_str()),
        (
            "code_verifier",
            "not-the-verifier-0123456789-abcdefghijklmnopqrstuvwxyz",
        ),
    ];
    let (status, _, _) = h.form("/oauth/mcp/token", &wrong_verifier).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a wrong PKCE verifier fails"
    );
    let (status, _, _) = h.form("/oauth/mcp/token", &exchange).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a code burnt by a failed exchange stays burnt"
    );

    // A fresh code exchanges once.
    let (_, _, decision) = h
        .http(
            "POST",
            "/oauth/mcp/decision",
            Some(&owner),
            Some(json!({ "authorization": authorization, "decision": { "_tag": "browser-session", "access": "read-only", "csrfToken": csrf } })),
        )
        .await;
    let redirect_to =
        url::Url::parse(decision["redirectTo"].as_str().expect("redirectTo")).expect("url");
    let code = redirect_to
        .query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.into_owned())
        .expect("code");
    let exchange = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", redirect),
        ("client_id", client_id.as_str()),
        ("code_verifier", verifier),
    ];
    let (status, headers, token) = h.form("/oauth/mcp/token", &exchange).await;
    assert_eq!(status, StatusCode::OK, "token: {token}");
    assert_eq!(
        headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(token["token_type"], "Bearer");
    let access_token = token["access_token"]
        .as_str()
        .expect("access token")
        .to_owned();
    let (status, _, _) = h.form("/oauth/mcp/token", &exchange).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "the code is single use");

    // The issued token is a read-only mcp-client token.
    let session = h.mcp_session(&access_token).await;
    let result = h
        .call_tool(
            &access_token,
            &session,
            "t3_theme_set",
            json!({ "appearance": "dark" }),
        )
        .await;
    assert!(is_refused(&result), "read-only access cannot write");

    let (status, _, body) = h
        .http(
            "POST",
            "/oauth/mcp/revoke",
            None,
            Some(json!({ "token": access_token })),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "RFC 7009: a JSON revocation is refused"
    );
    assert_eq!(body["error"], "invalid_request");
    let session = h.mcp_session(&access_token).await;
    assert!(
        !session.is_empty(),
        "the refused revocation revoked nothing"
    );
    let (status, _, _) = h
        .form("/oauth/mcp/revoke", &[("token", access_token.as_str())])
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = h
        .form("/oauth/mcp/revoke", &[("token", "unknown-token")])
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "RFC 7009: unknown tokens revoke quietly"
    );
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("authorization", format!("Bearer {access_token}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}).to_string(),
        ))
        .expect("request");
    let (status, _, _) = h.send(request).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a revoked token no longer works"
    );
}

#[tokio::test]
async fn websocket_tickets_are_issued_to_sessions_only_and_bound_to_their_use() {
    let h = harness();
    let owner = h.token("owner", &ALL_SCOPES);
    let (status, headers, _) = h
        .http("POST", "/api/auth/websocket-ticket", None, None)
        .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "no ticket without a session"
    );
    assert_eq!(
        headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let (status, headers, body) = h
        .http("POST", "/api/auth/websocket-ticket", Some(&owner), None)
        .await;
    assert_eq!(status, StatusCode::OK, "ticket: {body}");
    assert_eq!(
        headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert!(body["ticket"].as_str().is_some_and(|t| t.contains('.')));
    let (status, _, rpc) = h
        .http("POST", "/api/auth/websocket-ticket/rpc", Some(&owner), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let ticket = rpc["ticket"].as_str().expect("ticket");
    assert!(
        h.auth
            .verify_ws_ticket(
                ticket,
                t3_contracts::auth::AuthWebSocketTicketUse::Rpc,
                now_ms()
            )
            .is_ok(),
        "an rpc ticket opens rpc"
    );
    assert!(
        h.auth
            .verify_ws_ticket(
                ticket,
                t3_contracts::auth::AuthWebSocketTicketUse::Media,
                now_ms()
            )
            .is_err(),
        "an rpc ticket never opens media"
    );
    let (status, _, _) = h
        .http(
            "POST",
            "/api/auth/websocket-ticket/admin",
            Some(&owner),
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "unknown ticket uses are refused"
    );
}

// ---------------------------------------------------------------------------
// Wave 4F hardening regressions
// ---------------------------------------------------------------------------

/// P0-1: a presented redirect with another scheme, userinfo or a fragment never matches a
/// registered loopback redirect, on `/oauth/mcp/authorize` and on `/oauth/mcp/decision`.
#[tokio::test]
async fn p0_1_redirects_must_share_the_scheme_and_carry_no_userinfo_or_fragment() {
    let h = harness();
    let registered = "http://127.0.0.1:4000/cb";
    let client_id = h.register(&[registered]).await;
    let challenge = challenge_for("p0-1-verifier-0123456789-abcdefghijklmnopqrstuvwxyz");
    let owner = h.token("owner", &APPROVER);
    for presented in [
        "javascript://127.0.0.1/cb",
        "evil://127.0.0.1/cb",
        "ftp://127.0.0.1:4000/cb",
        "http://user@127.0.0.1:4000/cb",
        "http://user:pw@127.0.0.1:4000/cb",
        "http://127.0.0.1:4000/cb#frag",
        "https://127.0.0.1:4000/cb",
    ] {
        let authorization = authorization_for(&client_id, presented, &challenge);
        let (status, headers, _) = h
            .http(
                "GET",
                &format!("/oauth/mcp/authorize?{}", authorize_query(&authorization)),
                None,
                None,
            )
            .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "authorize refuses {presented}"
        );
        assert!(
            headers.get("location").is_none(),
            "authorize never redirects to {presented}"
        );
        let (status, _, decision) = h
            .http(
                "POST",
                "/oauth/mcp/decision",
                Some(&owner),
                Some(json!({ "authorization": authorization, "decision": { "_tag": "deny" } })),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "decision refuses {presented}"
        );
        assert_eq!(decision["_tag"], "AuthMcpApprovalError", "{presented}");
        assert!(decision.get("redirectTo").is_none(), "{presented}");
    }
    let authorization = authorization_for(&client_id, "http://127.0.0.1:9999/cb", &challenge);
    let (status, _, _) = h
        .http(
            "GET",
            &format!("/oauth/mcp/authorize?{}", authorize_query(&authorization)),
            None,
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FOUND,
        "a loopback redirect still matches on any port"
    );
}

/// P0-2: every URL of `link_pull_requests.urls[]` passes the URL guard.
#[tokio::test]
async fn p0_2_link_pull_requests_checks_every_url() {
    let h = harness();
    let token = h.token("mcp-client", &OPERATE);
    let session = h.mcp_session(&token).await;
    for hostile in [
        "javascript:alert(1)",
        "data:text/html,<b>x</b>",
        "file:///etc/passwd",
        "JAVASCRIPT://github.com/%0aalert(1)",
        "vbscript:msgbox(1)",
    ] {
        let result = h
            .call_tool(
                &token,
                &session,
                "link_pull_requests",
                json!({ "threadId": THREAD, "urls": ["https://github.com/o/r/pull/1", hostile] }),
            )
            .await;
        assert!(is_refused(&result), "urls[] refuses {hostile}");
        assert!(
            error_text(&result).contains("urls"),
            "{}",
            error_text(&result)
        );
    }
    let listed = h
        .call_tool(
            &token,
            &session,
            "list_thread_pull_requests",
            json!({ "threadId": THREAD }),
        )
        .await;
    assert_eq!(
        listed["structuredContent"]["pullRequests"],
        json!([]),
        "a refused batch links nothing"
    );
    let linked = h
        .call_tool(
            &token,
            &session,
            "link_pull_requests",
            json!({ "threadId": THREAD, "urls": ["https://github.com/o/r/pull/1", "https://github.com/o/r/pull/2"] }),
        )
        .await;
    assert!(!is_refused(&linked), "{}", error_text(&linked));
    assert_eq!(linked["structuredContent"]["linkedCount"], 2);
}

/// P1-1: `send_to_user`, `html_render` and `t3_submit_output` act as the caller, so read-only and
/// plan-mode clients are refused whatever `readOnlyHint` says.
#[tokio::test]
async fn p1_1_caller_acting_tools_need_write_access() {
    let h = harness();
    let reader = h.token("mcp-client", &[AuthEnvironmentScope::OrchestrationRead]);
    let reader_session = h.mcp_session(&reader).await;
    let writer = h.token("mcp-client", &OPERATE);
    let writer_session = h.mcp_session(&writer).await;
    let cases = [
        ("send_to_user", json!({ "message": "hello" })),
        (
            "html_render",
            json!({ "html": "<p>x</p>", "title": "x", "height": 200 }),
        ),
        ("t3_submit_output", json!({})),
    ];
    for (name, arguments) in &cases {
        let result = h
            .call_tool(&reader, &reader_session, name, arguments.clone())
            .await;
        assert!(
            is_refused(&result),
            "{name} is refused for a read-only client"
        );
        assert!(
            error_text(&result).contains("read-only"),
            "{}",
            error_text(&result)
        );
        let result = h
            .call_tool_limited(
                &writer,
                &writer_session,
                "auto/plan",
                name,
                arguments.clone(),
            )
            .await;
        assert!(is_refused(&result), "{name} is refused in plan mode");
        assert!(
            error_text(&result).contains("plan mode"),
            "{}",
            error_text(&result)
        );
    }
    let sent = h
        .call_tool(
            &writer,
            &writer_session,
            "send_to_user",
            json!({ "message": "hello" }),
        )
        .await;
    assert!(
        !is_refused(&sent),
        "a writer may message the user: {}",
        error_text(&sent)
    );
}

/// P1-2: the ten `writesEnvironment` tools need a full-access client and a full-access mode
/// limit, and MCP server secrets only ever leave as `{ "stored": true }`.
#[tokio::test]
async fn p1_2_environment_writes_need_full_access_and_secrets_stay_redacted() {
    let h = harness();
    let operator = h.token("mcp-client", &OPERATE);
    let operator_session = h.mcp_session(&operator).await;
    for name in WRITES_ENVIRONMENT {
        assert_eq!(
            t3_mcp::tools::tool_tier(name, &json!({})),
            t3_mcp::tools::ToolTier::WritesEnvironment,
            "{name} is a writesEnvironment tool"
        );
        let result = h
            .call_tool(&operator, &operator_session, name, json!({}))
            .await;
        assert!(
            is_refused(&result),
            "{name} is refused for an operate-only client"
        );
        assert!(
            error_text(&result).contains("full-access"),
            "{name}: {}",
            error_text(&result)
        );
    }
    let full = h.token("mcp-client", &FULL_ACCESS);
    let full_session = h.mcp_session(&full).await;
    let theme = json!({ "appearance": "dark" });
    for limit in [
        "auto/default",
        "approval-required/default",
        "auto-accept-edits/default",
    ] {
        let result = h
            .call_tool_limited(&full, &full_session, limit, "t3_theme_set", theme.clone())
            .await;
        assert!(is_refused(&result), "{limit} cannot change the environment");
    }
    let result = h
        .call_tool_limited(
            &full,
            &full_session,
            "full-access/default",
            "t3_theme_set",
            theme,
        )
        .await;
    assert!(
        !is_refused(&result),
        "full access may: {}",
        error_text(&result)
    );

    let secrets = [
        "sk-env-secret-0001",
        "sk-header-secret-0002",
        "sk-oauth-secret-0003",
    ];
    let updated = h
        .call_tool(
            &full,
            &full_session,
            "t3_mcp_server_update",
            json!({ "name": "docs", "server": {
                "command": "mcp-docs",
                "env": { "API_KEY": secrets[0], "EMPTY": "" },
                "url": "https://mcp.example/mcp",
                "headers": { "Authorization": format!("Bearer {}", secrets[1]) },
                "oauth": { "clientId": "cid", "clientSecret": secrets[2] },
            } }),
        )
        .await;
    assert!(!is_refused(&updated), "{}", error_text(&updated));
    let reader = h.token("mcp-client", &[AuthEnvironmentScope::OrchestrationRead]);
    let reader_session = h.mcp_session(&reader).await;
    let read = h
        .call_tool(&reader, &reader_session, "t3_mcp_servers_read", json!({}))
        .await;
    for result in [&updated, &read] {
        let text = result.to_string();
        for secret in secrets {
            assert!(!text.contains(secret), "{secret} leaked: {text}");
        }
        let docs = &result["structuredContent"]["servers"]["docs"];
        assert_eq!(docs["env"]["API_KEY"], json!({ "stored": true }));
        assert_eq!(docs["env"]["EMPTY"], json!({ "stored": false }));
        assert_eq!(docs["headers"]["Authorization"], json!({ "stored": true }));
        assert_eq!(docs["oauth"]["clientSecret"], json!({ "stored": true }));
        assert_eq!(
            docs["oauth"]["clientId"], "cid",
            "non-secrets still read back"
        );
    }
}

/// P1-3: a CSRF token is bound to its session, client, redirect and PKCE challenge.
#[tokio::test]
async fn p1_3_csrf_tokens_never_carry_over_to_another_sign_in() {
    let h = harness();
    let redirect = "http://127.0.0.1:4000/cb";
    let first = h.register(&[redirect]).await;
    let second = h.register(&[redirect, "http://127.0.0.1:4002/cb"]).await;
    assert_ne!(first, second, "two registrations, two clients");
    let challenge = challenge_for("p1-3-verifier-0123456789-abcdefghijklmnopqrstuvwxyz");
    let other_challenge = challenge_for("p1-3-other-verifier-0123456789-abcdefghijklmnopqrs");
    let owner = h.token("owner", &APPROVER);
    let authorization = authorization_for(&first, redirect, &challenge);
    let (_, _, approval) = h
        .http(
            "POST",
            "/oauth/mcp/approval",
            Some(&owner),
            Some(authorization.clone()),
        )
        .await;
    let csrf = approval["csrfToken"].as_str().expect("csrf").to_owned();
    let decide = |authorization: Value, token: String| {
        let csrf = csrf.clone();
        let h = &h;
        async move {
            h.http(
                "POST",
                "/oauth/mcp/decision",
                Some(&token),
                Some(json!({ "authorization": authorization, "decision": {
                    "_tag": "browser-session", "access": "read-only", "csrfToken": csrf
                } })),
            )
            .await
        }
    };
    let other_owner = h.token("owner", &APPROVER);
    for (label, replay, token) in [
        (
            "another client",
            authorization_for(&second, redirect, &challenge),
            owner.clone(),
        ),
        (
            "another challenge",
            authorization_for(&first, redirect, &other_challenge),
            owner.clone(),
        ),
        (
            "another redirect",
            authorization_for(&first, "http://127.0.0.1:4001/cb", &challenge),
            owner.clone(),
        ),
        ("another session", authorization.clone(), other_owner),
    ] {
        let (status, _, body) = decide(replay, token).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {body}");
        assert!(body.get("redirectTo").is_none(), "{label} minted no code");
    }
    let (status, _, body) = decide(authorization, owner).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the bound sign-in still works: {body}"
    );
}

/// P1-4: client ids are signed, so no registration flood evicts a client, a forged id is refused,
/// and ids survive a restart through the persisted `0600` signing key.
#[tokio::test]
async fn p1_4_client_ids_are_stateless_signed_and_survive_a_restart() {
    let mut h = harness();
    let redirect = "http://127.0.0.1:4000/cb";
    let first = h.register(&[redirect]).await;
    for port in 5000..5300 {
        h.register(&[&format!("http://127.0.0.1:{port}/cb")]).await;
    }
    let challenge = challenge_for("p1-4-verifier-0123456789-abcdefghijklmnopqrstuvwxyz");
    let authorize = |client_id: &str| {
        format!(
            "/oauth/mcp/authorize?{}",
            authorize_query(&authorization_for(client_id, redirect, &challenge))
        )
    };
    let (status, _, _) = h.http("GET", &authorize(&first), None, None).await;
    assert_eq!(
        status,
        StatusCode::FOUND,
        "the first client survives 300 registrations"
    );

    let (body, signature) = first.split_once('.').expect("signed id");
    let mut forged_signature = signature.to_owned();
    let last = forged_signature.pop().expect("signature");
    forged_signature.push(if last == 'A' { 'B' } else { 'A' });
    let forged_body = URL_SAFE_NO_PAD
        .encode(json!({ "v": 1, "n": "evil", "r": ["http://127.0.0.1:6666/steal"] }).to_string());
    for forged in [
        format!("{body}.{forged_signature}"),
        format!("{forged_body}.{signature}"),
        body.to_owned(),
        format!("{first}.extra"),
    ] {
        let (status, headers, _) = h.http("GET", &authorize(&forged), None, None).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "a forged client id is refused"
        );
        assert!(headers.get("location").is_none());
    }

    let key = h.secrets_dir().join("mcp-oauth-signing-key.bin");
    let bytes = std::fs::read(&key).expect("the signing key persists");
    assert_eq!(bytes.len(), 32);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &std::path::Path| {
            std::fs::metadata(path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(&key), 0o600, "the signing key is owner-only");
        assert_eq!(
            mode(&h.secrets_dir()),
            0o700,
            "the secrets dir is owner-only"
        );
    }
    h.restart();
    let (status, _, _) = h.http("GET", &authorize(&first), None, None).await;
    assert_eq!(
        status,
        StatusCode::FOUND,
        "the client id survives a restart"
    );
    assert_eq!(
        std::fs::read(&key).expect("key"),
        bytes,
        "the key is reused, not rotated"
    );
}

/// P1-5: the approval redirect is relative, an empty or malformed `Host` is refused, and only the
/// exact `X-Forwarded-Proto: https` makes the issuer https.
#[tokio::test]
async fn p1_5_the_issuer_comes_from_a_valid_host_and_the_approval_redirect_is_relative() {
    let h = harness();
    let redirect = "http://127.0.0.1:4000/cb";
    let client_id = h.register(&[redirect]).await;
    let challenge = challenge_for("p1-5-verifier-0123456789-abcdefghijklmnopqrstuvwxyz");
    let query = authorize_query(&authorization_for(&client_id, redirect, &challenge));
    let (status, headers, _) = h
        .raw(
            "GET",
            &format!("/oauth/mcp/authorize?{query}"),
            &[("host", "evil.example")],
            "",
        )
        .await;
    assert_eq!(status, StatusCode::FOUND);
    let location = header(&headers, "location").expect("location");
    assert!(
        location.starts_with("/connect-agent?"),
        "the approval redirect is relative, never Host-built: {location}"
    );
    assert!(location.contains("code_challenge="), "{location}");

    for host in [
        "",
        "a b",
        "evil.example/path",
        "user@evil.example",
        "[::1",
        "a:b:c",
    ] {
        let (status, _, _) = h
            .raw(
                "GET",
                "/.well-known/oauth-authorization-server",
                &[("host", host)],
                "",
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "Host {host:?} is refused");
    }
    for (proto, issuer) in [
        (Some("https"), "https://127.0.0.1:3773"),
        (Some("HTTPS"), "http://127.0.0.1:3773"),
        (Some("https, http"), "http://127.0.0.1:3773"),
        (Some("http"), "http://127.0.0.1:3773"),
        (None, "http://127.0.0.1:3773"),
    ] {
        let headers: Vec<(&str, &str)> = proto
            .map(|proto| ("x-forwarded-proto", proto))
            .into_iter()
            .collect();
        let (status, _, metadata) = h
            .raw(
                "GET",
                "/.well-known/oauth-authorization-server",
                &headers,
                "",
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(metadata["issuer"], issuer, "X-Forwarded-Proto {proto:?}");
    }
}

/// P2-1: an IPv6 loopback redirect registers and matches on any port.
#[tokio::test]
async fn p2_1_ipv6_loopback_redirects_are_accepted() {
    let h = harness();
    let client_id = h.register(&["http://[::1]:4000/cb"]).await;
    let challenge = challenge_for("p2-1-verifier-0123456789-abcdefghijklmnopqrstuvwxyz");
    let authorization = authorization_for(&client_id, "http://[::1]:5000/cb", &challenge);
    let (status, _, _) = h
        .http(
            "GET",
            &format!("/oauth/mcp/authorize?{}", authorize_query(&authorization)),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FOUND);
    for refused in ["http://[::2]:4000/cb", "http://[::ffff:7f00:1]:4000/cb"] {
        let (status, _, _) = h
            .http(
                "POST",
                "/oauth/mcp/register",
                None,
                Some(json!({ "redirect_uris": [refused] })),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused} is not loopback");
    }
}

/// P2-2: JSON routes answer `200 {redirectTo}`; deny and pairing codes need no session; error pages
/// carry CSP, frame and sniffing headers; the token route needs a form and keeps access levels.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one route surface reads best as one test
async fn p2_2_oauth_routes_follow_the_ts_response_shapes() {
    let h = harness();
    let redirect = "http://127.0.0.1:4000/cb";
    let client_id = h.register(&[redirect]).await;
    let verifier = "p2-2-verifier-0123456789-abcdefghijklmnopqrstuvwxyz";
    let authorization = authorization_for(&client_id, redirect, &challenge_for(verifier));
    let mut bad = authorization.clone();
    bad["response_type"] = json!("token");
    for route in ["/oauth/mcp/approval", "/oauth/mcp/decision"] {
        let body = if route.ends_with("approval") {
            bad.clone()
        } else {
            json!({ "authorization": bad, "decision": { "_tag": "deny" } })
        };
        let (status, headers, value) = h.http("POST", route, None, Some(body)).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{route} forwards the error as JSON: {value}"
        );
        assert!(headers.get("location").is_none(), "{route} is not a 302");
        let to = value["redirectTo"].as_str().expect("redirectTo");
        assert!(to.starts_with(redirect) && to.contains("error=unsupported_response_type"));
    }

    let (status, _, denied) = h
        .http(
            "POST",
            "/oauth/mcp/decision",
            None,
            Some(json!({ "authorization": authorization, "decision": { "_tag": "deny" } })),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an anonymous deny is allowed: {denied}"
    );
    assert!(
        denied["redirectTo"]
            .as_str()
            .is_some_and(|to| to.contains("error=access_denied"))
    );
    let (status, _, pairing) = h
        .http(
            "POST",
            "/oauth/mcp/decision",
            None,
            Some(json!({ "authorization": authorization, "decision": {
                "_tag": "pairing-code", "access": "read-only", "code": "READ-ABCDEFGHJKMN"
            } })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{pairing}");
    assert_eq!(
        pairing["_tag"], "AuthMcpApprovalError",
        "no credential error: {pairing}"
    );

    let (status, headers, _) = h
        .http("GET", "/oauth/mcp/authorize?client_id=unknown", None, None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        header(&headers, "content-security-policy"),
        Some("default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'")
    );
    assert_eq!(header(&headers, "x-frame-options"), Some("DENY"));
    assert_eq!(header(&headers, "x-content-type-options"), Some("nosniff"));
    assert_eq!(header(&headers, "referrer-policy"), Some("no-referrer"));

    let (status, _, body) = h
        .http(
            "POST",
            "/oauth/mcp/token",
            None,
            Some(json!({ "grant_type": "authorization_code" })),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a JSON token request is refused"
    );
    assert_eq!(body["error"], "invalid_request");

    let owner = h.token("owner", &APPROVER);
    for (access, scope) in [
        ("auto", "orchestration:read orchestration:operate"),
        (
            "full-access",
            "orchestration:read orchestration:operate settings:write source-control:write",
        ),
    ] {
        let (_, _, approval) = h
            .http(
                "POST",
                "/oauth/mcp/approval",
                Some(&owner),
                Some(authorization.clone()),
            )
            .await;
        let (status, _, decision) = h
            .http(
                "POST",
                "/oauth/mcp/decision",
                Some(&owner),
                Some(json!({ "authorization": authorization, "decision": {
                    "_tag": "browser-session", "access": access, "csrfToken": approval["csrfToken"]
                } })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{access}: {decision}");
        let to = url::Url::parse(decision["redirectTo"].as_str().expect("to")).expect("url");
        let code = to
            .query_pairs()
            .find(|(k, _)| k == "code")
            .map(|(_, v)| v.into_owned())
            .expect("code");
        let (status, _, token) = h
            .form(
                "/oauth/mcp/token",
                &[
                    ("grant_type", "authorization_code"),
                    ("code", code.as_str()),
                    ("redirect_uri", redirect),
                    ("client_id", client_id.as_str()),
                    ("code_verifier", verifier),
                ],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{access}: {token}");
        assert_eq!(token["scope"], scope, "{access} keeps its access level");
    }
}

/// P2-3: URLs are parsed, so bracket tricks and Unicode controls are refused, hosts are hosts,
/// and preview tabs accept `[::1]:<port>`.
#[tokio::test]
async fn p2_3_urls_are_parsed_not_prefix_matched() {
    let h = harness();
    let token = h.token("mcp-client", &OPERATE);
    let session = h.mcp_session(&token).await;
    for hostile in [
        "http://[::1]evil.example/pr/1",
        "http://[::1].evil.example/pr/1",
        "http://localhost.evil.example/pr/1",
        "https://github.com/o/r/pull/1\u{85}",
        "https://github.com/o/r\u{2028}/pull/1",
        "https://github.com/o/r\u{a0}/pull/1",
    ] {
        let result = h
            .call_tool(
                &token,
                &session,
                "link_pull_request",
                json!({ "url": hostile }),
            )
            .await;
        assert!(is_refused(&result), "{hostile:?} is refused");
    }
    let linked = h
        .call_tool(
            &token,
            &session,
            "link_pull_request",
            json!({ "threadId": THREAD, "url": "https://github.com/o/r/pull/7" }),
        )
        .await;
    assert!(!is_refused(&linked), "{}", error_text(&linked));
    assert_eq!(
        linked["structuredContent"]["host"], "github.com",
        "the host is only the host"
    );
    assert_eq!(linked["structuredContent"]["number"], 7);

    let opened = h
        .call_tool(
            &token,
            &session,
            "preview_open",
            json!({ "url": "[::1]:5173" }),
        )
        .await;
    assert!(!is_refused(&opened), "{}", error_text(&opened));
    assert_eq!(opened["structuredContent"]["url"], "http://[::1]:5173");
    for hostile in [
        "http://:80/",
        "[::1]evil.example",
        "https://t3.dev/a\u{85}b",
    ] {
        let result = h
            .call_tool(&token, &session, "preview_open", json!({ "url": hostile }))
            .await;
        assert!(is_refused(&result), "preview_open refuses {hostile:?}");
    }
}

/// P2-5: cloud keys persist as `0600` files that a symlink cannot redirect; the provider check
/// never runs before the credential; transcription takes raw audio; prepare/unload take no body;
/// and Connect refuses internal, multicast and reserved relay addresses.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one route surface reads best as one test
async fn p2_5_voice_and_connect_routes_are_hardened() {
    let mut h = harness();
    let owner = h.token("owner", &ALL_SCOPES);
    let secret = "sk-wave4f-persisted-0123456789";
    let (status, _, _) = h
        .http(
            "POST",
            "/api/voice/cloud/openai/key",
            Some(&owner),
            Some(json!({ "key": secret })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let key_file = h.secrets_dir().join("cloud-speech-openai.bin");
    assert_eq!(
        std::fs::read_to_string(&key_file).expect("persisted"),
        secret
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&key_file)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the key file is owner-only");
        let outside = h
            .secrets_dir()
            .parent()
            .expect("state dir")
            .join("outside.txt");
        std::fs::write(&outside, "untouched").expect("outside");
        std::os::unix::fs::symlink(&outside, h.secrets_dir().join("cloud-speech-xai.bin"))
            .expect("symlink");
        let (status, _, _) = h
            .http(
                "POST",
                "/api/voice/cloud/xai/key",
                Some(&owner),
                Some(json!({ "key": "x-1" })),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(
            std::fs::read_to_string(&outside).expect("outside"),
            "untouched",
            "the symlink target is never written"
        );
        assert!(
            !std::fs::symlink_metadata(h.secrets_dir().join("cloud-speech-xai.bin"))
                .expect("meta")
                .file_type()
                .is_symlink(),
            "the symlink was replaced, not followed"
        );
    }
    h.restart();
    let (_, _, keys) = h
        .http("GET", "/api/voice/cloud/keys", Some(&owner), None)
        .await;
    assert_eq!(keys["openai"], true, "the key survives a restart: {keys}");
    let (status, _, _) = h
        .http(
            "POST",
            "/api/voice/cloud/openai/key",
            Some(&owner),
            Some(json!({ "key": null })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!key_file.exists(), "clearing the key removes the file");

    let (status, _, _) = h
        .raw(
            "POST",
            "/api/voice/cloud/not-a-provider/transcribe",
            &[("content-type", "application/octet-stream")],
            "pcm",
        )
        .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "no provider oracle before auth"
    );

    let bearer = format!("Bearer {owner}");
    for path in [
        "/api/voice/transcribe",
        "/api/voice/cloud/openai/transcribe",
    ] {
        let (status, _, body) = h
            .raw(
                "POST",
                path,
                &[
                    ("authorization", &bearer),
                    ("content-type", "application/octet-stream"),
                ],
                "\u{0}\u{1}raw-pcm",
            )
            .await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{path} takes raw audio: {body}"
        );
        let (status, _, _) = h
            .raw(
                "POST",
                path,
                &[("authorization", &bearer), ("content-type", "text/plain")],
                "x",
            )
            .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{path} refuses other bodies"
        );
    }
    for path in ["/api/voice/models/prepare", "/api/voice/models/unload"] {
        let (status, _, body) = h.raw("POST", path, &[("authorization", &bearer)], "").await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{path} takes no body: {body}"
        );
    }

    let relay = h.token(
        "owner",
        &[
            AuthEnvironmentScope::RelayConfigure,
            AuthEnvironmentScope::RelayWrite,
            AuthEnvironmentScope::RelayRead,
        ],
    );
    let proof = |relay_issuer: &str, origin: &str| {
        json!({
            "challenge": "c",
            "relayIssuer": relay_issuer,
            "endpoint": {},
            "origin": origin,
        })
    };
    for (relay_issuer, origin) in [
        ("https://127.0.0.1", "https://env.example"),
        ("https://relay.t3.codes", "https://[::127.0.0.1]"),
        ("http://relay.t3.codes", "https://env.example"),
        ("https://relay.t3.codes", "javascript:alert(1)"),
    ] {
        let (status, _, _) = h
            .http(
                "POST",
                "/api/connect/link-proof",
                Some(&relay),
                Some(proof(relay_issuer, origin)),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{relay_issuer} / {origin}");
    }
    let (status, _, _) = h
        .http(
            "POST",
            "/api/connect/link-proof",
            Some(&relay),
            Some(proof("https://relay.t3.codes", "https://env.example")),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "a public proof reaches the relay"
    );
    for relay_url in [
        "https://[::127.0.0.1]/",
        "https://[::ffff:10.0.0.1]/",
        "https://[64:ff9b::a00:1]/",
        "https://224.0.0.1/",
        "https://239.255.255.250/",
        "https://[ff02::1]/",
        "https://198.18.0.1/",
        "https://198.19.255.255/",
        "https://240.0.0.1/",
        "https://255.255.255.255/",
        "https://0.1.2.3/",
    ] {
        let (status, _, _) = h
            .http(
                "POST",
                "/api/connect/relay-config",
                Some(&relay),
                Some(json!({
                    "relayUrl": relay_url,
                    "cloudUserId": "u",
                    "environmentCredential": "c",
                    "cloudMintPublicKey": "k",
                })),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{relay_url} is refused");
    }
}
