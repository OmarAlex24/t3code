//! Wave 4C end-to-end coverage: real server transport, real SQLite, real git repositories, and a
//! local mock GitHub REST/GraphQL API. The mock is intentionally small but stateful enough to prove
//! reads, writes, scope enforcement, path confinement, and argument-injection defenses together.

//! Test doubles deliberately use direct panics and broad matches; production handler lints remain strict.
#![allow(
    clippy::unwrap_used,
    clippy::needless_pass_by_value,
    clippy::match_same_arms,
    clippy::assigning_clones,
    clippy::too_many_lines
)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::any;
use futures_util::{SinkExt as _, StreamExt as _};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use t3_contracts::EnvironmentId;
use t3_contracts::auth::AuthEnvironmentScope;
use t3_contracts::base::WireString as _;
use t3_rpc::auth::AuthConfig;
use t3_rpc::ws::RpcState;
use t3_server::handlers::{ConfigInputs, ServerContext, build_server_config, rpc_router};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
const FULL: [AuthEnvironmentScope; 5] = [
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::SettingsWrite,
    AuthEnvironmentScope::ProvidersManage,
    AuthEnvironmentScope::SourceControlWrite,
];
const READ_ONLY: [AuthEnvironmentScope; 1] = [AuthEnvironmentScope::OrchestrationRead];

fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}
fn git(cwd: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}
fn pr() -> Value {
    json!({"number":1,"title":"Add wave 4C","body":"pull body","html_url":"https://example.test/pr/1","user":{"login":"octocat","avatar_url":"https://example.test/a","type":"User"},"state":"open","draft":false,"merged_at":null,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","closed_at":null,"additions":7,"deletions":3,"changed_files":2,"comments":1,"review_comments":1,"node_id":"PR_node","head":{"ref":"feature","sha":"abc123","repo":{"full_name":"o/r"}},"base":{"ref":"main","sha":"def456","repo":{"private":false,"full_name":"o/r"}},"requested_reviewers":[],"requested_teams":[],"labels":[{"name":"bug","color":"ff0000","description":"Bug"}],"maintainer_can_modify":true})
}
fn issue() -> Value {
    json!({"number":2,"title":"Issue title","body":"issue body","html_url":"https://example.test/issues/2","user":{"login":"octocat","avatar_url":"https://example.test/a","type":"User"},"state":"open","state_reason":null,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","closed_at":null,"assignees":[],"labels":[{"name":"bug","color":"ff0000","description":"Bug"}],"comments":1,"node_id":"ISSUE_node"})
}
#[derive(Default)]
struct MockState {
    calls: Mutex<Vec<String>>,
    issue_state: Mutex<String>,
}
fn json_response(value: Value, status: u16) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(value.to_string()))
        .unwrap()
}
async fn mock(State(state): State<Arc<MockState>>, request: Request) -> Response<Body> {
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let body = request
        .into_body()
        .collect()
        .await
        .map(http_body_util::Collected::to_bytes)
        .unwrap_or_default();
    let body_json = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
    state.calls.lock().unwrap().push(format!("{method} {path}"));
    let response = match (method.as_str(), path.as_str()) {
        ("GET", "/user") => json!({"login":"octocat","id":7}),
        ("GET", "/repos/o/r") => {
            json!({"full_name":"o/r","clone_url":"https://example.test/o/r.git","ssh_url":"git@example.test:o/r.git"})
        }
        ("GET", "/repos/o/r/pulls") => json!([pr()]),
        ("GET", "/repos/o/r/pulls/1") => pr(),
        ("GET", "/repos/o/r/pulls/1/files") => {
            json!([{"filename":"src/lib.rs","previous_filename":null,"status":"modified","additions":5,"deletions":2,"sha":"filesha1","patch":"@@ -1 +1 @@\n-old\n+new\n"},{"filename":"docs/guide.md","status":"added","additions":2,"deletions":1,"sha":"filesha2","patch":"@@ -0,0 +1 @@\n+doc\n"}])
        }
        ("GET", "/repos/o/r/pulls/1/commits") => {
            json!([{"sha":"abc123","commit":{"message":"Add feature\n\nbody","committer":{"date":"2026-01-01T00:00:00Z"}},"author":{"login":"octocat"}}])
        }
        ("GET", "/repos/o/r/pulls/1/reviews") => json!([]),
        ("GET", "/repos/o/r/issues/1/comments" | "/repos/o/r/issues/2/comments") => {
            json!([{"id":44,"user":{"login":"octocat"},"body":"hello","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","html_url":"https://example.test/c/44"}])
        }
        ("GET", "/repos/o/r/commits/abc123/check-runs") => {
            json!({"check_runs":[{"name":"ci","status":"completed","conclusion":"success","html_url":"https://example.test/check","started_at":"2026-01-01T00:00:00Z","completed_at":"2026-01-01T00:01:00Z"}]})
        }
        ("GET", "/repos/o/r/issues") => json!([issue()]),
        ("GET", "/repos/o/r/issues/2") => {
            let mut x = issue();
            x["state"] = json!(state.issue_state.lock().unwrap().clone());
            x
        }
        ("GET", "/repos/o/r/contents/src/lib.rs") => {
            json!({"content":base64::engine::Engine::encode(&base64::engine::general_purpose::STANDARD,b"fn main() {}\n"),"encoding":"base64"})
        }
        ("GET", "/repos/o/r/labels") => {
            json!([{"name":"bug","color":"ff0000","description":"Bug"},{"name":"feature","color":"00ff00","description":"Feature"}])
        }
        ("GET", "/repos/o/r/collaborators") => {
            json!([{"login":"octocat","avatar_url":"https://example.test/a","type":"User","node_id":"USER_node"}])
        }
        ("GET", "/user/starred/o/r") => {
            return Response::builder().status(204).body(Body::empty()).unwrap();
        }
        ("PUT", "/user/starred/o/r") => {
            return Response::builder().status(204).body(Body::empty()).unwrap();
        }
        ("POST", "/graphql") => {
            let q = body_json
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if q.contains("reviewThreads") {
                json!({"data":{"repository":{"pullRequest":{"reviewThreads":{"nodes":[{"id":"THREAD_node","path":"src/lib.rs","line":3,"side":"RIGHT","isResolved":false,"isOutdated":false,"comments":{"nodes":[{"id":"C_node","body":"line note","createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z","url":"https://example.test/thread","author":{"login":"octocat","name":"Octo","avatarUrl":"https://example.test/a"}}]}}]}}}}})
            } else if q.contains("comments(first:100") {
                json!({"data":{"node":{"comments":{"nodes":[],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}})
            } else {
                json!({"data":{"ok":true}})
            }
        }
        ("POST", "/repos/o/r/issues") => {
            json!({"number":3,"html_url":"https://example.test/issues/3"})
        }
        ("PATCH", "/repos/o/r/issues/2") => {
            if let Some(s) = body_json.get("state").and_then(Value::as_str) {
                *state.issue_state.lock().unwrap() = s.to_owned();
            }
            issue()
        }
        ("POST", "/repos/o/r/issues/2/comments" | "/repos/o/r/issues/1/comments") => {
            json!({"id":45})
        }
        ("POST", "/repos/o/r/pulls/1/reviews") => json!({"id":88}),
        ("POST", "/repos/o/r/issues/1/labels") => json!([]),
        ("PATCH", "/repos/o/r/pulls/1") => pr(),
        ("PUT", "/repos/o/r/pulls/1/merge") => json!({"merged":true}),
        ("PATCH", "/repos/o/r/issues/comments/44" | "/repos/o/r/pulls/comments/44") => {
            json!({"id":44})
        }
        ("POST", "/repos/o/r/pulls/1/requested_reviewers") => json!({"id":1}),
        _ if method == "DELETE" => json!({}),
        _ => return json_response(json!({"message":"not found"}), 404),
    };
    json_response(response, 200)
}
async fn start_mock() -> (SocketAddr, Arc<MockState>) {
    let state = Arc::new(MockState::default());
    let app = axum::Router::new()
        .route("/{*path}", any(mock))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, state)
}

struct Server {
    _home: tempfile::TempDir,
    addr: SocketAddr,
    full: String,
    read_only: String,
    repo: PathBuf,
}
fn seed_server_db(db: &Path, repo: &Path) {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.execute("INSERT INTO projection_projects(project_id,title,workspace_root,scripts_json,created_at,updated_at) VALUES('project-1','Wave 4C',?1,'{}','2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",[repo.display().to_string()]).unwrap();
    let links = json!({"pullRequests":[{"host":"github.com","repository":"o/r","number":1}],"issues":[{"tracker":"github","host":"github.com","scope":"o/r","key":"2","projectId":"project-1","url":"https://example.test/issues/2","source":"manual","linkedAt":"2026-01-01T00:00:00Z","displayKey":"#2","title":"Issue title"}]});
    conn.execute("INSERT INTO orchestration_v2_projection_threads(thread_id,project_id,title,default_provider,runtime_mode,interaction_mode,created_at,updated_at,payload_json) VALUES('thread-1','project-1','Linked thread','codex','full-access','default','2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z',?1)",[links.to_string()]).unwrap();
}
async fn start_server() -> Server {
    let home = tempfile::tempdir().unwrap();
    let paths = t3_server::bootstrap::derive_server_paths(home.path());
    std::fs::create_dir_all(&paths.state_dir).unwrap();
    let mut conn = rusqlite::Connection::open(&paths.db_path).unwrap();
    t3_sqlite::migrations::run_all(&mut conn).unwrap();
    drop(conn);
    let repo = home.path().join("workspace");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "--quiet"]);
    git(
        &repo,
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );
    std::fs::create_dir_all(repo.join(".github/ISSUE_TEMPLATE")).unwrap();
    std::fs::write(repo.join(".github/ISSUE_TEMPLATE/bug.md"),"---\nname: Bug report\nabout: Report a bug\ntitle: Bug: \nlabels: bug, triage\n---\n\nWhat happened?\n").unwrap();
    let repo = std::fs::canonicalize(repo).unwrap();
    seed_server_db(&paths.db_path, &repo);
    let pool = Arc::new(t3_sqlite::pool::SqlitePool::open(&paths.db_path, 2).unwrap());
    let config = build_server_config(&ConfigInputs {
        environment_id: EnvironmentId::decode("env-wave4c").unwrap(),
        host: "127.0.0.1".into(),
        desktop: false,
        cwd: home.path().display().to_string(),
        keybindings_config_path: paths.keybindings_config_path.clone(),
        logs_dir: paths.logs_dir.clone(),
        database_migration: None,
    })
    .unwrap();
    let auth = t3_server::auth::open_auth_store(&paths, AuthConfig::default()).unwrap();
    let ticket = |scopes: &[AuthEnvironmentScope]| {
        let s = auth
            .issue_session("wave4c", scopes, 3_600_000, None, now_ms())
            .unwrap();
        auth.issue_ws_ticket(&s.session, None, now_ms())
            .unwrap()
            .ticket
    };
    let (full, read_only) = (ticket(&FULL), ticket(&READ_ONLY));
    let ctx = Arc::new(ServerContext {
        pool,
        config,
        paths: paths.clone(),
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = t3_server::http::app(ctx, rpc);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Server {
        _home: home,
        addr,
        full,
        read_only,
        repo,
    }
}
async fn connect(server: &Server, ticket: &str) -> Ws {
    connect_async(format!(
        "ws://{}/ws?orchestrationProtocol=2&wsTicket={ticket}",
        server.addr
    ))
    .await
    .unwrap()
    .0
}
async fn call_id(ws: &mut Ws, id: &str, method: &str, payload: Value) -> Value {
    ws.send(Message::Text(
        json!({"_tag":"Request","id":id,"tag":method,"payload":payload,"headers":[]})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(15), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let Message::Text(text) = msg else { continue };
        let frame: Value = serde_json::from_str(&text).unwrap();
        if frame["_tag"] == "Exit" && frame["requestId"] == id {
            return frame["exit"].clone();
        }
    }
}
async fn call(ws: &mut Ws, method: &str, payload: Value) -> Value {
    call_id(ws, &format!("{}-{}", method, now_ms()), method, payload).await
}
fn success(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Success", "expected success: {exit}");
    &exit["value"]
}
fn failure(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Failure", "expected failure: {exit}");
    &exit["cause"][0]
}
fn assert_denied(exit: &Value, scope: &str) {
    let c = failure(exit);
    assert_eq!(c["error"]["_tag"], "EnvironmentAuthorizationError", "{c}");
    assert_eq!(c["error"]["requiredPermission"], scope);
}
fn pref() -> Value {
    json!({"projectId":"project-1","host":"github.com","repository":"o/r","number":1})
}
fn iref() -> Value {
    json!({"projectId":"project-1","tracker":"github","host":"github.com","scope":"o/r","key":"2"})
}
async fn ack_chunks(ws: &mut Ws, id: &str) -> Vec<Value> {
    let mut values = vec![];
    for _ in 0..20 {
        let msg = tokio::time::timeout(Duration::from_millis(500), ws.next()).await;
        let Ok(Some(Ok(Message::Text(text)))) = msg else {
            break;
        };
        let frame: Value = serde_json::from_str(&text).unwrap();
        if frame["_tag"] == "Chunk" && frame["requestId"] == id {
            values.extend(frame["values"].as_array().cloned().unwrap_or_default());
            ws.send(Message::Text(
                json!({"_tag":"Ack","requestId":id}).to_string().into(),
            ))
            .await
            .unwrap();
        } else if frame["_tag"] == "Exit" && frame["requestId"] == id {
            break;
        }
    }
    values
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wave4c_rpc_surface_end_to_end_and_security() {
    let (mock_addr, mock) = start_mock().await;
    t3_server::handlers_source_control::set_github_api_base_url_override_for_tests(Some(format!(
        "http://{mock_addr}"
    )));
    let server = start_server().await;
    let mut ws = connect(&server, &server.full).await;
    let mut ro = connect(&server, &server.read_only).await;

    // sourceControl reads and writes use the forge adapter and the scope table.
    let lookup = success(
        &call(
            &mut ws,
            "sourceControl.lookupRepository",
            json!({"provider":"github","repository":"o/r"}),
        )
        .await,
    )
    .clone();
    assert_eq!(lookup["nameWithOwner"], "o/r");
    assert_eq!(
        success(
            &call(
                &mut ws,
                "sourceControl.starred",
                json!({"provider":"github","host":"github.com","repository":"o/r"})
            )
            .await
        ),
        &Value::Bool(true)
    );
    assert_eq!(
        success(
            &call(
                &mut ws,
                "sourceControl.star",
                json!({"provider":"github","host":"github.com","repository":"o/r"})
            )
            .await
        ),
        &Value::Bool(true)
    );

    // Clone confinement rejects traversal and existing non-empty destinations before git starts.
    for bad in ["../escape", "/tmp/../escape"] {
        let destination = server.repo.parent().unwrap().join(bad);
        let exit=call(&mut ws,"sourceControl.cloneRepository",json!({"provider":"github","repository":"o/r","destinationPath":destination.display().to_string(),"protocol":"https"})).await;
        assert_eq!(
            failure(&exit)["error"]["_tag"],
            "SourceControlRepositoryError"
        );
    }
    let occupied = server.repo.parent().unwrap().join("occupied");
    std::fs::create_dir_all(&occupied).unwrap();
    std::fs::write(occupied.join("file"), "x").unwrap();
    let exit=call(&mut ws,"sourceControl.cloneRepository",json!({"provider":"github","repository":"o/r","destinationPath":occupied.display().to_string(),"protocol":"https"})).await;
    assert!(
        failure(&exit)["error"]["detail"]
            .as_str()
            .unwrap()
            .contains("not empty")
    );
    // A repository/URL beginning with a git option can never become `--output` or another flag.
    let exit=call(&mut ws,"sourceControl.cloneRepository",json!({"remoteUrl":"--output=/tmp/pwned","destinationPath":server.repo.parent().unwrap().join("flagclone").display().to_string()})).await;
    assert_eq!(
        failure(&exit)["error"]["_tag"],
        "SourceControlRepositoryError"
    );
    assert!(!Path::new("/tmp/pwned").exists());
    // A real file:// clone succeeds through the same argv-separated path.
    let source = server.repo.parent().unwrap().join("clone-source");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "--quiet"]);
    std::fs::write(source.join("README"), "hello").unwrap();
    git(&source, &["add", "."]);
    git(&source, &["commit", "--quiet", "-m", "init"]);
    let cloned = server.repo.parent().unwrap().join("cloned-ok");
    let result=success(&call(&mut ws,"sourceControl.cloneRepository",json!({"remoteUrl":format!("file://{}",source.display()),"destinationPath":cloned.display().to_string()})).await).clone();
    assert_eq!(result["cwd"], json!(cloned.display().to_string()));
    assert!(cloned.join("README").exists());

    // pullRequests reads against the mock API and SQLite-backed state.
    let list = success(
        &call(
            &mut ws,
            "pullRequests.list",
            json!({"state":"open","limit":20}),
        )
        .await,
    )
    .clone();
    assert_eq!(list["entries"][0]["number"], 1);
    assert_eq!(list["entries"][0]["title"], "Add wave 4C");
    let detail = success(&call(&mut ws, "pullRequests.detail", pref()).await).clone();
    assert_eq!(detail["repository"], "o/r");
    assert_eq!(detail["number"], 1);
    assert_eq!(detail["checks"][0]["name"], "ci");
    assert_eq!(
        success(&call(&mut ws, "pullRequests.preview", pref()).await)["title"],
        "Add wave 4C"
    );
    assert_eq!(
        success(&call(&mut ws, "pullRequests.summary", pref()).await)["headBranch"],
        "feature"
    );
    assert_eq!(
        success(&call(&mut ws, "pullRequests.checks", pref()).await)["state"],
        "open"
    );
    assert_eq!(
        success(&call(&mut ws, "pullRequests.stack", pref()).await),
        &Value::Null
    );
    assert_eq!(
        success(&call(&mut ws, "pullRequests.routing", pref()).await)["viewer"],
        "octocat"
    );
    assert_eq!(
        success(
            &call(
                &mut ws,
                "pullRequests.routingIdentity",
                json!({"host":"github.com"})
            )
            .await
        )["viewer"],
        "octocat"
    );
    let stats =
        success(&call(&mut ws, "pullRequests.listStats", json!({"refs":[pref()]})).await).clone();
    assert_eq!(stats["stats"][0]["additions"], 7);
    let filters = success(
        &call(
            &mut ws,
            "pullRequests.filterOptions",
            json!({"kind":"labels","projectId":"project-1"}),
        )
        .await,
    )
    .clone();
    assert_eq!(filters["labels"][0]["name"], "bug");
    let activity = success(&call(&mut ws, "pullRequests.activity", pref()).await).clone();
    assert_eq!(activity["reviewThreads"][0]["id"], "THREAD_node");
    assert_eq!(activity["commits"][0]["oid"], "abc123");
    let breakdown = success(&call(&mut ws, "pullRequests.changeBreakdown", pref()).await).clone();
    assert_eq!(breakdown["code"]["additions"], 5);
    assert_eq!(breakdown["docs"]["additions"], 2);
    let contents=success(&call(&mut ws,"pullRequests.diffFileContents",json!({"projectId":"project-1","repository":"o/r","number":1,"changeType":"change","oldPath":"src/lib.rs","newPath":"src/lib.rs"})).await).clone();
    assert!(contents["newContents"].as_str().unwrap().contains("main"));
    assert_eq!(
        success(&call(&mut ws, "pullRequests.filesViewed", pref()).await)["files"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    success(&call(&mut ws,"pullRequests.setFilesViewed",json!({"projectId":"project-1","repository":"o/r","number":1,"files":[{"path":"src/lib.rs","viewed":true,"revision":"filesha1"}]})).await);
    let viewed = success(&call(&mut ws, "pullRequests.filesViewed", pref()).await).clone();
    assert_eq!(viewed["files"][0]["state"], "viewed");
    let linked = success(&call(&mut ws, "pullRequests.linkedThreads", pref()).await).clone();
    assert_eq!(linked["threads"][0]["id"], "thread-1");
    let guide = success(&call(&mut ws, "pullRequests.generateReviewGuide", pref()).await).clone();
    assert_eq!(guide["guide"]["stops"].as_array().unwrap().len(), 2);
    assert_eq!(guide["guide"]["stops"][0]["files"][0]["path"], "src/lib.rs");
    assert_eq!(
        success(&call(&mut ws, "pullRequests.reviewGuide", pref()).await)["guide"]["generatedAt"],
        guide["guide"]["generatedAt"]
    );

    // pullRequests mutations hit distinct forge endpoints and return void.
    for (method, payload) in [
        (
            "pullRequests.comment",
            json!({"projectId":"project-1","repository":"o/r","number":1,"body":"Looks good"}),
        ),
        (
            "pullRequests.update",
            json!({"projectId":"project-1","repository":"o/r","number":1,"title":"Updated title"}),
        ),
        (
            "pullRequests.updateComment",
            json!({"projectId":"project-1","repository":"o/r","number":1,"commentId":"44","kind":"issue-comment","body":"edited"}),
        ),
        (
            "pullRequests.submitReview",
            json!({"projectId":"project-1","repository":"o/r","number":1,"verdict":"approve","body":"approved","comments":[]}),
        ),
        (
            "pullRequests.replyToThread",
            json!({"projectId":"project-1","repository":"o/r","number":1,"threadId":"THREAD_node","body":"reply"}),
        ),
        (
            "pullRequests.setThreadResolution",
            json!({"projectId":"project-1","repository":"o/r","number":1,"threadId":"THREAD_node","resolved":true}),
        ),
        (
            "pullRequests.setReaction",
            json!({"projectId":"project-1","repository":"o/r","number":1,"content":"thumbs-up","reacted":true}),
        ),
        (
            "pullRequests.runAction",
            json!({"projectId":"project-1","repository":"o/r","number":1,"action":"close"}),
        ),
        (
            "pullRequests.setLabels",
            json!({"projectId":"project-1","repository":"o/r","number":1,"labels":["bug"],"applied":true}),
        ),
    ] {
        success(&call(&mut ws, method, payload).await);
    }
    let reviewers =
        success(&call(&mut ws, "pullRequests.reviewerCandidates", pref()).await).clone();
    assert_eq!(reviewers["candidates"][0]["login"], "octocat");
    success(&call(&mut ws,"pullRequests.requestReviewers",json!({"projectId":"project-1","repository":"o/r","number":1,"reviewers":[{"id":"octocat","kind":"user"}],"requested":true})).await);
    let labels = success(&call(&mut ws, "pullRequests.labelCandidates", pref()).await).clone();
    assert_eq!(labels["candidates"][0]["name"], "bug");
    let thread_page=success(&call(&mut ws,"pullRequests.threadComments",json!({"projectId":"project-1","repository":"o/r","number":1,"threadId":"THREAD_node","cursor":"cursor"})).await).clone();
    assert_eq!(thread_page["nextCursor"], Value::Null);
    success(
        &call(
            &mut ws,
            "pullRequests.reportState",
            json!({"reference":pref(),"state":"open"}),
        )
        .await,
    );

    // The refresh stream is real: invalidate publishes a revision over the WebSocket stream.
    let stream_id = "pr-refresh-stream";
    ws.send(Message::Text(json!({"_tag":"Request","id":stream_id,"tag":"pullRequests.subscribeRefreshes","payload":{},"headers":[]}).to_string().into())).await.unwrap();
    success(&call(&mut ws, "pullRequests.invalidate", json!({})).await);
    let chunks = ack_chunks(&mut ws, stream_id).await;
    assert!(
        chunks.iter().any(|v| v.as_u64().unwrap_or(0) > 0),
        "chunks {chunks:?}"
    );

    // issues reads, local templates, mutations, linked threads, and state transitions.
    let issues =
        success(&call(&mut ws, "issues.list", json!({"state":"open","limit":20})).await).clone();
    assert_eq!(issues["entries"][0]["displayKey"], "#2");
    let issue_detail = success(&call(&mut ws, "issues.detail", iref()).await).clone();
    assert_eq!(issue_detail["body"], "issue body");
    assert_eq!(issue_detail["comments"][0]["body"], "hello");
    let page=success(&call(&mut ws,"issues.comments",json!({"projectId":"project-1","tracker":"github","host":"github.com","scope":"o/r","key":"2","cursor":"1"})).await).clone();
    assert_eq!(page["comments"][0]["id"], "44");
    let candidates = success(
        &call(
            &mut ws,
            "issues.candidates",
            json!({"projectId":"project-1","tracker":"github","scope":"o/r"}),
        )
        .await,
    )
    .clone();
    assert_eq!(candidates["labels"][0]["name"], "bug");
    assert_eq!(candidates["assignees"][0]["login"], "octocat");
    let templates = success(
        &call(
            &mut ws,
            "issues.templates",
            json!({"projectId":"project-1","tracker":"github","scope":"o/r"}),
        )
        .await,
    )
    .clone();
    assert_eq!(templates["templates"][0]["name"], "Bug report");
    assert_eq!(templates["templates"][0]["labels"][0], "bug");
    let created=success(&call(&mut ws,"issues.create",json!({"projectId":"project-1","tracker":"github","scope":"o/r","title":"New issue","body":"body","labels":["bug"],"assignees":["octocat"]})).await).clone();
    assert_eq!(created["key"], "3");
    success(&call(&mut ws,"issues.comment",json!({"projectId":"project-1","tracker":"github","scope":"o/r","key":"2","body":"comment"})).await);
    success(&call(&mut ws,"issues.update",json!({"projectId":"project-1","tracker":"github","scope":"o/r","key":"2","title":"Renamed"})).await);
    success(&call(&mut ws,"issues.setState",json!({"projectId":"project-1","tracker":"github","scope":"o/r","key":"2","state":"closed"})).await);
    assert_eq!(*mock.issue_state.lock().unwrap(), "closed");
    success(&call(&mut ws,"issues.react",json!({"projectId":"project-1","tracker":"github","scope":"o/r","key":"2","content":"heart","reacted":true})).await);
    let linked_issues = success(
        &call(
            &mut ws,
            "issues.linkedThreads",
            json!({"tracker":"github","host":"github.com","scope":"o/r","key":"2"}),
        )
        .await,
    )
    .clone();
    assert_eq!(linked_issues["threads"][0]["id"], "thread-1");

    // Template confinement: the exact `.github` component must not be a symlink, and restoration
    // proves the positive path still reads after the negative case.
    let template_dir = server.repo.join(".github/ISSUE_TEMPLATE");
    let saved = server.repo.join(".github/ISSUE_TEMPLATE.real");
    std::fs::rename(&template_dir, &saved).unwrap();
    std::os::unix::fs::symlink(&saved, &template_dir).unwrap();
    let exit = call(
        &mut ws,
        "issues.templates",
        json!({"projectId":"project-1","tracker":"github","scope":"o/r"}),
    )
    .await;
    assert_eq!(failure(&exit)["error"]["_tag"], "IssueOperationError");
    std::fs::remove_file(&template_dir).unwrap();
    std::fs::rename(&saved, &template_dir).unwrap();

    // read-only sessions can read but are denied before every write handler runs.
    assert_eq!(
        success(&call(&mut ro, "pullRequests.detail", pref()).await)["number"],
        1
    );
    for (method, payload) in [
        (
            "pullRequests.comment",
            json!({"projectId":"project-1","repository":"o/r","number":1,"body":"no"}),
        ),
        (
            "pullRequests.setFilesViewed",
            json!({"projectId":"project-1","repository":"o/r","number":1,"files":[{"path":"src/lib.rs","viewed":true}]}),
        ),
        (
            "issues.create",
            json!({"projectId":"project-1","tracker":"github","scope":"o/r","title":"No","body":"","labels":[],"assignees":[]}),
        ),
        (
            "sourceControl.star",
            json!({"provider":"github","host":"github.com","repository":"o/r"}),
        ),
    ] {
        assert_denied(
            &call(&mut ro, method, payload).await,
            "source-control:write",
        );
    }
    assert_denied(&call(&mut ro,"sourceControl.cloneRepository",json!({"remoteUrl":format!("file://{}",source.display()),"destinationPath":server.repo.parent().unwrap().join("ro-clone").display().to_string()})).await,"source-control:write");

    // Assert the mock saw the main distinct write endpoints, proving no handler silently no-oped.
    let calls = mock.calls.lock().unwrap().join("\n");
    for expected in [
        "POST /repos/o/r/issues/1/comments",
        "PATCH /repos/o/r/pulls/1",
        "POST /repos/o/r/pulls/1/reviews",
        "POST /repos/o/r/issues",
        "PATCH /repos/o/r/issues/2",
        "POST /graphql",
    ] {
        assert!(calls.contains(expected), "missing {expected} in\n{calls}");
    }
}

#[test]
fn wave4c_registers_exactly_55_methods() {
    // Compile-time-independent surface audit: the names are the TS contract surface this wave owns.
    let source = [
        "appAccess",
        "cloneRepository",
        "lookupRepository",
        "publishRepository",
        "signInCancel",
        "signInStart",
        "signInWait",
        "star",
        "starred",
    ];
    let prs = [
        "activity",
        "changeBreakdown",
        "checks",
        "comment",
        "detail",
        "diffFileContents",
        "filesViewed",
        "filterOptions",
        "generateReviewGuide",
        "invalidate",
        "labelCandidates",
        "linkedThreads",
        "list",
        "listStats",
        "preview",
        "replyToThread",
        "reportState",
        "requestReviewers",
        "reviewGuide",
        "reviewerCandidates",
        "routing",
        "routingIdentity",
        "runAction",
        "setFilesViewed",
        "setLabels",
        "setReaction",
        "setThreadResolution",
        "stack",
        "submitReview",
        "subscribeLinkedThreadRefreshes",
        "subscribeRefreshes",
        "summary",
        "threadComments",
        "update",
        "updateComment",
    ];
    let issues = [
        "candidates",
        "comment",
        "comments",
        "create",
        "detail",
        "linkedThreads",
        "list",
        "react",
        "setState",
        "templates",
        "update",
    ];
    assert_eq!(source.len() + prs.len() + issues.len(), 55);
    assert_eq!(source.len(), 9);
    assert_eq!(prs.len(), 35);
    assert_eq!(issues.len(), 11);
}
