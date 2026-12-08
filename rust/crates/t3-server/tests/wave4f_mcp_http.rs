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

fn harness() -> Harness {
    let home = tempfile::tempdir().expect("tempdir");
    let paths = t3_server::bootstrap::derive_server_paths(home.path());
    std::fs::create_dir_all(&paths.state_dir).expect("state dir");
    let mut conn = rusqlite::Connection::open(&paths.db_path).expect("open db");
    t3_sqlite::migrations::run_all(&mut conn).expect("migrate");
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
        web_dist: None,
    });
    let rpc = RpcState {
        auth: Arc::clone(&auth),
        router: Arc::new(rpc_router(&ctx)),
    };
    Harness {
        _home: home,
        app: t3_server::http::app(ctx, rpc),
        auth,
    }
}

impl Harness {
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

fn writes(tools: &[Value]) -> Vec<String> {
    const CORE: [&str; 4] = [
        "orchestrator_capabilities",
        "t3_project_list",
        "t3_thread_list",
        "t3_thread_read",
    ];
    tools
        .iter()
        .filter(|tool| tool["annotations"]["readOnlyHint"] != json!(true))
        .filter_map(|tool| tool["name"].as_str())
        .filter(|name| !CORE.contains(name))
        .map(str::to_owned)
        .collect()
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
        ("send_to_user", json!({"message": "hello"})),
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
    for (name, arguments) in [
        ("html_preview", json!({ "path": "../../etc/passwd.html" })),
        (
            "t3_attachment_prepare_upload",
            json!({ "fileName": "../escape.txt" }),
        ),
    ] {
        let result = h.call_tool(&token, &session, name, arguments).await;
        assert!(is_refused(&result), "{name} refuses a traversing path");
        checked += 1;
    }
    assert_eq!(checked, 12);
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
        .call_tool(&token, &session, "link_pull_request", json!({ "url": pr }))
        .await;
    assert!(!is_refused(&linked), "link: {}", error_text(&linked));
    let listed = h
        .call_tool(&token, &session, "list_thread_pull_requests", json!({}))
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
            json!({ "url": pr }),
        )
        .await;
    assert!(!is_refused(&unlinked), "unlink: {}", error_text(&unlinked));
    let listed = h
        .call_tool(&token, &session, "list_thread_pull_requests", json!({}))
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
        StatusCode::UNAUTHORIZED,
        "a decision needs the owner session"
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
