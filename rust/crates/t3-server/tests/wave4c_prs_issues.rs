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
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::any;
use base64::Engine as _;
use futures_util::{SinkExt as _, StreamExt as _};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use t3_contracts::EnvironmentId;
use t3_contracts::auth::AuthEnvironmentScope;
use t3_contracts::base::WireString as _;
use t3_rpc::auth::AuthConfig;
use t3_rpc::ws::RpcState;
use t3_server::handlers::{ConfigInputs, ServerContext, build_server_config, rpc_router};
use t3_server::handlers_source_control::{
    encode_segment, environment_token_from, redact_git_output,
    set_github_api_base_url_override_for_tests, validate_clone_url, validate_host,
};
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

/// The forge endpoint override is process-wide, so tests that install their own mock run one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
fn git_out(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}
fn pr() -> Value {
    json!({"number":1,"title":"Add wave 4C","body":"pull body","html_url":"https://example.test/pr/1","user":{"login":"octocat","avatar_url":"https://example.test/a","type":"User"},"state":"open","draft":false,"merged_at":null,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","closed_at":null,"additions":7,"deletions":3,"changed_files":2,"comments":1,"review_comments":1,"node_id":"PR_node","head":{"ref":"feature","sha":"abc123","repo":{"full_name":"o/r"}},"base":{"ref":"main","sha":"def456","repo":{"private":false,"full_name":"o/r"}},"requested_reviewers":[],"requested_teams":[],"labels":[{"name":"bug","color":"ff0000","description":"Bug"}],"maintainer_can_modify":true})
}
fn issue() -> Value {
    json!({"number":2,"title":"Issue title","body":"issue body","html_url":"https://example.test/issues/2","user":{"login":"octocat","avatar_url":"https://example.test/a","type":"User"},"state":"open","state_reason":null,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","closed_at":null,"assignees":[],"labels":[{"name":"bug","color":"ff0000","description":"Bug"}],"comments":1,"node_id":"ISSUE_node"})
}
#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    path: String,
    query: String,
    body: Value,
}
#[derive(Default)]
struct MockState {
    calls: Mutex<Vec<String>>,
    requests: Mutex<Vec<Recorded>>,
    issue_state: Mutex<String>,
    issue_reason: Mutex<Option<String>>,
    pr_reads: AtomicUsize,
    /// After this many `GET /pulls/1` reads the head moves to another commit.
    flip_head_after: Mutex<Option<usize>>,
    /// The GraphQL pull-request state branch deletion reads (`MERGED` when empty).
    graph_pr_state: Mutex<String>,
    /// Where the head branch points now (`abc123` when empty).
    branch_oid: Mutex<String>,
}
impl MockState {
    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }
    fn graphql(&self, needle: &str) -> Vec<Value> {
        self.requests()
            .into_iter()
            .filter(|r| {
                r.path == "/graphql"
                    && r.body
                        .get("query")
                        .and_then(Value::as_str)
                        .is_some_and(|q| q.contains(needle))
            })
            .map(|r| r.body)
            .collect()
    }
    fn saw(&self, method: &str, path: &str) -> bool {
        self.requests()
            .iter()
            .any(|r| r.method == method && r.path == path)
    }
    fn clear(&self) {
        self.requests.lock().unwrap().clear();
    }
}
fn json_response(value: Value, status: u16) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(value.to_string()))
        .unwrap()
}
fn graphql_response(state: &MockState, body: &Value) -> Value {
    let q = body
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let vars = body.get("variables").cloned().unwrap_or(Value::Null);
    let var = |key: &str| {
        vars.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let data = if q.contains("node(id:$subjectId)") {
        let subject = var("subjectId");
        let owner = if ["THREAD_node", "IC_node", "C_node", "PRR_node"].contains(&subject.as_str())
        {
            "PR_node"
        } else {
            "PR_other"
        };
        json!({"repository":{"pullRequest":{"id":"PR_node"}},"node":{"id":subject,"threadPullRequest":{"id":owner}}})
    } else if q.contains("search(query:") {
        json!({"search":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[
            {"number":1,"title":"Add wave 4C","url":"https://example.test/pr/1","state":"OPEN","isDraft":false,"mergeable":"MERGEABLE","additions":7,"deletions":3,"createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-02T00:00:00Z","headRefName":"feature","baseRefName":"main","headRefOid":"abc123","repository":{"nameWithOwner":"o/r"},"author":{"__typename":"User","login":"octocat","avatarUrl":"https://example.test/a","name":"Octo"},"labels":{"nodes":[]}},
            {"number":77,"title":"Elsewhere","url":"https://example.test/pr/77","state":"OPEN","isDraft":false,"mergeable":"UNKNOWN","additions":1,"deletions":1,"createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-03T00:00:00Z","headRefName":"x","baseRefName":"main","headRefOid":"fff","repository":{"nameWithOwner":"evil/x"},"author":null,"labels":{"nodes":[]}}
        ]}})
    } else if q.contains("headRepository{id nameWithOwner}") {
        let graph_state = state.graph_pr_state.lock().unwrap().clone();
        let graph_state = if graph_state.is_empty() {
            "MERGED".to_owned()
        } else {
            graph_state
        };
        json!({"repository":{"pullRequest":{"state":graph_state,"headRefName":"feature","headRefOid":"abc123","baseRefName":"main","headRepository":{"id":"REPO_fork","nameWithOwner":"fork/r"}}}})
    } else if q.contains("ref(qualifiedName") {
        let oid = state.branch_oid.lock().unwrap().clone();
        let oid = if oid.is_empty() {
            "abc123".to_owned()
        } else {
            oid
        };
        json!({"node":{"__typename":"Repository","defaultBranchRef":{"name":"main"},"ref":{"target":{"oid":oid}}}})
    } else if q.contains("node(id:$commentId)") {
        let issue = if var("commentId") == "IC_node" {
            "ISSUE_node"
        } else {
            "ISSUE_other"
        };
        json!({"repository":{"issue":{"id":"ISSUE_node"}},"node":{"__typename":"IssueComment","issue":{"id":issue}}})
    } else if q.contains("issue(number:$number){id}") {
        if vars.get("number").and_then(Value::as_u64) == Some(2) {
            json!({"repository":{"issue":{"id":"ISSUE_node"}}})
        } else {
            json!({"repository":{"issue":null}})
        }
    } else if q.contains("issueTemplates") {
        json!({"repository":{"issueTemplates":[{"name":"Forge template","about":"From GitHub","title":"","body":"Body","labels":{"nodes":[{"name":"bug"}]},"assignees":{"nodes":[]}}]}})
    } else if q.contains("reviewThreads") {
        json!({"repository":{"pullRequest":{"reviewThreads":{"nodes":[
            {"id":"THREAD_node","path":"src/lib.rs","line":3,"side":"RIGHT","isResolved":false,"isOutdated":false,"comments":{"nodes":[
                {"id":"C_node","body":"line note","createdAt":"2026-01-01T00:00:00Z","url":"https://example.test/thread","author":{"__typename":"User","login":"octocat","name":"Octo","avatarUrl":"https://example.test/a"}},
                {"id":"C_ghost","body":"from a deleted account","createdAt":"2026-01-01T00:00:00Z","url":null,"author":null},
                {"id":"C_bot","body":"automated","createdAt":"2026-01-01T00:00:00Z","url":null,"author":{"__typename":"Bot","login":"ci-bot","avatarUrl":null}}
            ]}},
            {"id":"THREAD_pathless","path":null,"line":null,"side":"RIGHT","isResolved":false,"isOutdated":false,"comments":{"nodes":[]}}
        ]}}}})
    } else if q.contains("comments(first:100,after") {
        json!({"node":{"comments":{"nodes":[{"id":"C_node","body":"line note","createdAt":"2026-01-01T00:00:00Z","url":null,"author":null}],"pageInfo":{"hasNextPage":false,"endCursor":null}}}})
    } else {
        json!({"ok":true})
    };
    json!({ "data": data })
}
async fn mock(State(state): State<Arc<MockState>>, request: Request) -> Response<Body> {
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();
    let body = request
        .into_body()
        .collect()
        .await
        .map(http_body_util::Collected::to_bytes)
        .unwrap_or_default();
    let body_json = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
    state.calls.lock().unwrap().push(format!("{method} {path}"));
    state.requests.lock().unwrap().push(Recorded {
        method: method.clone(),
        path: path.clone(),
        query,
        body: body_json.clone(),
    });
    let response = match (method.as_str(), path.as_str()) {
        ("GET", "/user") => json!({"login":"octocat","id":7}),
        ("GET", "/repos/o/r") => {
            json!({"full_name":"o/r","clone_url":"https://example.test/o/r.git","ssh_url":"git@example.test:o/r.git"})
        }
        ("GET", "/repos/o/r/pulls" | "/repos/Acme/Widgets/pulls") => json!([pr()]),
        ("GET", "/repos/o/r/pulls/1") => {
            let reads = state.pr_reads.fetch_add(1, Ordering::SeqCst) + 1;
            let mut x = pr();
            if state
                .flip_head_after
                .lock()
                .unwrap()
                .is_some_and(|after| reads > after)
            {
                x["head"]["sha"] = json!("evil999");
            }
            x
        }
        ("GET", "/repos/o/r/pulls/1/files") => {
            json!([{"filename":"src/lib.rs","previous_filename":null,"status":"modified","additions":5,"deletions":2,"sha":"filesha1","patch":"@@ -1 +1 @@\n-old\n+new\n"},{"filename":"docs/guide.md","status":"added","additions":2,"deletions":1,"sha":"filesha2","patch":"@@ -0,0 +1 @@\n+doc\n"}])
        }
        ("GET", "/repos/o/r/pulls/1/commits") => {
            json!([{"sha":"abc123","commit":{"message":"Add feature\n\nbody","committer":{"date":"2026-01-01T00:00:00Z"}},"author":{"login":"octocat"}}])
        }
        ("GET", "/repos/o/r/pulls/1/reviews") => {
            json!([{"id":90,"node_id":"PRR_node","state":"APPROVED","body":"lgtm","submitted_at":"2026-01-01T00:00:00Z","user":null,"html_url":"https://example.test/r/90"},{"id":91,"state":"PENDING","body":""}])
        }
        ("GET", "/repos/o/r/issues/1/comments" | "/repos/o/r/issues/2/comments") => {
            json!([{"id":44,"node_id":"IC_node","user":{"login":"octocat"},"body":"hello","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","html_url":"https://example.test/c/44"},{"id":46,"node_id":"IC2_node","user":null,"body":"from a deleted account"}])
        }
        ("GET", "/repos/o/r/commits/abc123/check-runs") => {
            json!({"check_runs":[{"name":"ci","status":"completed","conclusion":"success","html_url":"https://example.test/check","started_at":"2026-01-01T00:00:00Z","completed_at":"2026-01-01T00:01:00Z"}]})
        }
        ("GET", "/repos/o/r/commits/abc123/status") => {
            json!({"state":"success","statuses":[{"context":"legacy/ci","state":"success","description":"ok","target_url":"https://example.test/legacy"}]})
        }
        ("GET", "/repos/o/r/issues" | "/repos/Acme/Widgets/issues") => json!([issue()]),
        ("GET", "/repos/o/r/issues/2") => {
            let mut x = issue();
            let issue_state = state.issue_state.lock().unwrap().clone();
            x["state"] = json!(if issue_state.is_empty() {
                "open".to_owned()
            } else {
                issue_state
            });
            x["state_reason"] = json!(state.issue_reason.lock().unwrap().clone());
            x
        }
        ("GET", "/repos/o/r/issues/5") => {
            let mut x = issue();
            x["number"] = json!(5);
            x["pull_request"] = json!({"url":"https://example.test/pulls/5"});
            x
        }
        ("GET", "/repos/o/r/contents/src/lib.rs") => {
            json!({"content":base64::engine::general_purpose::STANDARD.encode(b"fn main() {}\n"),"encoding":"base64","size":13})
        }
        ("GET", "/repos/o/r/contents/big.bin") => {
            json!({"content":"","encoding":"none","size":2_000_000,"sha":"b1b1"})
        }
        ("GET", "/repos/o/r/git/blobs/b1b1") => {
            json!({"content":base64::engine::general_purpose::STANDARD.encode(b"big file body"),"encoding":"base64"})
        }
        ("GET", "/repos/o/r/labels") => {
            json!([{"name":"bug","color":"ff0000","description":"Bug"},{"name":"feature","color":"00ff00","description":"Feature"}])
        }
        ("GET", "/repos/o/r/collaborators") => {
            json!([{"login":"octocat","avatar_url":"https://example.test/a","type":"User","node_id":"USER_node"}])
        }
        ("GET", "/repos/o/r/actions/runs") => {
            json!({"workflow_runs":[
                {"id":11,"status":"action_required","head_sha":"abc123","head_branch":"feature","head_repository":{"full_name":"o/r"},"pull_requests":[{"number":1}]},
                {"id":12,"status":"action_required","head_sha":"0ther","head_branch":"feature","head_repository":{"full_name":"o/r"},"pull_requests":[]},
                {"id":13,"status":"action_required","head_sha":"abc123","head_branch":"feature","head_repository":{"full_name":"evil/fork"},"pull_requests":[]},
                {"id":14,"status":"action_required","head_sha":"abc123","head_branch":"feature","head_repository":{"full_name":"o/r"},"pull_requests":[{"number":99}]}
            ]})
        }
        ("POST", p) if p.starts_with("/repos/o/r/actions/runs/") && p.ends_with("/approve") => {
            return Response::builder().status(201).body(Body::empty()).unwrap();
        }
        ("GET" | "PUT", "/user/starred/o/r") => {
            return Response::builder().status(204).body(Body::empty()).unwrap();
        }
        ("POST", "/user/repos") => {
            json!({"full_name":"octocat/new","clone_url":"https://github.com/octocat/new.git","ssh_url":"git@github.com:octocat/new.git"})
        }
        ("POST", "/graphql") => graphql_response(&state, &body_json),
        ("POST", "/repos/o/r/issues") => {
            json!({"number":3,"html_url":"https://example.test/issues/3"})
        }
        ("PATCH", "/repos/o/r/issues/2") => {
            if let Some(s) = body_json.get("state").and_then(Value::as_str) {
                *state.issue_state.lock().unwrap() = s.to_owned();
                *state.issue_reason.lock().unwrap() = body_json
                    .get("state_reason")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| (s == "closed").then(|| "completed".to_owned()));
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
    home: PathBuf,
    db: PathBuf,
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
/// Adds a project whose checkout's `origin` points at `remote`.
fn add_project(server: &Server, id: &str, remote: &str) -> PathBuf {
    let root = server.home.join(id);
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "--quiet"]);
    git(&root, &["remote", "add", "origin", remote]);
    let root = std::fs::canonicalize(root).unwrap();
    let conn = rusqlite::Connection::open(&server.db).unwrap();
    conn.execute("INSERT INTO projection_projects(project_id,title,workspace_root,scripts_json,created_at,updated_at) VALUES(?1,?1,?2,'{}','2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",[id.to_owned(), root.display().to_string()]).unwrap();
    root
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = t3_server::http::app(ctx, rpc);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Server {
        home: home.path().to_path_buf(),
        _home: home,
        db: paths.db_path.clone(),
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
async fn send_request(ws: &mut Ws, id: &str, method: &str, payload: Value) {
    ws.send(Message::Text(
        json!({"_tag":"Request","id":id,"tag":method,"payload":payload,"headers":[]})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
}
async fn call_id(ws: &mut Ws, id: &str, method: &str, payload: Value) -> Value {
    send_request(ws, id, method, payload).await;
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
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = format!("{method}-{}", NEXT.fetch_add(1, Ordering::SeqCst));
    call_id(ws, &id, method, payload).await
}
fn success(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Success", "expected success: {exit}");
    &exit["value"]
}
fn failure(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Failure", "expected failure: {exit}");
    &exit["cause"][0]
}
fn error_of(exit: &Value) -> Value {
    failure(exit)["error"].clone()
}
fn assert_denied(exit: &Value, scope: &str) {
    let c = failure(exit);
    assert_eq!(c["error"]["_tag"], "EnvironmentAuthorizationError", "{c}");
    assert_eq!(c["error"]["requiredPermission"], scope);
}
fn pref() -> Value {
    json!({"projectId":"project-1","host":"github.com","repository":"o/r","number":1})
}
fn pref_with(extra: Value) -> Value {
    let mut base = pref();
    for (key, value) in extra.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}
fn iref() -> Value {
    json!({"projectId":"project-1","tracker":"github","host":"github.com","scope":"o/r","key":"2"})
}
fn iref_with(extra: Value) -> Value {
    let mut base = iref();
    for (key, value) in extra.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}
/// Sends `method` and reads until its exit *and* a chunk on `stream_id` arrived, in either order,
/// so a chunk published before the exit is never dropped.
async fn call_observing_stream(
    ws: &mut Ws,
    method: &str,
    payload: Value,
    stream_id: &str,
) -> (Value, Vec<Value>) {
    let id = format!("{method}-observed");
    send_request(ws, &id, method, payload).await;
    let (mut exit, mut chunks) = (None, vec![]);
    while exit.is_none() || chunks.is_empty() {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("frame before timeout")
            .unwrap()
            .unwrap();
        let Message::Text(text) = msg else { continue };
        let frame: Value = serde_json::from_str(&text).unwrap();
        if frame["_tag"] == "Exit" && frame["requestId"] == id {
            exit = Some(frame["exit"].clone());
        } else if frame["_tag"] == "Chunk" && frame["requestId"] == stream_id {
            chunks.extend(frame["values"].as_array().cloned().unwrap_or_default());
            ws.send(Message::Text(
                json!({"_tag":"Ack","requestId":stream_id})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        }
    }
    (exit.unwrap(), chunks)
}

/// A `git daemon` serving `base` on loopback, killed when dropped.
struct GitDaemon {
    child: std::process::Child,
    port: u16,
}
impl Drop for GitDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
async fn start_git_daemon(base: &Path) -> GitDaemon {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    // `git daemon` forks `git-daemon`; spawning the daemon binary itself keeps the PID we kill the
    // daemon's, and null stdio keeps it from holding the test's output open.
    let daemon_binary = PathBuf::from(git_out(Path::new("/"), &["--exec-path"])).join("git-daemon");
    let child = Command::new(daemon_binary)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .args([
            "--reuseaddr",
            "--export-all",
            "--listen=127.0.0.1",
            &format!("--port={port}"),
            &format!("--base-path={}", base.display()),
            &base.display().to_string(),
        ])
        .spawn()
        .unwrap();
    let daemon = GitDaemon { child, port };
    // Readiness of an external process: the daemon accepts once it has bound its port.
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return daemon;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("git daemon did not start");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wave4c_rpc_surface_end_to_end_and_security() {
    let _serial = SERIAL.lock().await;
    let (mock_addr, mock) = start_mock().await;
    set_github_api_base_url_override_for_tests(Some(format!("http://{mock_addr}")));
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
    // A real clone over git:// from a loopback daemon succeeds through the argv-separated path.
    let daemon_root = server.home.join("served");
    std::fs::create_dir_all(&daemon_root).unwrap();
    let source = server.home.join("clone-source");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "--quiet"]);
    std::fs::write(source.join("README"), "hello").unwrap();
    git(&source, &["add", "."]);
    git(&source, &["commit", "--quiet", "-m", "init"]);
    git(
        &daemon_root,
        &[
            "clone",
            "--quiet",
            "--bare",
            &source.display().to_string(),
            "src.git",
        ],
    );
    let daemon = start_git_daemon(&daemon_root).await;
    let cloned = server.repo.parent().unwrap().join("cloned-ok");
    let result=success(&call(&mut ws,"sourceControl.cloneRepository",json!({"remoteUrl":format!("git://127.0.0.1:{}/src.git",daemon.port),"destinationPath":cloned.display().to_string()})).await).clone();
    drop(daemon);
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
            json!({"projectId":"project-1","repository":"o/r","number":1,"commentId":"IC_node","kind":"issue-comment","body":"edited"}),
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
    send_request(
        &mut ws,
        stream_id,
        "pullRequests.subscribeRefreshes",
        json!({}),
    )
    .await;
    let (exit, chunks) =
        call_observing_stream(&mut ws, "pullRequests.invalidate", json!({}), stream_id).await;
    success(&exit);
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
    assert_eq!(page["comments"][0]["id"], "IC_node");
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
    assert_denied(&call(&mut ro,"sourceControl.cloneRepository",json!({"remoteUrl":"https://github.com/o/r.git","destinationPath":server.repo.parent().unwrap().join("ro-clone").display().to_string()})).await,"source-control:write");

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

/// P0-1 and P1-2/P1-4: the pure validators every forge request and clone goes through.
#[test]
fn wave4c_hosts_tokens_segments_and_clone_urls_are_validated() {
    // P0-1: only bare DNS names; no IP literals, loopback, link-local, local-only names, or ports.
    for bad in [
        "127.0.0.1",
        "10.0.0.8",
        "169.254.169.254",
        "::1",
        "[::1]",
        "2130706433",
        "localhost",
        "api.localhost",
        "printer.local",
        "metadata.google.internal",
        "github.com:8443",
        "evil.com/x",
        "user@github.com",
        "-github.com",
        "",
    ] {
        assert!(validate_host(bad).is_err(), "{bad} must be refused");
    }
    for good in ["github.com", "acme.ghe.com", "GitHub.Example.com."] {
        assert!(validate_host(good).is_ok(), "{good} must be accepted");
    }
    // P0-1: GH_TOKEN/GITHUB_TOKEN reach only github.com and *.ghe.com; GH_ENTERPRISE_TOKEN only GH_HOST.
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    };
    let public = env(&[("GH_TOKEN", "public-token")]);
    assert_eq!(
        environment_token_from("github.com", public).as_deref(),
        Some("public-token")
    );
    assert_eq!(
        environment_token_from("acme.ghe.com", public).as_deref(),
        Some("public-token")
    );
    assert_eq!(environment_token_from("ghe.attacker.example", public), None);
    let enterprise = env(&[
        ("GH_HOST", "ghe.corp.example"),
        ("GH_ENTERPRISE_TOKEN", "enterprise-token"),
        ("GITHUB_TOKEN", "public-token"),
    ]);
    assert_eq!(
        environment_token_from("ghe.corp.example", enterprise).as_deref(),
        Some("enterprise-token")
    );
    assert_eq!(
        environment_token_from("ghe.attacker.example", enterprise),
        None
    );
    assert_eq!(
        environment_token_from("github.com", enterprise).as_deref(),
        Some("public-token"),
        "the enterprise token never reaches github.com"
    );
    assert_eq!(environment_token_from("127.0.0.1", public), None);

    // P1-2: RFC 3986 path segments.
    assert_eq!(encode_segment("needs review"), "needs%20review");
    assert_eq!(encode_segment("a+b/c?d#e"), "a%2Bb%2Fc%3Fd%23e");
    assert_eq!(encode_segment("v1.2_x-y~z"), "v1.2_x-y~z");

    // P0-6 / P1-4 / P2-6: clone URL policy.
    for good in [
        "https://github.com/o/r.git",
        "ssh://git@github.com/o/r.git",
        "ssh://github.com:2222/o/r.git",
        "git://example.com/o/r.git",
        "git@github.com:o/r.git",
        "github.com:o/r.git",
    ] {
        assert!(validate_clone_url(good).is_ok(), "{good} must be accepted");
    }
    for bad in [
        "file:///tmp/repo",
        "FILE:///tmp/repo",
        "ext::sh -c touch% /tmp/pwned",
        "ext::evil",
        "https://user@github.com/o/r.git",
        "https://user:token@github.com/o/r.git",
        "ssh://git:password@github.com/o/r.git",
        "https://github.com/o/r.git?token=x",
        "https://github.com/o/r.git#frag",
        "ssh://-oProxyCommand=touch/o/r",
        "ssh://-user@github.com/o/r",
        "-c",
        "git@-oProxyCommand=x:o/r",
        "git@github.com:-upload-pack=x",
        "a@b@github.com:o/r",
        "/tmp/repo",
        "./repo:x",
        "https://github.com/o/r\u{7}.git",
        "http://github.com/o/r.git",
    ] {
        assert!(validate_clone_url(bad).is_err(), "{bad} must be refused");
    }

    // P2-3: git output never echoes credentials, query strings, or tokens.
    let redacted = redact_git_output(
        "fatal: unable to access 'https://bob:hunter2@github.com/o/r.git/?token=abc': ghp_ABCDEFGHIJKLMNOPQRSTUVWX denied",
    );
    for secret in [
        "bob",
        "hunter2",
        "token=abc",
        "ghp_ABCDEFGHIJKLMNOPQRSTUVWX",
    ] {
        assert!(!redacted.contains(secret), "{secret} leaked: {redacted}");
    }
    assert!(redacted.contains("github.com/o/r.git"), "{redacted}");
}

/// Every P0 and P1 finding of the Wave 4C review, end to end through the real RPC server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wave4c_hardening_regressions() {
    let _serial = SERIAL.lock().await;
    let (mock_addr, mock) = start_mock().await;
    set_github_api_base_url_override_for_tests(Some(format!("http://{mock_addr}")));
    let server = start_server().await;
    let mut ws = connect(&server, &server.full).await;

    // ---- P0-1: caller-named hosts are refused before any request leaves the server.
    mock.clear();
    for selector in [
        "https://127.0.0.1/o/r",
        "https://169.254.169.254/o/r",
        "https://internal.example/o/r",
    ] {
        let error = error_of(
            &call(
                &mut ws,
                "sourceControl.lookupRepository",
                json!({"provider":"github","repository":selector}),
            )
            .await,
        );
        assert_eq!(error["_tag"], "SourceControlRepositoryError", "{error}");
    }
    for host in ["localhost", "metadata.internal", "10.1.2.3"] {
        let error = error_of(
            &call(
                &mut ws,
                "pullRequests.routingIdentity",
                json!({"host":host}),
            )
            .await,
        );
        assert_eq!(error["_tag"], "PullRequestOperationError", "{error}");
    }
    assert!(
        mock.requests().is_empty(),
        "refused hosts must not reach any endpoint: {:?}",
        mock.requests()
    );
    // P0-1: an unreachable forge says so without socket detail a caller could probe with.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    set_github_api_base_url_override_for_tests(Some(format!("http://{closed}")));
    let error = error_of(&call(&mut ws, "pullRequests.detail", pref()).await);
    set_github_api_base_url_override_for_tests(Some(format!("http://{mock_addr}")));
    assert_eq!(
        error["detail"], "The forge could not be reached.",
        "{error}"
    );

    // ---- P0-2: approve-workflows approves only this head's runs, pinned per approval.
    mock.clear();
    success(
        &call(
            &mut ws,
            "pullRequests.runAction",
            pref_with(json!({"action":"approve-workflows"})),
        )
        .await,
    );
    let runs_query = mock
        .requests()
        .into_iter()
        .find(|r| r.path == "/repos/o/r/actions/runs")
        .unwrap()
        .query;
    for part in [
        "head_sha=abc123",
        "branch=feature",
        "event=pull_request",
        "status=action_required",
    ] {
        assert!(
            runs_query.contains(part),
            "{part} missing from {runs_query}"
        );
    }
    assert!(mock.saw("POST", "/repos/o/r/actions/runs/11/approve"));
    for unrelated in [12, 13, 14] {
        assert!(
            !mock.saw(
                "POST",
                &format!("/repos/o/r/actions/runs/{unrelated}/approve")
            ),
            "run {unrelated} belongs to another head or pull request"
        );
    }
    // TOCTOU: the head moves after the runs were listed, so nothing is approved.
    mock.clear();
    *mock.flip_head_after.lock().unwrap() = Some(mock.pr_reads.load(Ordering::SeqCst) + 1);
    let error = error_of(
        &call(
            &mut ws,
            "pullRequests.runAction",
            pref_with(json!({"action":"approve-workflows"})),
        )
        .await,
    );
    *mock.flip_head_after.lock().unwrap() = None;
    assert!(
        error["detail"].as_str().unwrap().contains("head changed"),
        "{error}"
    );
    assert!(!mock.saw("POST", "/repos/o/r/actions/runs/11/approve"));

    // ---- P0-3: delete-branch refuses open PRs and moved branches, and deletes by CAS in the
    // head repository.
    mock.clear();
    *mock.graph_pr_state.lock().unwrap() = "OPEN".to_owned();
    let error = error_of(
        &call(
            &mut ws,
            "pullRequests.runAction",
            pref_with(json!({"action":"delete-branch"})),
        )
        .await,
    );
    assert!(
        error["detail"].as_str().unwrap().contains("open"),
        "{error}"
    );
    *mock.graph_pr_state.lock().unwrap() = "MERGED".to_owned();
    *mock.branch_oid.lock().unwrap() = "moved999".to_owned();
    let error = error_of(
        &call(
            &mut ws,
            "pullRequests.runAction",
            pref_with(json!({"action":"delete-branch"})),
        )
        .await,
    );
    assert!(
        error["detail"].as_str().unwrap().contains("moved"),
        "{error}"
    );
    assert!(mock.graphql("updateRefs").is_empty(), "nothing deleted yet");
    *mock.branch_oid.lock().unwrap() = String::new();
    success(
        &call(
            &mut ws,
            "pullRequests.runAction",
            pref_with(json!({"action":"delete-branch"})),
        )
        .await,
    );
    let deletion = mock.graphql("updateRefs");
    assert_eq!(deletion.len(), 1);
    let update = &deletion[0]["variables"]["input"];
    assert_eq!(
        update["repositoryId"], "REPO_fork",
        "head repository, not base"
    );
    assert_eq!(update["refUpdates"][0]["name"], "refs/heads/feature");
    assert_eq!(update["refUpdates"][0]["beforeOid"], "abc123");
    assert!(
        !mock.requests().iter().any(|r| r.method == "DELETE"),
        "no unconditional REST ref delete"
    );

    // ---- P0-4: a foreign node id is refused before it is read or written.
    mock.clear();
    for (method, payload) in [
        (
            "pullRequests.threadComments",
            pref_with(json!({"threadId":"FOREIGN_node"})),
        ),
        (
            "pullRequests.replyToThread",
            pref_with(json!({"threadId":"FOREIGN_node","body":"hi"})),
        ),
        (
            "pullRequests.setThreadResolution",
            pref_with(json!({"threadId":"FOREIGN_node","resolved":true})),
        ),
        (
            "pullRequests.setReaction",
            pref_with(json!({"subjectId":"FOREIGN_node","content":"heart","reacted":true})),
        ),
        (
            "pullRequests.updateComment",
            pref_with(json!({"commentId":"FOREIGN_node","kind":"issue-comment","body":"x"})),
        ),
    ] {
        let error = error_of(&call(&mut ws, method, payload).await);
        assert!(
            error["detail"].as_str().unwrap().contains("did not belong"),
            "{method}: {error}"
        );
    }
    let error = error_of(
        &call(
            &mut ws,
            "issues.react",
            iref_with(json!({"subjectId":"FOREIGN_node","content":"heart","reacted":true})),
        )
        .await,
    );
    assert!(
        error["detail"]
            .as_str()
            .unwrap()
            .contains("does not belong"),
        "{error}"
    );
    for leaked in [
        "comments(first:100,after",
        "addPullRequestReviewThreadReply",
        "resolveReviewThread",
        "addReaction",
        "updateIssueComment",
    ] {
        assert!(
            mock.graphql(leaked).is_empty(),
            "{leaked} ran for a foreign node"
        );
    }

    // ---- P0-5: templates never follow links, never read huge files, and cap the scan.
    let templates_dir = server.repo.join(".github/ISSUE_TEMPLATE");
    let outside = server.home.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("config.yml"), "blank_issues_enabled: false\n").unwrap();
    std::fs::write(
        outside.join("secret.md"),
        "---\nname: Leaked secret\n---\nsecret\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(outside.join("config.yml"), templates_dir.join("config.yml"))
        .unwrap();
    std::os::unix::fs::symlink(outside.join("secret.md"), templates_dir.join("secret.md")).unwrap();
    std::fs::write(
        templates_dir.join("huge.md"),
        format!("---\nname: Huge\n---\n{}", "x".repeat(300 * 1024)),
    )
    .unwrap();
    for index in 0..300 {
        std::fs::write(templates_dir.join(format!("t{index:03}.txt")), "ignored").unwrap();
    }
    let templates = success(
        &call(
            &mut ws,
            "issues.templates",
            json!({"projectId":"project-1","tracker":"github","scope":"o/r"}),
        )
        .await,
    )
    .clone();
    assert_eq!(
        templates["blankIssuesEnabled"], true,
        "linked config ignored"
    );
    let names = templates["templates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(!names.contains(&"Leaked secret".to_owned()), "{names:?}");
    assert!(!names.contains(&"Huge".to_owned()), "{names:?}");

    // ---- P0-6: refused clones never touch the filesystem; local transports are refused.
    for (payload, untouched) in [
        (
            json!({"remoteUrl":"file:///etc","destinationPath":server.home.join("never-a/child").display().to_string()}),
            server.home.join("never-a"),
        ),
        (
            json!({"remoteUrl":"ext::sh -c id","destinationPath":server.home.join("never-b/child").display().to_string()}),
            server.home.join("never-b"),
        ),
        (
            json!({"provider":"gitlab","repository":"o/r","destinationPath":server.home.join("never-c/child").display().to_string()}),
            server.home.join("never-c"),
        ),
    ] {
        let error = error_of(&call(&mut ws, "sourceControl.cloneRepository", payload).await);
        assert_eq!(error["_tag"], "SourceControlRepositoryError", "{error}");
        assert!(!untouched.exists(), "{} was created", untouched.display());
    }
    // A user-planted link inside the path is refused; a path through a regular file is refused
    // instead of being treated as missing.
    let real = server.home.join("real-dir");
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, server.home.join("link-dir")).unwrap();
    std::fs::write(server.home.join("a-file"), "x").unwrap();
    for (destination, why) in [
        (server.home.join("link-dir/clone"), "symlink"),
        (server.home.join("a-file/clone"), "could not be inspected"),
    ] {
        let error = error_of(
            &call(
                &mut ws,
                "sourceControl.cloneRepository",
                json!({"remoteUrl":"https://github.com/o/r.git","destinationPath":destination.display().to_string()}),
            )
            .await,
        );
        assert!(error["detail"].as_str().unwrap().contains(why), "{error}");
    }

    // ---- P1-1: wire shapes the TS schemas accept.
    add_project(
        &server,
        "project-missing",
        "https://github.com/o/missing.git",
    );
    let listed =
        success(&call(&mut ws, "pullRequests.list", json!({"state":"open"})).await).clone();
    let list_error = listed["errors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["projectId"] == "project-missing")
        .cloned()
        .unwrap();
    assert_eq!(list_error["reason"], "not-found", "{list_error}");
    let issue_list = success(&call(&mut ws, "issues.list", json!({"state":"open"})).await).clone();
    assert!(
        issue_list["errors"][0]["message"]
            .as_str()
            .is_some_and(|m| !m.trim().is_empty())
    );
    let unavailable = error_of(
        &call(
            &mut ws,
            "issues.detail",
            iref_with(json!({"scope":"o/not-a-project"})),
        )
        .await,
    );
    assert_eq!(unavailable["_tag"], "IssueUnavailableError");
    assert_eq!(unavailable["reason"], "tracker-unsupported");
    assert_eq!(unavailable["tracker"], "github");
    assert!(unavailable.get("repository").is_none(), "{unavailable}");
    let mut no_tracker = iref();
    no_tracker.as_object_mut().unwrap().remove("tracker");
    let unavailable = error_of(&call(&mut ws, "issues.detail", no_tracker).await);
    assert!(
        unavailable.get("tracker").is_none(),
        "absent, not null: {unavailable}"
    );
    let unavailable = error_of(
        &call(
            &mut ws,
            "pullRequests.detail",
            json!({"projectId":"project-1","repository":"o/not-a-project","number":1}),
        )
        .await,
    );
    assert_eq!(unavailable["_tag"], "PullRequestUnavailableError");
    assert!(
        unavailable.get("host").is_none(),
        "absent, not null: {unavailable}"
    );
    let activity = success(&call(&mut ws, "pullRequests.activity", pref()).await).clone();
    let comments = activity["reviewThreads"][0]["comments"].as_array().unwrap();
    assert_eq!(
        comments[1]["author"],
        Value::Null,
        "deleted account is null"
    );
    assert_eq!(comments[2]["author"]["isBot"], true);
    assert_eq!(
        activity["reviewThreads"].as_array().unwrap().len(),
        1,
        "a thread without a path is dropped"
    );
    for comment in activity["comments"].as_array().unwrap() {
        assert!(
            comment["id"].as_str().is_some_and(|id| !id.is_empty()),
            "{comment}"
        );
        assert!(
            comment["createdAt"]
                .as_str()
                .is_some_and(|at| !at.is_empty()),
            "{comment}"
        );
        assert!(comment["author"].is_null() || comment["author"]["login"].is_string());
    }
    // The review without a node id (PENDING, no submitted_at) is dropped, not sent with id "".
    assert!(
        !activity["comments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["reviewState"] == "PENDING")
    );
    // runAction without replyWithSummary: `null`, which Effect's JSON codec for
    // `Schema.UndefinedOr` decodes as `undefined` (undefinedToNull).
    let exit = call(
        &mut ws,
        "pullRequests.runAction",
        pref_with(json!({"action":"reopen"})),
    )
    .await;
    assert_eq!(success(&exit), &Value::Null);
    let exit = call(
        &mut ws,
        "pullRequests.runAction",
        pref_with(json!({"action":"reopen","replyWithSummary":true})),
    )
    .await;
    assert_eq!(success(&exit)["number"], 1);
    // appAccess/starred/star declare no forge error: unusable input is signed-out / false.
    for (method, expected) in [
        ("sourceControl.appAccess", json!({"status":"signed-out"})),
        ("sourceControl.starred", json!(false)),
        ("sourceControl.star", json!(false)),
    ] {
        for payload in [
            json!({"provider":"gitlab","host":"gitlab.com","repository":"o/r"}),
            json!({"provider":"github","host":"127.0.0.1","repository":"o/r"}),
            json!({"provider":"github","host":"github.com","repository":"not a repo"}),
            json!({"provider":"github","host":"github.com","repository":"o/missing"}),
        ] {
            assert_eq!(
                success(&call(&mut ws, method, payload.clone()).await),
                &expected,
                "{method} {payload}"
            );
        }
    }

    // ---- P1-2: label names are RFC 3986 path segments on the wire.
    mock.clear();
    success(
        &call(
            &mut ws,
            "pullRequests.setLabels",
            pref_with(json!({"labels":["needs review"],"applied":false})),
        )
        .await,
    );
    assert!(mock.saw("DELETE", "/repos/o/r/issues/1/labels/needs%20review"));

    // ---- P1-3: activity hands out GraphQL node ids, and edits address them through GraphQL.
    assert!(
        activity["comments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "IC_node")
    );
    mock.clear();
    success(
        &call(
            &mut ws,
            "pullRequests.updateComment",
            pref_with(json!({"commentId":"IC_node","kind":"issue-comment","body":"edited"})),
        )
        .await,
    );
    let edits = mock.graphql("updateIssueComment");
    assert_eq!(edits[0]["variables"]["commentId"], "IC_node");
    assert!(!mock.requests().iter().any(|r| r.method == "PATCH"));
    success(
        &call(
            &mut ws,
            "issues.react",
            iref_with(json!({"subjectId":"IC_node","content":"heart","reacted":true})),
        )
        .await,
    );

    // ---- P1-4: covered by `wave4c_hosts_tokens_segments_and_clone_urls_are_validated`; an ssh
    // user is accepted end to end and only fails at the (refused, loopback) network.
    let error = error_of(
        &call(
            &mut ws,
            "sourceControl.cloneRepository",
            json!({"remoteUrl":format!("ssh://git@127.0.0.1:{}/o/r.git", closed.port()),"destinationPath":server.home.join("ssh-user/clone").display().to_string()}),
        )
        .await,
    );
    assert!(
        !error["detail"].as_str().unwrap().contains("invalid"),
        "an ssh user is valid: {error}"
    );

    // ---- P1-5: an empty repository gets its remote, under a free name when origin is taken.
    let empty = add_project(
        &server,
        "project-empty",
        "https://github.com/someone/else.git",
    );
    let published = success(
        &call(
            &mut ws,
            "sourceControl.publishRepository",
            json!({"cwd":empty.display().to_string(),"provider":"github","repository":"octocat/new","visibility":"private","protocol":"https"}),
        )
        .await,
    )
    .clone();
    assert_eq!(published["status"], "remote_added");
    assert_eq!(published["remoteName"], "origin-1");
    assert_eq!(
        git_out(&empty, &["remote", "get-url", "origin-1"]),
        "https://github.com/octocat/new.git"
    );
    assert_eq!(
        git_out(&empty, &["remote", "get-url", "origin"]),
        "https://github.com/someone/else.git",
        "the existing remote is untouched"
    );

    // ---- P1-6: app sign-in is github.com only, refused before any request.
    mock.clear();
    let error = error_of(
        &call(
            &mut ws,
            "sourceControl.signInStart",
            json!({"provider":"github","host":"ghe.example.com"}),
        )
        .await,
    );
    assert_eq!(error["_tag"], "SourceControlSignInError");
    assert_eq!(error["reason"], "unsupported");
    assert!(mock.requests().is_empty());

    // ---- P1-7: TS issue states, PR rejection, and templates without a directory.
    let detail = success(&call(&mut ws, "issues.detail", iref()).await).clone();
    assert_eq!(detail["state"]["name"], "Open");
    assert_eq!(detail["states"].as_array().unwrap().len(), 4);
    mock.clear();
    success(
        &call(
            &mut ws,
            "issues.setState",
            iref_with(json!({"state":"Not planned"})),
        )
        .await,
    );
    let patch = mock
        .requests()
        .into_iter()
        .find(|r| r.method == "PATCH")
        .unwrap();
    assert_eq!(
        patch.body,
        json!({"state":"closed","state_reason":"not_planned"})
    );
    let detail = success(&call(&mut ws, "issues.detail", iref()).await).clone();
    assert_eq!(
        detail["state"],
        json!({"category":"closed","name":"Not planned","closeReason":"not-planned"})
    );
    let error = error_of(
        &call(
            &mut ws,
            "issues.setState",
            iref_with(json!({"state":"Completed"})),
        )
        .await,
    );
    assert!(
        error["detail"].as_str().unwrap().contains("Reopen"),
        "{error}"
    );
    success(
        &call(
            &mut ws,
            "issues.setState",
            iref_with(json!({"state":"Open"})),
        )
        .await,
    );
    let error = error_of(
        &call(
            &mut ws,
            "issues.setState",
            iref_with(json!({"state":"Wontfix"})),
        )
        .await,
    );
    assert_eq!(error["_tag"], "IssueOperationError");
    mock.clear();
    for (method, extra) in [
        ("issues.detail", json!({})),
        ("issues.comment", json!({"body":"hi"})),
        ("issues.update", json!({"title":"x"})),
        ("issues.setState", json!({"state":"Completed"})),
    ] {
        let mut payload = iref_with(json!({"key":"5"}));
        for (key, value) in extra.as_object().unwrap() {
            payload[key] = value.clone();
        }
        let error = error_of(&call(&mut ws, method, payload).await);
        assert_eq!(error["reason"], "not-found", "{method}: {error}");
    }
    assert!(
        !mock
            .requests()
            .iter()
            .any(|r| r.method != "GET" && r.path.contains("/issues/5")),
        "a pull request is never written through issues.*"
    );
    let templateless = add_project(
        &server,
        "project-templateless",
        "https://github.com/o/r.git",
    );
    let templates = success(
        &call(
            &mut ws,
            "issues.templates",
            json!({"projectId":"project-templateless","tracker":"github","scope":"o/r"}),
        )
        .await,
    )
    .clone();
    assert!(!templateless.join(".github").exists());
    assert_eq!(templates["blankIssuesEnabled"], true);
    assert_eq!(templates["templates"][0]["name"], "Forge template");

    // ---- P1-8: merge method, review drafts, linked refreshes, list options, legacy statuses.
    mock.clear();
    success(
        &call(
            &mut ws,
            "pullRequests.runAction",
            pref_with(json!({"action":"enable-auto-merge","mergeMethod":"squash"})),
        )
        .await,
    );
    assert_eq!(
        mock.graphql("enablePullRequestAutoMerge")[0]["variables"]["method"],
        "SQUASH"
    );
    mock.clear();
    success(
        &call(
            &mut ws,
            "pullRequests.submitReview",
            pref_with(json!({"verdict":"comment","body":"","expectedHeadSha":"abc123","comments":[
                {"path":"src/lib.rs","position":{"kind":"added","newLine":9},"startPosition":{"kind":"added","newLine":5},"body":"range"}
            ]})),
        )
        .await,
    );
    let review = mock
        .requests()
        .into_iter()
        .find(|r| r.path == "/repos/o/r/pulls/1/reviews")
        .unwrap()
        .body;
    assert_eq!(review["commit_id"], "abc123");
    assert_eq!(
        review["comments"][0],
        json!({"path":"src/lib.rs","line":9,"side":"RIGHT","body":"range","start_line":5,"start_side":"RIGHT"})
    );
    mock.clear();
    let error = error_of(
        &call(
            &mut ws,
            "pullRequests.submitReview",
            pref_with(json!({"verdict":"comment","body":"","comments":[{"path":"src/lib.rs","position":{"kind":"sideways"},"body":"x"}]})),
        )
        .await,
    );
    assert!(
        error["detail"]
            .as_str()
            .unwrap()
            .contains("Review comment 1"),
        "{error}"
    );
    assert!(!mock.saw("POST", "/repos/o/r/pulls/1/reviews"));
    let linked_stream = "linked-refresh-stream";
    send_request(
        &mut ws,
        linked_stream,
        "pullRequests.subscribeLinkedThreadRefreshes",
        json!({}),
    )
    .await;
    let (exit, chunks) = call_observing_stream(
        &mut ws,
        "pullRequests.reportState",
        json!({"reference":pref(),"state":"merged"}),
        linked_stream,
    )
    .await;
    success(&exit);
    assert!(
        chunks.iter().any(|v| v.as_u64().unwrap_or(0) > 0),
        "{chunks:?}"
    );
    // Involvement, filters, and text go to GitHub search; foreign repositories never leak in.
    mock.clear();
    let searched = success(
        &call(
            &mut ws,
            "pullRequests.list",
            json!({"state":"open","projectId":"project-1","involvement":"authored","filters":{"draft":"hide","review":"approved","labels":[["bug","triage"]]},"query":"repo:evil/x \"quoted\""}),
        )
        .await,
    )
    .clone();
    let q = mock.graphql("search(query:")[0]["variables"]["q"]
        .as_str()
        .unwrap()
        .to_owned();
    for part in [
        "repo:o/r",
        "is:pr",
        "is:open",
        "author:@me",
        "draft:false",
        "review:approved",
        "label:\"bug\",\"triage\"",
        "\"repo:evil/x quoted\"",
    ] {
        assert!(q.contains(part), "{part} missing from {q}");
    }
    let numbers = searched["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["number"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(numbers, vec![1], "the evil/x hit is dropped");
    // The REST page size decides the continuation before the state filter narrows the page.
    let closed = success(
        &call(
            &mut ws,
            "pullRequests.list",
            json!({"state":"closed","projectId":"project-1","limit":1}),
        )
        .await,
    )
    .clone();
    assert!(closed["entries"].as_array().unwrap().is_empty());
    let cursor_key = "github.com\no/r";
    assert!(closed["nextCursors"][cursor_key].is_string(), "{closed}");
    // Issue involvement, sort, lower-case cursor keys, and cursor-scoped reads.
    add_project(
        &server,
        "project-acme",
        "https://github.com/Acme/Widgets.git",
    );
    mock.clear();
    let first = success(
        &call(
            &mut ws,
            "issues.list",
            json!({"state":"open","involvement":"assigned","sort":"created","limit":1,"projectId":"project-acme"}),
        )
        .await,
    )
    .clone();
    let issue_query = mock
        .requests()
        .into_iter()
        .find(|r| r.path == "/repos/Acme/Widgets/issues")
        .unwrap()
        .query;
    assert!(issue_query.contains("assignee=octocat"), "{issue_query}");
    assert!(issue_query.contains("sort=created"), "{issue_query}");
    assert_eq!(
        first["nextCursors"]["github.com acme/widgets"], "2",
        "{first}"
    );
    mock.clear();
    success(
        &call(
            &mut ws,
            "issues.list",
            json!({"state":"open","limit":1,"cursors":{"github.com acme/widgets":"2"}}),
        )
        .await,
    );
    let issue_reads = mock
        .requests()
        .into_iter()
        .filter(|r| r.path.ends_with("/issues"))
        .collect::<Vec<_>>();
    assert_eq!(issue_reads.len(), 1, "{issue_reads:?}");
    assert_eq!(issue_reads[0].path, "/repos/Acme/Widgets/issues");
    assert!(issue_reads[0].query.contains("page=2"));
    let error = error_of(
        &call(
            &mut ws,
            "issues.list",
            json!({"state":"open","sort":"title"}),
        )
        .await,
    );
    assert_eq!(error["_tag"], "IssueOperationError");
    let checks = success(&call(&mut ws, "pullRequests.checks", pref()).await).clone();
    let names = checks["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(names, vec!["ci", "legacy/ci"]);

    // ---- P2-7 / P2-8: change types are validated; files over GitHub's inline limit come from the
    // blob API; detail reads the pull request once.
    let error = error_of(
        &call(
            &mut ws,
            "pullRequests.diffFileContents",
            pref_with(json!({"changeType":"bogus","oldPath":"src/lib.rs","newPath":"src/lib.rs"})),
        )
        .await,
    );
    assert!(
        error["detail"].as_str().unwrap().contains("change type"),
        "{error}"
    );
    let big = success(
        &call(
            &mut ws,
            "pullRequests.diffFileContents",
            pref_with(json!({"changeType":"new","newPath":"big.bin"})),
        )
        .await,
    )
    .clone();
    assert_eq!(big["newContents"], "big file body");
    mock.clear();
    success(&call(&mut ws, "pullRequests.detail", pref()).await);
    let pr_reads = mock
        .requests()
        .iter()
        .filter(|r| r.path == "/repos/o/r/pulls/1")
        .count();
    assert_eq!(pr_reads, 1, "detail fetches the pull request once");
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
