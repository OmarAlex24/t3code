//! Wave 4E end to end over a real listener: provider/ACP, workspace/review and the subscription
//! RPCs, each through the WebSocket RPC transport against a temp state database and temp git
//! repositories.

// reason: each test walks one RPC family end to end; splitting them would hide the flow.
#![allow(clippy::too_many_lines)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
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

const ALL_SCOPES: [AuthEnvironmentScope; 18] = [
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::SettingsWrite,
    AuthEnvironmentScope::ProvidersManage,
    AuthEnvironmentScope::EnvironmentMaintain,
    AuthEnvironmentScope::PreviewOperate,
    AuthEnvironmentScope::DiagnosticsRead,
    AuthEnvironmentScope::TerminalRead,
    AuthEnvironmentScope::TerminalOperate,
    AuthEnvironmentScope::FilesystemRead,
    AuthEnvironmentScope::FilesystemWrite,
    AuthEnvironmentScope::ReviewWrite,
    AuthEnvironmentScope::SourceControlWrite,
    AuthEnvironmentScope::AccessRead,
    AuthEnvironmentScope::AccessWrite,
    AuthEnvironmentScope::RelayRead,
    AuthEnvironmentScope::RelayWrite,
    AuthEnvironmentScope::RelayConfigure,
];
const AT: &str = "2026-01-01T00:00:00.000Z";

struct Server {
    home: tempfile::TempDir,
    state_dir: PathBuf,
    db_path: PathBuf,
    repo: PathBuf,
    addr: SocketAddr,
    full: String,
    read_only: String,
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

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path).expect("repo dir");
    git(path, &["init", "--quiet", "--initial-branch=main"]);
    git(path, &["config", "user.name", "t"]);
    git(path, &["config", "user.email", "t@example.com"]);
    git(path, &["config", "commit.gpgsign", "false"]);
}

/// `main` with one commit, `feature` two commits ahead, a modified file and an untracked one.
fn review_repository(home: &Path) -> PathBuf {
    let repo = home.join("workspace");
    init_repo(&repo);
    std::fs::write(repo.join("file.txt"), "one\n").expect("write");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "base"]);
    git(&repo, &["switch", "--quiet", "-c", "feature"]);
    std::fs::write(repo.join("file.txt"), "one\ntwo\n").expect("write");
    git(&repo, &["commit", "--quiet", "-am", "add two"]);
    std::fs::write(repo.join("other.txt"), "other\n").expect("write");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "add other"]);
    std::fs::write(repo.join("file.txt"), "one\ntwo\nthree\n").expect("write");
    std::fs::write(repo.join("new.txt"), "fresh\nlines\n").expect("write");
    std::fs::canonicalize(repo).expect("canonical repo")
}

async fn start() -> Server {
    let home = tempfile::tempdir().expect("tempdir");
    let paths = t3_server::bootstrap::derive_server_paths(home.path());
    std::fs::create_dir_all(&paths.state_dir).expect("state dir");
    let mut conn = rusqlite::Connection::open(&paths.db_path).expect("open db");
    t3_sqlite::migrations::run_all(&mut conn).expect("migrate");
    drop(conn);
    let repo = review_repository(home.path());

    let pool = Arc::new(t3_sqlite::pool::SqlitePool::open(&paths.db_path, 2).expect("pool"));
    let config = build_server_config(&ConfigInputs {
        environment_id: EnvironmentId::decode("env-wave4e").expect("environment id"),
        host: "127.0.0.1".to_owned(),
        desktop: false,
        cwd: std::fs::canonicalize(home.path())
            .expect("home")
            .display()
            .to_string(),
        keybindings_config_path: paths.keybindings_config_path.clone(),
        logs_dir: paths.logs_dir.clone(),
        database_migration: None,
    })
    .expect("config");
    let auth = t3_server::auth::open_auth_store(&paths, AuthConfig::default()).expect("auth");
    let ticket = |scopes: &[AuthEnvironmentScope]| {
        let issued = auth
            .issue_session("wave4e-test", scopes, 3_600_000, None, now_ms())
            .expect("session");
        auth.issue_ws_ticket(&issued.session, None, now_ms())
            .expect("ticket")
            .ticket
    };
    let full = ticket(&ALL_SCOPES);
    let read_only = ticket(&[AuthEnvironmentScope::OrchestrationRead]);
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
    let addr = listener.local_addr().expect("address");
    let app = t3_server::http::app(ctx, rpc);
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    Server {
        home,
        state_dir,
        db_path,
        repo,
        addr,
        full,
        read_only,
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
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    format!(
        "{method}-{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    )
}

async fn next_frame(ws: &mut Ws, wait: Duration) -> Option<Value> {
    loop {
        let message = tokio::time::timeout(wait, ws.next()).await.ok()??.ok()?;
        if let Message::Text(text) = message {
            return Some(serde_json::from_str(&text).expect("json frame"));
        }
    }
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
        let frame = next_frame(ws, Duration::from_secs(60))
            .await
            .expect("reply in time");
        if frame["_tag"] == "Exit" && frame["requestId"] == id {
            return frame["exit"].clone();
        }
    }
}

/// A started stream: its request id, values received so far and the terminal exit, if any.
struct Subscription {
    id: String,
    values: Vec<Value>,
    exit: Option<Value>,
}

async fn subscribe(ws: &mut Ws, method: &str, payload: Value) -> Subscription {
    let id = request_id(method);
    let request =
        json!({ "_tag": "Request", "id": id, "tag": method, "payload": payload, "headers": [] });
    ws.send(Message::Text(request.to_string().into()))
        .await
        .expect("send");
    Subscription {
        id,
        values: Vec::new(),
        exit: None,
    }
}

/// Reads frames until `count` values arrived, the stream exited, or `wait` passed.
async fn pump(ws: &mut Ws, subscription: &mut Subscription, count: usize, wait: Duration) {
    let deadline = tokio::time::Instant::now() + wait;
    while subscription.values.len() < count && subscription.exit.is_none() {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return;
        }
        let Some(frame) = next_frame(ws, left).await else {
            return;
        };
        if frame["requestId"] != subscription.id {
            continue;
        }
        match frame["_tag"].as_str() {
            Some("Chunk") => {
                subscription.values.extend(
                    frame["values"]
                        .as_array()
                        .expect("chunk values")
                        .iter()
                        .cloned(),
                );
                let ack = json!({ "_tag": "Ack", "requestId": subscription.id });
                ws.send(Message::Text(ack.to_string().into()))
                    .await
                    .expect("ack");
            }
            Some("Exit") => subscription.exit = Some(frame["exit"].clone()),
            _ => {}
        }
    }
}

/// The first value of a stream, asserting one arrives.
async fn first_value(ws: &mut Ws, method: &str, payload: Value) -> (Subscription, Value) {
    let mut subscription = subscribe(ws, method, payload).await;
    pump(ws, &mut subscription, 1, Duration::from_secs(30)).await;
    let value = subscription.values.first().cloned().unwrap_or_else(|| {
        panic!(
            "case {method}: no first frame, exit {:?}",
            subscription.exit
        )
    });
    (subscription, value)
}

fn success(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Success", "case success, got {exit}");
    &exit["value"]
}

/// The typed error of a `Fail` exit.
fn failure(exit: &Value) -> &Value {
    assert_eq!(exit["_tag"], "Failure", "case failure, got {exit}");
    let cause = &exit["cause"][0];
    assert_eq!(cause["_tag"], "Fail", "case fail cause, got {exit}");
    &cause["error"]
}

fn is_defect(exit: &Value) -> bool {
    exit["_tag"] == "Failure" && exit["cause"][0]["_tag"] == "Die"
}

fn db(server: &Server) -> rusqlite::Connection {
    rusqlite::Connection::open(&server.db_path).expect("open db")
}

fn seed_thread(server: &Server, thread_id: &str, project_id: &str, payload: &Value) {
    db(server)
        .execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, \
             default_provider, runtime_mode, interaction_mode, created_at, updated_at, payload_json) \
             VALUES (?1, ?2, 'Thread', 'codex', 'full-access', 'default', ?3, ?3, ?4)",
            rusqlite::params![thread_id, project_id, AT, payload.to_string()],
        )
        .expect("thread");
}

fn seed_turn_item(
    server: &Server,
    item_id: &str,
    thread_id: &str,
    kind: &str,
    status: &str,
    provider_thread: Option<&str>,
    payload: &Value,
) {
    db(server)
        .execute(
            "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, thread_id, run_id, \
             node_id, provider_thread_id, ordinal, type, status, updated_at, payload_json) \
             VALUES (?1, ?2, 'run-1', 'node-1', ?3, 1, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                item_id,
                thread_id,
                provider_thread,
                kind,
                status,
                AT,
                payload.to_string()
            ],
        )
        .expect("turn item");
}

async fn create_project(ws: &mut Ws, project_id: &str, root: &Path) {
    let exit = call(
        ws,
        "projects.mutate",
        json!({
            "type": "project.create",
            "commandId": format!("create-{project_id}"),
            "projectId": project_id,
            "title": project_id,
            "workspaceRoot": root.display().to_string(),
        }),
    )
    .await;
    success(&exit);
}

fn write_settings(server: &Server, settings: &Value) {
    std::fs::write(server.state_dir.join("settings.json"), settings.to_string()).expect("settings");
}

// ── Module 2: review.* ───────────────────────────────────────────────

#[tokio::test]
async fn review_rpcs_read_real_git_history_and_reject_injection() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let cwd = server.repo.display().to_string();

    let commits = call(
        &mut ws,
        "review.getBranchCommits",
        json!({ "cwd": cwd, "baseRef": "main" }),
    )
    .await;
    let commits = success(&commits);
    let subjects: Vec<&str> = commits["commits"]
        .as_array()
        .expect("commits")
        .iter()
        .map(|commit| commit["subject"].as_str().expect("subject"))
        .collect();
    assert_eq!(subjects, vec!["add other", "add two"], "case {commits}");
    assert_eq!(commits["truncated"], false);
    assert_eq!(
        commits["commits"][0]["sha"].as_str().expect("sha").len(),
        40
    );

    let marker = server.home.path().join("injected-output");
    for base in [format!("--output={}", marker.display()), "a..b".to_owned()] {
        let injected = call(
            &mut ws,
            "review.getBranchCommits",
            json!({ "cwd": cwd, "baseRef": base }),
        )
        .await;
        assert_eq!(failure(&injected)["_tag"], "GitCommandError", "case {base}");
    }
    assert!(!marker.exists(), "case an option-looking ref reached git");

    let outside = call(&mut ws, "review.getDiffPreview", json!({ "cwd": "/" })).await;
    let outside = failure(&outside);
    assert_eq!(outside["_tag"], "VcsRepositoryDetectionError");
    assert!(
        outside["detail"]
            .as_str()
            .expect("detail")
            .contains("configured workspace root")
    );

    let preview = call(
        &mut ws,
        "review.getDiffPreview",
        json!({ "cwd": cwd, "baseRef": "main" }),
    )
    .await;
    let preview = success(&preview);
    let sources = preview["sources"].as_array().expect("sources");
    assert_eq!(sources.len(), 2, "case {preview}");
    let working = &sources[0];
    assert_eq!(working["kind"], "working-tree");
    let files: Vec<(&str, &str)> = working["files"]
        .as_array()
        .expect("files")
        .iter()
        .map(|file| {
            (
                file["path"].as_str().expect("path"),
                file["changeType"].as_str().expect("change type"),
            )
        })
        .collect();
    assert!(files.contains(&("file.txt", "change")), "case {files:?}");
    assert!(files.contains(&("new.txt", "new")), "case {files:?}");
    let diff = working["diff"].as_str().expect("diff");
    assert!(diff.contains("+three"), "case {diff}");
    assert!(diff.contains("+fresh"), "case untracked patch {diff}");
    assert_eq!(working["diffHash"].as_str().expect("hash").len(), 64);
    let range = &sources[1];
    assert_eq!(range["kind"], "branch-range");
    assert_eq!(range["baseRef"], "main");
    assert_eq!(range["headRef"], "feature");
    assert_eq!(range["mergeBase"].as_str().expect("merge base").len(), 40);
    assert!(
        range["diff"]
            .as_str()
            .expect("diff")
            .contains("+++ b/other.txt")
    );

    // P1-3: an untracked symlink is never followed out of the repository, and an oversized
    // untracked file is only read up to the review file cap.
    let outside_secret = server.home.path().join("outside-secret.txt");
    std::fs::write(&outside_secret, "TOP-SECRET-OUTSIDE\nsecond\nthird\n").expect("secret");
    std::os::unix::fs::symlink(&outside_secret, server.repo.join("leak.txt")).expect("symlink");
    let huge = vec![b'\n'; 5 * 1024 * 1024];
    std::fs::write(server.repo.join("huge.txt"), &huge).expect("huge");
    let guarded = call(
        &mut ws,
        "review.getDiffPreview",
        json!({ "cwd": cwd, "sourceKind": "working-tree" }),
    )
    .await;
    let guarded = success(&guarded);
    let working = &guarded["sources"][0];
    let file = |name: &str| {
        working["files"]
            .as_array()
            .expect("files")
            .iter()
            .find(|file| file["path"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("case {name} listed: {working}"))
    };
    assert_eq!(
        file("leak.txt")["additions"],
        1,
        "case the symlink is its target path"
    );
    assert_eq!(
        file("huge.txt")["additions"],
        4 * 1024 * 1024,
        "case reads stop at the cap"
    );
    assert!(
        !guarded.to_string().contains("TOP-SECRET-OUTSIDE"),
        "case the symlink target's contents never leave the server"
    );
    std::fs::remove_file(server.repo.join("leak.txt")).expect("cleanup");
    std::fs::remove_file(server.repo.join("huge.txt")).expect("cleanup");

    let metadata = call(
        &mut ws,
        "review.getDiffPreview",
        json!({ "cwd": cwd, "sourceKind": "working-tree", "metadataOnly": true, "trackedOnly": true }),
    )
    .await;
    let metadata = success(&metadata);
    assert_eq!(metadata["sources"].as_array().expect("sources").len(), 1);
    assert_eq!(metadata["sources"][0]["diff"], "");
    assert_eq!(metadata["sources"][0]["patchesDeferred"], true);
    assert_eq!(metadata["incomplete"], true);

    let head = git(&server.repo, &["rev-parse", "HEAD"]);
    let commit = call(
        &mut ws,
        "review.getDiffPreview",
        json!({ "cwd": cwd, "commitSha": head }),
    )
    .await;
    let commit = success(&commit);
    assert_eq!(commit["sources"][0]["kind"], "commit");
    assert_eq!(commit["sources"][0]["commitSubject"], "add other");
    let bad_sha = call(
        &mut ws,
        "review.getDiffPreview",
        json!({ "cwd": cwd, "commitSha": "--all" }),
    )
    .await;
    assert!(is_defect(&bad_sha), "case {bad_sha}");

    let contents = call(
        &mut ws,
        "review.getDiffFileContents",
        json!({
            "cwd": cwd, "sourceKind": "working-tree", "changeType": "change",
            "baseRef": null, "headRef": null, "oldPath": "file.txt", "newPath": "file.txt",
        }),
    )
    .await;
    let contents = success(&contents);
    assert_eq!(contents["oldContents"], "one\ntwo\n");
    assert_eq!(contents["newContents"], "one\ntwo\nthree\n");

    let ranged = call(
        &mut ws,
        "review.getDiffFileContents",
        json!({
            "cwd": cwd, "sourceKind": "branch-range", "changeType": "change",
            "baseRef": "main", "headRef": "feature", "oldPath": "file.txt", "newPath": "file.txt",
        }),
    )
    .await;
    let ranged = success(&ranged);
    assert_eq!(ranged["oldContents"], "one\n");
    assert_eq!(ranged["newContents"], "one\ntwo\n");

    for (old, new) in [
        ("../../etc/passwd", "file.txt"),
        ("file.txt", "/etc/passwd"),
    ] {
        let escape = call(
            &mut ws,
            "review.getDiffFileContents",
            json!({
                "cwd": cwd, "sourceKind": "working-tree", "changeType": "change",
                "baseRef": null, "headRef": null, "oldPath": old, "newPath": new,
            }),
        )
        .await;
        assert_eq!(
            failure(&escape)["_tag"],
            "GitCommandError",
            "case {old} {new}"
        );
    }
    std::os::unix::fs::symlink("/etc/hostname", server.repo.join("link.txt")).expect("symlink");
    let symlinked = call(
        &mut ws,
        "review.getDiffFileContents",
        json!({
            "cwd": cwd, "sourceKind": "working-tree", "changeType": "new",
            "baseRef": null, "headRef": null, "oldPath": "link.txt", "newPath": "link.txt",
        }),
    )
    .await;
    assert_eq!(
        failure(&symlinked)["_tag"],
        "GitCommandError",
        "case symlink escape"
    );

    let denied = call(
        &mut connect(&server, &server.read_only).await,
        "review.getDiffPreview",
        json!({ "cwd": cwd }),
    )
    .await;
    assert_eq!(failure(&denied)["_tag"], "EnvironmentAuthorizationError");
}

// ── Module 2: workspace.* ────────────────────────────────────────────

#[tokio::test]
async fn workspace_folders_task_folders_and_layout_approvals_persist() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let root = server.home.path().join("multi");
    init_repo(&root.join("repo-a"));
    init_repo(&root.join("repo-b"));
    std::fs::create_dir_all(root.join("plain")).expect("plain");
    std::fs::create_dir_all(root.join(".hidden")).expect("hidden");
    let root = std::fs::canonicalize(&root).expect("root");
    std::fs::write(
        root.join("t3.json"),
        json!({ "worktreeLayout": { "create": "./layout.sh create" } }).to_string(),
    )
    .expect("t3.json");
    create_project(&mut ws, "project-multi", &root).await;

    let scanned = call(
        &mut ws,
        "workspace.scanFolders",
        json!({ "workspaceRoot": root.display().to_string() }),
    )
    .await;
    let scanned = success(&scanned);
    assert_eq!(scanned["codeWorkspaceFile"], Value::Null);
    let names: Vec<(&str, bool, &str)> = scanned["folders"]
        .as_array()
        .expect("folders")
        .iter()
        .map(|folder| {
            (
                folder["name"].as_str().expect("name"),
                folder["isGitRepository"].as_bool().expect("git"),
                folder["source"].as_str().expect("source"),
            )
        })
        .collect();
    assert_eq!(
        names,
        vec![
            ("plain", false, "child"),
            ("repo-a", true, "child"),
            ("repo-b", true, "child")
        ]
    );
    std::fs::write(
        root.join("team.code-workspace"),
        "{ // folders\n \"folders\": [{ \"path\": \"repo-b\", \"name\": \"B\" }, { \"path\": \"../../../etc/nope\" },],\n}",
    )
    .expect("code-workspace");
    let from_file = call(
        &mut ws,
        "workspace.scanFolders",
        json!({ "workspaceRoot": root.display().to_string() }),
    )
    .await;
    let from_file = success(&from_file);
    assert_eq!(from_file["folders"].as_array().expect("folders").len(), 1);
    assert_eq!(from_file["folders"][0]["name"], "B");
    assert_eq!(from_file["folders"][0]["source"], "code-workspace");
    let relative = call(
        &mut ws,
        "workspace.scanFolders",
        json!({ "workspaceRoot": "relative/path" }),
    )
    .await;
    assert_eq!(failure(&relative)["_tag"], "WorkspaceFoldersError");

    let listed = call(
        &mut ws,
        "workspace.listFolders",
        json!({ "projectId": "project-multi" }),
    )
    .await;
    let listed = success(&listed);
    let discovered: Vec<&str> = listed["folders"]
        .as_array()
        .expect("folders")
        .iter()
        .map(|folder| folder["name"].as_str().expect("name"))
        .collect();
    assert_eq!(discovered, vec!["repo-a", "repo-b"]);
    assert_eq!(listed["folders"][0]["state"], "git");
    assert_eq!(listed["folders"][0]["hasCommits"], false);
    let unknown = call(
        &mut ws,
        "workspace.listFolders",
        json!({ "projectId": "project-missing" }),
    )
    .await;
    assert_eq!(failure(&unknown)["_tag"], "WorkspaceFoldersError");

    let commands = call(
        &mut ws,
        "workspace.layoutCommands",
        json!({ "projectId": "project-multi" }),
    )
    .await;
    assert_eq!(
        success(&commands)["commands"],
        json!([{ "kind": "create", "command": "./layout.sh create", "approved": false }])
    );
    let approved = call(
        &mut ws,
        "workspace.approveLayoutCommands",
        json!({ "projectId": "project-multi", "approvals": [{ "kind": "create", "command": "./layout.sh create" }] }),
    )
    .await;
    assert_eq!(success(&approved)["commands"][0]["approved"], true);
    let stored: i64 = db(&server)
        .query_row(
            "SELECT COUNT(*) FROM layout_command_approvals WHERE project_id = 'project-multi'",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(stored, 1, "case approval persisted");
    std::fs::write(
        root.join("t3.json"),
        json!({ "worktreeLayout": { "create": "./layout.sh create --force" } }).to_string(),
    )
    .expect("t3.json");
    let changed = call(
        &mut ws,
        "workspace.layoutCommands",
        json!({ "projectId": "project-multi" }),
    )
    .await;
    assert_eq!(
        success(&changed)["commands"][0]["approved"],
        false,
        "case a changed command asks again"
    );
    let withdrawn = call(
        &mut ws,
        "workspace.approveLayoutCommands",
        json!({ "projectId": "project-multi", "approvals": [{ "kind": "create", "command": null }] }),
    )
    .await;
    assert_eq!(success(&withdrawn)["commands"][0]["approved"], false);
    let bad_kind = call(
        &mut ws,
        "workspace.approveLayoutCommands",
        json!({ "projectId": "project-multi", "approvals": [{ "kind": "rm -rf", "command": "x" }] }),
    )
    .await;
    assert!(is_defect(&bad_kind), "case {bad_kind}");

    let none = call(
        &mut ws,
        "workspace.taskFolder",
        json!({ "worktreePath": root.join("repo-a").display().to_string() }),
    )
    .await;
    assert_eq!(success(&none)["taskFolder"], Value::Null);
    let task_root = server.home.path().join("worktrees").join("task-1");
    std::fs::create_dir_all(task_root.join("project")).expect("task root");
    let task_root = std::fs::canonicalize(task_root).expect("task root");
    db(&server)
        .execute(
            "INSERT INTO task_folders (root, real_root, project_id, project_root, anchor, \
             project_path, project_is_worktree, repositories_json, created_at) \
             VALUES (?1, ?1, 'project-multi', ?2, ?2, ?3, 0, '[]', ?4)",
            rusqlite::params![
                task_root.display().to_string(),
                root.display().to_string(),
                task_root.join("project").display().to_string(),
                AT
            ],
        )
        .expect("task folder");
    let found = call(
        &mut ws,
        "workspace.taskFolder",
        json!({ "worktreePath": task_root.join("project/deep/path").display().to_string() }),
    )
    .await;
    let found = success(&found);
    assert_eq!(found["taskFolder"]["projectId"], "project-multi");
    assert_eq!(found["taskFolder"]["projectIsWorktree"], false);

    seed_thread(
        &server,
        "thread-task",
        "project-multi",
        &json!({ "worktreePath": task_root.join("project").display().to_string(), "branch": "t3/task" }),
    );
    let foreign = call(
        &mut ws,
        "workspace.addTaskFolderRepository",
        json!({ "threadId": "thread-task", "repositoryPath": "/etc" }),
    )
    .await;
    assert_eq!(failure(&foreign)["_tag"], "TaskFolderError");

    // P1-2: a tracked folder that is a symlink out of the project is resolved before the prefix
    // check, so no worktree of the outside repository is made.
    let outside_repo = server.home.path().join("outside-repo");
    init_repo(&outside_repo);
    let linked = root.join("linked");
    std::os::unix::fs::symlink(&outside_repo, &linked).expect("symlink");
    db(&server)
        .execute(
            "UPDATE projection_projects SET tracked_folders_json = ?1 WHERE project_id = 'project-multi'",
            [json!([{ "path": linked.display().to_string() }]).to_string()],
        )
        .expect("tracked folders");
    let escaped = call(
        &mut ws,
        "workspace.addTaskFolderRepository",
        json!({ "threadId": "thread-task", "repositoryPath": linked.display().to_string() }),
    )
    .await;
    let escaped = failure(&escaped);
    assert_eq!(escaped["_tag"], "TaskFolderError", "case {escaped}");
    assert_eq!(escaped["operation"], "add-repository");
    assert!(
        !task_root.join("linked").exists(),
        "case no outside worktree"
    );
    std::fs::remove_file(&linked).expect("cleanup");

    // P1-2: ref and git failures are the task folder's own error, not a git command error.
    seed_thread(
        &server,
        "thread-badref",
        "project-multi",
        &json!({ "worktreePath": task_root.join("project").display().to_string(), "branch": "bad..ref" }),
    );
    let bad_ref = call(
        &mut ws,
        "workspace.addTaskFolderRepository",
        json!({ "threadId": "thread-badref", "repositoryPath": root.join("repo-b").display().to_string() }),
    )
    .await;
    let bad_ref = failure(&bad_ref);
    assert_eq!(bad_ref["_tag"], "TaskFolderError", "case {bad_ref}");
    assert_eq!(bad_ref["operation"], "add-repository");

    std::fs::write(root.join("repo-a/a.txt"), "a\n").expect("write");
    git(&root.join("repo-a"), &["add", "."]);
    git(&root.join("repo-a"), &["commit", "--quiet", "-m", "a"]);
    let added = call(
        &mut ws,
        "workspace.addTaskFolderRepository",
        json!({ "threadId": "thread-task", "repositoryPath": root.join("repo-a").display().to_string() }),
    )
    .await;
    let added = success(&added);
    let worktree = task_root.join("repo-a");
    assert_eq!(
        added["repositories"][0]["worktreePath"],
        worktree.display().to_string()
    );
    assert!(
        worktree.join("a.txt").is_file(),
        "case the worktree was checked out"
    );
    assert_eq!(git(&worktree, &["branch", "--show-current"]), "t3/task");
}

// ── Module 2: projectClone.* + subscribeProjectClones ────────────────

/// Serves `root` over the git "dumb" HTTP protocol, confined to `root`.
async fn serve_dumb_http(root: PathBuf) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("address");
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let root = root.clone();
            tokio::spawn(async move {
                let mut buffer = vec![0_u8; 8192];
                let Ok(read) = stream.read(&mut buffer).await else {
                    return;
                };
                let head = String::from_utf8_lossy(&buffer[..read]).into_owned();
                let path = head
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .split('?')
                    .next()
                    .unwrap_or("/")
                    .trim_start_matches('/')
                    .to_owned();
                let file = root.join(&path);
                let body = std::fs::canonicalize(&file)
                    .ok()
                    .filter(|real| real.starts_with(&root))
                    .and_then(|real| std::fs::read(real).ok());
                let response = match body {
                    Some(body) => {
                        let mut response = format!(
                            "HTTP/1.0 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes();
                        response.extend(body);
                        response
                    }
                    None => {
                        b"HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    }
                };
                let _ = stream.write_all(&response).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    addr
}

async fn wait_for_clone_phase(
    ws: &mut Ws,
    subscription: &mut Subscription,
    project: &str,
    phase: &str,
) -> Value {
    for _ in 0..120 {
        if let Some(entry) = subscription.values.iter().rev().find_map(|list| {
            list.as_array()?
                .iter()
                .find(|entry| entry["projectId"] == project)
                .cloned()
        }) && entry["phase"] == phase
        {
            return entry;
        }
        let wanted = subscription.values.len() + 1;
        pump(ws, subscription, wanted, Duration::from_millis(500)).await;
    }
    panic!(
        "case {project} never reached {phase}: {:?}",
        subscription.values.last()
    );
}

#[tokio::test]
async fn project_clone_runs_real_git_and_rejects_unsafe_sources() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let mut watcher = connect(&server, &server.full).await;
    let (mut clones, first) = first_value(&mut watcher, "subscribeProjectClones", json!({})).await;
    assert_eq!(first, json!([]), "case initial clone list");

    let parent = std::fs::canonicalize(server.home.path()).expect("home");
    for (url, why) in [
        ("ext::sh -c touch% /tmp/wave4e-pwned", "ext transport"),
        ("--upload-pack=touch /tmp/x", "option injection"),
        ("file:///etc", "local file scheme"),
        ("/srv/repo.git", "bare local path"),
        ("git@-oProxyCommand=x:o/r", "ssh option host"),
        ("ssh://-oProxyCommand=x@host/o/r", "ssh option user"),
    ] {
        let exit = call(
            &mut ws,
            "projectClone.start",
            json!({
                "projectId": "project-bad", "title": "Bad", "createdAt": AT,
                "remoteUrl": url, "destinationPath": parent.join("bad").display().to_string(),
            }),
        )
        .await;
        assert_eq!(
            failure(&exit)["_tag"],
            "SourceControlRepositoryError",
            "case {why}"
        );
    }
    assert!(
        !parent.join("bad").exists(),
        "case a refused clone left a folder"
    );
    std::fs::create_dir_all(parent.join("occupied")).expect("occupied");
    std::fs::write(parent.join("occupied/file"), "x").expect("occupied file");
    for destination in [
        parent.join("occupied").display().to_string(),
        "relative/dir".to_owned(),
        format!("{}/../escape", parent.display()),
    ] {
        let exit = call(
            &mut ws,
            "projectClone.start",
            json!({
                "projectId": "project-bad", "title": "Bad", "createdAt": AT,
                "remoteUrl": "https://example.invalid/o/r.git", "destinationPath": destination,
            }),
        )
        .await;
        assert_eq!(
            failure(&exit)["_tag"],
            "SourceControlRepositoryError",
            "case destination {destination}"
        );
    }

    // A real clone over the dumb HTTP protocol from a bare repository bare_root on loopback.
    let bare_root = parent.join("bare_root");
    std::fs::create_dir_all(&bare_root).expect("bare_root");
    let source = parent.join("source");
    init_repo(&source);
    std::fs::write(source.join("README.md"), "cloned\n").expect("write");
    git(&source, &["add", "."]);
    git(&source, &["commit", "--quiet", "-m", "init"]);
    git(
        &parent,
        &[
            "clone",
            "--quiet",
            "--bare",
            &source.display().to_string(),
            &bare_root.join("repo.git").display().to_string(),
        ],
    );
    git(&bare_root.join("repo.git"), &["update-server-info"]);
    let addr = serve_dumb_http(std::fs::canonicalize(&bare_root).expect("bare_root")).await;
    let destination = parent.join("cloned");
    let started = call(
        &mut ws,
        "projectClone.start",
        json!({
            "projectId": "project-clone", "title": "Cloned", "createdAt": AT,
            "remoteUrl": format!("http://{addr}/repo.git"),
            "destinationPath": destination.display().to_string(),
        }),
    )
    .await;
    let started = success(&started);
    assert_eq!(started["projectId"], "project-clone");
    assert_eq!(started["cwd"], destination.display().to_string());
    let done = wait_for_clone_phase(&mut watcher, &mut clones, "project-clone", "done").await;
    assert_eq!(done["percent"], 100);
    assert_eq!(done["error"], Value::Null);
    assert!(done["endedAt"].is_string());
    assert_eq!(
        std::fs::read_to_string(destination.join("README.md")).expect("cloned file"),
        "cloned\n"
    );
    let project_root: String = db(&server)
        .query_row(
            "SELECT workspace_root FROM projection_projects WHERE project_id = 'project-clone'",
            [],
            |row| row.get(0),
        )
        .expect("project row");
    assert_eq!(project_root, destination.display().to_string());
    let cancel_done = call(
        &mut ws,
        "projectClone.cancel",
        json!({ "projectId": "project-clone" }),
    )
    .await;
    assert_eq!(
        success(&cancel_done)["applied"],
        false,
        "case a finished clone cannot be cancelled"
    );

    // An unreachable remote fails, empties its folder, and can be retried. P0-2: the
    // credentials in its address reach git but never a client.
    let failing = parent.join("failing");
    let started = call(
        &mut ws,
        "projectClone.start",
        json!({
            "projectId": "project-fail", "title": "Fail", "createdAt": AT,
            "remoteUrl": "http://alice:s3cr3t-pass@127.0.0.1:9/missing.git?access_token=q-t0ken",
            "destinationPath": failing.display().to_string(),
        }),
    )
    .await;
    let started = success(&started);
    assert_eq!(started["remoteUrl"], "http://127.0.0.1:9/missing.git");
    let failed = wait_for_clone_phase(&mut watcher, &mut clones, "project-fail", "failed").await;
    assert_eq!(failed["remoteUrl"], "http://127.0.0.1:9/missing.git");
    for frame in &clones.values {
        let text = frame.to_string();
        assert!(
            !text.contains("s3cr3t-pass") && !text.contains("alice") && !text.contains("q-t0ken"),
            "case a clone frame carries credentials: {text}"
        );
    }
    assert!(
        failed["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "case {failed}"
    );
    assert_eq!(
        std::fs::read_dir(&failing).expect("failing dir").count(),
        0,
        "case a failed clone leaves an empty folder"
    );
    let duplicate = call(
        &mut ws,
        "projectClone.start",
        json!({
            "projectId": "project-clone-2", "title": "Again", "createdAt": AT,
            "remoteUrl": format!("http://{addr}/repo.git"),
            "destinationPath": destination.display().to_string(),
        }),
    )
    .await;
    assert_eq!(
        failure(&duplicate)["_tag"],
        "SourceControlRepositoryError",
        "case non-empty destination"
    );
    let retried = call(
        &mut ws,
        "projectClone.retry",
        json!({ "projectId": "project-fail" }),
    )
    .await;
    assert_eq!(success(&retried)["applied"], true);
    wait_for_clone_phase(&mut watcher, &mut clones, "project-fail", "failed").await;
    let unknown = call(
        &mut ws,
        "projectClone.retry",
        json!({ "projectId": "project-none" }),
    )
    .await;
    assert_eq!(success(&unknown)["applied"], false);
}

// ── Module 3: subscriptions ──────────────────────────────────────────

#[tokio::test]
async fn subscriptions_answer_snapshot_frames_and_stay_live() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let cwd = server.repo.display().to_string();

    let (_, access) = first_value(&mut ws, "subscribeAuthAccess", json!({})).await;
    assert_eq!(access["version"], 1);
    assert_eq!(access["type"], "snapshot");
    let sessions = access["payload"]["clientSessions"]
        .as_array()
        .expect("sessions");
    assert!(sessions.len() >= 2, "case {access}");
    assert_eq!(
        sessions
            .iter()
            .filter(|session| session["current"] == true)
            .count(),
        1,
        "case exactly the caller is current"
    );
    assert!(access["payload"]["pairingLinks"].is_array());

    let (_, servers) = first_value(&mut ws, "subscribeDiscoveredLocalServers", json!({})).await;
    assert!(servers["servers"].is_array(), "case {servers}");
    assert_eq!(servers["configuredUrlProbing"], true);
    assert!(servers["scannedAt"].is_string());
    let too_many: Vec<String> = (0..33)
        .map(|port| format!("http://localhost:{}", 3000 + port))
        .collect();
    let mut rejected = subscribe(
        &mut ws,
        "subscribeDiscoveredLocalServers",
        json!({ "configuredUrls": too_many }),
    )
    .await;
    pump(&mut ws, &mut rejected, 1, Duration::from_secs(10)).await;
    assert!(
        rejected.exit.as_ref().is_some_and(is_defect),
        "case {:?}",
        rejected.exit
    );

    let theme = json!({ "appearance": "dark", "colors": { "--bg": "#101010", "--fg": "rgb(250, 250, 250)" } });
    let (_, registered) = first_value(
        &mut ws,
        "subscribeHtmlPreviewTheme",
        json!({ "threadId": "thread-1", "theme": theme }),
    )
    .await;
    assert_eq!(registered, Value::Bool(true));
    let mut bad_theme = subscribe(
        &mut ws,
        "subscribeHtmlPreviewTheme",
        json!({ "threadId": "thread-1", "theme": { "appearance": "dark", "colors": { "--bg": "url(javascript:x)" } } }),
    )
    .await;
    pump(&mut ws, &mut bad_theme, 1, Duration::from_secs(10)).await;
    assert!(
        bad_theme.exit.as_ref().is_some_and(is_defect),
        "case {:?}",
        bad_theme.exit
    );

    let mut preview = subscribe(&mut ws, "subscribePreviewEvents", json!({})).await;
    pump(&mut ws, &mut preview, 1, Duration::from_millis(300)).await;
    assert!(
        preview.exit.is_none() && preview.values.is_empty(),
        "case the event relay stays open"
    );

    let (_, clones) = first_value(&mut ws, "subscribeProjectClones", json!({})).await;
    assert_eq!(clones, json!([]));

    let (_, telemetry) = first_value(&mut ws, "subscribeResourceTelemetry", json!({})).await;
    let server_process = &telemetry["processes"][0];
    assert_eq!(server_process["category"], "server", "case {telemetry}");
    assert_eq!(server_process["identity"]["pid"], std::process::id());
    assert!(
        server_process["residentBytes"]
            .as_u64()
            .is_some_and(|bytes| bytes > 0)
    );
    assert_eq!(telemetry["health"]["native"]["status"], "healthy");
    assert_eq!(telemetry["speedLimitPercent"]["_tag"], "None");

    // P0-1: a child's argv (tokens, API keys) never reaches the wire; only its name does.
    let mut child = std::process::Command::new("sh")
        .args([
            "-c",
            "echo ready; sleep 30",
            "--api-key=t3-wave4e-argv-secret",
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("child");
    // `ready` means `sh` has exec'd, so its argv is the one under test.
    let mut ready = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(child.stdout.take().expect("stdout")),
        &mut ready,
    )
    .expect("ready");
    let cmdline = std::fs::read(format!("/proc/{}/cmdline", child.id())).expect("cmdline");
    assert!(
        String::from_utf8_lossy(&cmdline).contains("t3-wave4e-argv-secret"),
        "case the secret is really in the child's argv"
    );
    let (_, sampled) = first_value(&mut ws, "subscribeResourceTelemetry", json!({})).await;
    let sampled_child = sampled["processes"]
        .as_array()
        .expect("processes")
        .iter()
        .find(|process| process["identity"]["pid"] == child.id())
        .cloned()
        .unwrap_or_else(|| panic!("case the child is sampled: {sampled}"));
    assert_eq!(sampled_child["command"], sampled_child["name"]);
    assert!(
        !sampled.to_string().contains("t3-wave4e-argv-secret"),
        "case argv leaked: {sampled_child}"
    );
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        telemetry["groups"]["backend"]["processCount"],
        telemetry["processes"].as_array().expect("processes").len()
    );

    let (_, terminals) = first_value(&mut ws, "subscribeTerminalMetadata", json!({})).await;
    assert_eq!(terminals, json!({ "type": "snapshot", "terminals": [] }));

    let (_, setup) = first_value(
        &mut ws,
        "subscribeWorktreeSetup",
        json!({ "threadId": "thread-1" }),
    )
    .await;
    assert_eq!(setup, Value::Null);
    let cancelled = call(
        &mut ws,
        "worktreeSetup.cancel",
        json!({ "threadId": "thread-1" }),
    )
    .await;
    assert_eq!(success(&cancelled)["cancelled"], false);

    let mut branch_ws = connect(&server, &server.full).await;
    let (mut branch, first_branch) =
        first_value(&mut branch_ws, "subscribeVcsBranch", json!({ "cwd": cwd })).await;
    assert_eq!(
        first_branch,
        json!({ "refName": "feature", "isRepo": true })
    );
    let mut status_ws = connect(&server, &server.full).await;
    let (mut status, first_status) =
        first_value(&mut status_ws, "subscribeVcsStatus", json!({ "cwd": cwd })).await;
    assert_eq!(first_status["_tag"], "snapshot");
    assert_eq!(first_status["local"]["isRepo"], true);
    assert_eq!(first_status["local"]["refName"], "feature");
    assert_eq!(first_status["local"]["hasWorkingTreeChanges"], true);
    assert!(
        first_status["remote"]["aheadCount"].is_u64(),
        "case {first_status}"
    );
    assert!(
        first_status["local"].get("aheadCount").is_none(),
        "case local and remote halves split"
    );

    git(&server.repo, &["stash", "--include-untracked", "--quiet"]);
    git(&server.repo, &["switch", "--quiet", "main"]);
    pump(&mut branch_ws, &mut branch, 2, Duration::from_secs(20)).await;
    assert_eq!(
        branch.values.get(1),
        Some(&json!({ "refName": "main", "isRepo": true })),
        "case live branch change"
    );
    pump(&mut status_ws, &mut status, 2, Duration::from_secs(20)).await;
    let update = status.values.get(1).expect("a live status update");
    assert_eq!(update["_tag"], "localUpdated", "case {update}");
    assert_eq!(update["local"]["refName"], "main");

    let mut not_repo = subscribe(&mut ws, "subscribeVcsStatus", json!({ "cwd": "   " })).await;
    pump(&mut ws, &mut not_repo, 1, Duration::from_secs(10)).await;
    assert!(
        not_repo.exit.as_ref().is_some_and(is_defect),
        "case blank cwd"
    );

    let mut denied_ws = connect(&server, &server.read_only).await;
    let mut denied = subscribe(&mut denied_ws, "subscribeAuthAccess", json!({})).await;
    pump(&mut denied_ws, &mut denied, 1, Duration::from_secs(10)).await;
    let exit = denied.exit.expect("denied exit");
    assert_eq!(failure(&exit)["_tag"], "EnvironmentAuthorizationError");
}

// ── Module 1: provider.* / ACP Registry / updates ───────────────────

const FAKE_ACP_AGENT: &str = r#"
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    if "id" not in message:
        continue
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True,
            "sessionCapabilities": {"list": {}, "delete": {}}, "providers": {}, "auth": {"logout": {}}}}
    elif method == "session/list":
        cwd = message["params"]["cwd"]
        result = {"sessions": [{"sessionId": "s-1", "cwd": cwd, "title": "First", "updatedAt": "2026-01-01T00:00:00Z"},
                               {"sessionId": "  ", "cwd": cwd}], "nextCursor": "page-2"}
    elif method == "session/delete":
        result = {} if message["params"]["sessionId"] == "s-1" else None
        if result is None:
            sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32602, "message": "unknown session"}}) + "\n")
            sys.stdout.flush()
            continue
    elif method == "providers/list":
        result = {"providers": [{"id": "openai", "supported": ["openai-chat"], "required": False,
                                 "current": {"apiType": "openai-chat", "baseUrl": "https://api.example.com"}}]}
    elif method in ("providers/set", "providers/disable", "auth/logout"):
        result = {}
    else:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32601, "message": "no"}}) + "\n")
        sys.stdout.flush()
        continue
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}) + "\n")
    sys.stdout.flush()
"#;

#[tokio::test]
async fn provider_setup_acp_registry_and_updates_answer_like_ts() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;

    let start = call(
        &mut ws,
        "provider.auth.start",
        json!({ "instanceId": "codex" }),
    )
    .await;
    let start = failure(&start);
    assert_eq!(start["_tag"], "ProviderSetupError");
    assert_eq!(
        start["detail"],
        "This provider does not support sign-in in T3 Code."
    );
    assert_eq!(start["operation"], "start");
    let ghost = call(
        &mut ws,
        "provider.auth.logout",
        json!({ "instanceId": "ghost" }),
    )
    .await;
    assert_eq!(
        failure(&ghost)["detail"],
        "This provider instance is no longer available."
    );
    let injected = call(
        &mut ws,
        "provider.auth.cancel",
        json!({ "instanceId": "../codex", "flowId": "f" }),
    )
    .await;
    assert!(is_defect(&injected), "case {injected}");
    for (method, payload) in [
        (
            "provider.auth.respond",
            json!({ "instanceId": "codex", "flowId": "f", "interactionId": "i", "response": { "type": "browser", "action": "accept" } }),
        ),
        (
            "provider.auth.complete",
            json!({ "instanceId": "codex", "flowId": "f", "callbackUrl": "http://localhost/cb" }),
        ),
        (
            "provider.auth.removeMethod",
            json!({ "instanceId": "codex", "methodId": "m" }),
        ),
        (
            "provider.chatgpt.reconnect-profile",
            json!({ "instanceId": "codex", "methodId": "m" }),
        ),
    ] {
        let exit = call(&mut ws, method, payload).await;
        assert_eq!(
            failure(&exit)["_tag"],
            "ProviderSetupError",
            "case {method}"
        );
    }
    let (_, auth_state) = first_value(
        &mut ws,
        "provider.auth.subscribe",
        json!({ "instanceId": "codex" }),
    )
    .await;
    assert_eq!(auth_state["instanceId"], "codex");
    assert_eq!(auth_state["phase"], "idle");
    assert_eq!(auth_state["credentialOwner"], "provider");

    let install = call(
        &mut ws,
        "provider.install.start",
        json!({ "instanceId": "claudeAgent" }),
    )
    .await;
    assert_eq!(
        failure(&install)["detail"],
        "Managed installation is not available for this provider instance."
    );
    let codex_install = call(
        &mut ws,
        "provider.install.start",
        json!({ "instanceId": "codex" }),
    )
    .await;
    assert_eq!(
        failure(&codex_install)["detail"],
        "Choose managed setup to install Codex in T3 Code."
    );
    write_settings(
        &server,
        &json!({ "providerInstances": { "codex": { "driver": "codex", "config": { "setupMode": "managed" } } } }),
    );
    let managed_tools = server.home.path().join("tools").join("codex").join("bin");
    std::fs::create_dir_all(&managed_tools).expect("tools");
    std::fs::write(
        managed_tools.join("codex"),
        "#!/bin/sh\necho codex-cli 9.8.7\n",
    )
    .expect("fake codex");
    std::fs::set_permissions(
        managed_tools.join("codex"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .expect("chmod");
    let (_, install_state) = first_value(
        &mut ws,
        "provider.install.subscribe",
        json!({ "instanceId": "codex" }),
    )
    .await;
    assert_eq!(install_state["driver"], "codex");
    assert_eq!(install_state["installedVersion"], "9.8.7");
    assert_eq!(install_state["source"], "managed");
    assert_eq!(install_state["canRemove"], true);
    let removed = call(
        &mut ws,
        "provider.install.remove",
        json!({ "instanceId": "codex" }),
    )
    .await;
    assert_eq!(success(&removed)["canRemove"], false);
    assert!(
        !managed_tools.exists(),
        "case the managed install was removed"
    );
    let removed_again = call(
        &mut ws,
        "provider.install.remove",
        json!({ "instanceId": "codex" }),
    )
    .await;
    assert_eq!(failure(&removed_again)["_tag"], "ProviderSetupError");

    let credit = call(
        &mut ws,
        "provider.consumeResetCredit",
        json!({ "instanceId": "ghost" }),
    )
    .await;
    assert_eq!(failure(&credit)["detail"], "Provider instance not found.");
    let credit = call(
        &mut ws,
        "provider.consumeResetCredit",
        json!({ "instanceId": "codex" }),
    )
    .await;
    assert_eq!(
        failure(&credit)["detail"],
        "This provider does not bank reset credits."
    );
    let feedback = call(
        &mut ws,
        "provider.uploadFeedback",
        json!({ "threadId": "thread-none" }),
    )
    .await;
    assert_eq!(failure(&feedback)["_tag"], "ProviderUploadFeedbackError");
    seed_thread(&server, "thread-feedback", "project-x", &json!({}));
    let feedback = call(
        &mut ws,
        "provider.uploadFeedback",
        json!({ "threadId": "thread-feedback" }),
    )
    .await;
    assert_eq!(
        failure(&feedback)["cause"],
        "No provider session has run in this thread yet."
    );
    let sign_in = call(
        &mut ws,
        "provider.mcpSignIn.start",
        json!({ "threadId": "thread-feedback", "providerThreadId": "pt-none", "server": "docs" }),
    )
    .await;
    assert_eq!(failure(&sign_in)["_tag"], "ProviderMcpSignInError");

    let unavailable = call(
        &mut ws,
        "server.searchAcpRegistry",
        json!({ "query": "dev" }),
    )
    .await;
    assert_eq!(failure(&unavailable)["reason"], "registry_unavailable");
    let target = format!(
        "{}-{}",
        if std::env::consts::OS == "macos" {
            "darwin"
        } else {
            std::env::consts::OS
        },
        std::env::consts::ARCH
    );
    let cache = server.home.path().join("caches").join("acp-registry");
    std::fs::create_dir_all(&cache).expect("cache");
    std::fs::write(
        cache.join("registry.json"),
        json!({ "agents": [
            { "id": "devin", "name": "Devin", "version": "1.0.0", "description": "Agent",
              "distribution": { "binary": { target.clone(): { "archive": "https://x/devin.tgz", "cmd": "./devin", "sha256": "ab" } } } },
            { "id": "other", "name": "Other", "version": "2.0.0", "description": "Not for this host",
              "distribution": { "binary": { "plan9-mips": { "archive": "https://x", "cmd": "./o" } } } },
            { "id": "../evil", "name": "Evil", "version": "1", "description": "", "distribution": {} },
        ] })
        .to_string(),
    )
    .expect("registry cache");
    let found = call(
        &mut ws,
        "server.searchAcpRegistry",
        json!({ "query": "dev", "limit": 5 }),
    )
    .await;
    let found = success(&found);
    assert_eq!(
        found["agents"].as_array().expect("agents").len(),
        1,
        "case {found}"
    );
    assert_eq!(found["agents"][0]["id"], "devin");
    assert_eq!(found["agents"][0]["integrity"], "sha256");
    assert_eq!(found["agents"][0]["distribution"], "binary");
    let not_prepared = call(
        &mut ws,
        "server.prepareAcpRegistryAgent",
        json!({ "agentId": "devin" }),
    )
    .await;
    assert_eq!(failure(&not_prepared)["reason"], "download_failed");
    let missing = call(
        &mut ws,
        "server.prepareAcpRegistryAgent",
        json!({ "agentId": "nobody" }),
    )
    .await;
    assert_eq!(failure(&missing)["reason"], "agent_not_found");
    let traversal = call(
        &mut ws,
        "server.uninstallAcpRegistryManagedBinary",
        json!({ "agentId": "../etc" }),
    )
    .await;
    assert!(is_defect(&traversal), "case {traversal}");
    // TS layout: `<tools>/<agentId>/<version>/<platform-target>`.
    let agent_root = server.home.path().join("tools").join("devin");
    let tools = agent_root.join("1.0.0").join(&target);
    std::fs::create_dir_all(&tools).expect("tools");
    let prepared = call(
        &mut ws,
        "server.prepareAcpRegistryAgent",
        json!({ "agentId": "devin" }),
    )
    .await;
    assert_eq!(success(&prepared)["prepared"], true);

    // P1-4: a saved instance that still runs the agent keeps its binary.
    write_settings(
        &server,
        &json!({ "providerInstances": { "acpDevin": { "driver": "acpRegistry", "config": { "agentId": " devin " } } } }),
    );
    let referenced = call(
        &mut ws,
        "server.uninstallAcpRegistryManagedBinary",
        json!({ "agentId": "devin" }),
    )
    .await;
    assert_eq!(success(&referenced)["removed"], false);
    assert!(tools.is_dir(), "a referenced agent's binary stays");
    write_settings(&server, &json!({}));

    // P1-4: only platform-target folders go; anything else under the version stays.
    let keep = agent_root.join("1.0.0").join("npm");
    std::fs::create_dir_all(&keep).expect("npm install");
    let uninstalled = call(
        &mut ws,
        "server.uninstallAcpRegistryManagedBinary",
        json!({ "agentId": "devin" }),
    )
    .await;
    assert_eq!(success(&uninstalled)["removed"], true);
    assert!(!tools.exists());
    assert!(
        keep.is_dir(),
        "non-platform folders are not the binary cache"
    );
    std::fs::remove_dir(&keep).expect("cleanup");
    std::fs::remove_dir(agent_root.join("1.0.0")).expect("cleanup");

    // P1-4: an agent id equal to a managed provider folder never wipes that provider's install.
    let codex_install = server.home.path().join("tools").join("codex").join("bin");
    std::fs::create_dir_all(&codex_install).expect("codex install");
    std::fs::write(codex_install.join("codex"), "#!/bin/sh\n").expect("codex binary");
    let codex = call(
        &mut ws,
        "server.uninstallAcpRegistryManagedBinary",
        json!({ "agentId": "codex" }),
    )
    .await;
    assert_eq!(success(&codex)["removed"], false);
    assert!(
        codex_install.join("codex").is_file(),
        "managed codex survives"
    );
    std::fs::remove_dir_all(server.home.path().join("tools").join("codex")).expect("cleanup");
    let again = call(
        &mut ws,
        "server.uninstallAcpRegistryManagedBinary",
        json!({ "agentId": "devin" }),
    )
    .await;
    assert_eq!(success(&again)["removed"], false);
    let accepted = call(
        &mut ws,
        "server.acceptAcpRegistryUrlAuth",
        json!({ "instanceId": "acp1", "elicitationId": "e-1" }),
    )
    .await;
    assert_eq!(success(&accepted)["accepted"], false);

    let not_configured = call(
        &mut ws,
        "server.listAcpRegistrySessions",
        json!({ "instanceId": "acp1", "projectId": "p" }),
    )
    .await;
    assert_eq!(failure(&not_configured)["reason"], "instance_not_found");
    let project_root = server.home.path().join("acp-project");
    std::fs::create_dir_all(&project_root).expect("project");
    let project_root = std::fs::canonicalize(project_root).expect("project root");
    create_project(&mut ws, "project-acp", &project_root).await;
    let python = ["python3", "python"].into_iter().find(|name| {
        Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    });
    if let Some(python) = python {
        let script = server.home.path().join("fake_acp_agent.py");
        std::fs::write(&script, FAKE_ACP_AGENT).expect("agent script");
        write_settings(
            &server,
            &json!({ "providerInstances": { "acp1": { "driver": "acpRegistry", "config": {
                "source": "local", "commandPath": python, "commandArgs": [script.display().to_string()],
            } } } }),
        );
        let no_project = call(
            &mut ws,
            "server.listAcpRegistrySessions",
            json!({ "instanceId": "acp1", "projectId": "nope" }),
        )
        .await;
        assert_eq!(failure(&no_project)["reason"], "project_not_found");
        let listed = call(
            &mut ws,
            "server.listAcpRegistrySessions",
            json!({ "instanceId": "acp1", "projectId": "project-acp" }),
        )
        .await;
        let listed = success(&listed);
        assert_eq!(
            listed["sessions"].as_array().expect("sessions").len(),
            1,
            "case blank ids dropped: {listed}"
        );
        assert_eq!(listed["sessions"][0]["sessionId"], "s-1");
        assert_eq!(
            listed["sessions"][0]["cwd"],
            project_root.display().to_string()
        );
        assert_eq!(listed["nextCursor"], "page-2");
        assert_eq!(listed["canDelete"], true);
        assert_eq!(listed["canLoad"], true);
        let deleted = call(
            &mut ws,
            "server.deleteAcpRegistrySession",
            json!({ "instanceId": "acp1", "projectId": "project-acp", "sessionId": "s-1" }),
        )
        .await;
        assert_eq!(success(&deleted), &json!({ "deleted": true }));
        let refused = call(
            &mut ws,
            "server.deleteAcpRegistrySession",
            json!({ "instanceId": "acp1", "projectId": "project-acp", "sessionId": "s-9" }),
        )
        .await;
        assert_eq!(failure(&refused)["reason"], "session_delete_failed");
        let providers = call(
            &mut ws,
            "server.listAcpRegistryProviders",
            json!({ "instanceId": "acp1", "projectId": "project-acp" }),
        )
        .await;
        let providers = success(&providers);
        assert_eq!(providers["providers"][0]["providerId"], "openai");
        assert_eq!(
            providers["providers"][0]["current"]["baseUrl"],
            "https://api.example.com"
        );
        let set = call(
            &mut ws,
            "server.setAcpRegistryProvider",
            json!({ "instanceId": "acp1", "projectId": "project-acp", "providerId": "openai", "apiType": "openai-chat", "baseUrl": "https://api.example.com/v1", "headers": { "Authorization": "Bearer x" } }),
        )
        .await;
        assert_eq!(success(&set), &json!({ "configured": true }));
        let bad_url = call(
            &mut ws,
            "server.setAcpRegistryProvider",
            json!({ "instanceId": "acp1", "projectId": "project-acp", "providerId": "openai", "apiType": "openai-chat", "baseUrl": "file:///etc/passwd" }),
        )
        .await;
        assert_eq!(failure(&bad_url)["reason"], "provider_configuration_failed");
        let disabled = call(
            &mut ws,
            "server.disableAcpRegistryProvider",
            json!({ "instanceId": "acp1", "projectId": "project-acp", "providerId": "openai" }),
        )
        .await;
        assert_eq!(success(&disabled), &json!({ "disabled": true }));
        let logout = call(
            &mut ws,
            "server.logoutAcpRegistry",
            json!({ "instanceId": "acp1" }),
        )
        .await;
        assert_eq!(success(&logout), &json!({ "loggedOut": true }));
        let import = call(
            &mut ws,
            "server.importAcpRegistrySession",
            json!({ "instanceId": "acp1", "projectId": "project-acp", "sessionId": "s-1" }),
        )
        .await;
        assert_eq!(failure(&import)["reason"], "session_import_failed");
    } else {
        eprintln!("python is unavailable; the live ACP agent cases were skipped");
    }

    let update = call(
        &mut ws,
        "server.updateServer",
        json!({ "targetVersion": "1.2.3" }),
    )
    .await;
    let update = failure(&update);
    assert_eq!(update["_tag"], "ServerSelfUpdateError");
    assert!(
        update["reason"]
            .as_str()
            .expect("reason")
            .contains("background service")
    );
    let mut progress = subscribe(
        &mut ws,
        "server.updateServerWithProgress",
        json!({ "targetVersion": "1.2.3" }),
    )
    .await;
    pump(&mut ws, &mut progress, 1, Duration::from_secs(10)).await;
    assert_eq!(
        failure(progress.exit.as_ref().expect("exit"))["_tag"],
        "ServerSelfUpdateError"
    );
    let commit = call(
        &mut ws,
        "server.commitDesktopUpdate",
        json!({ "requestId": "r-1" }),
    )
    .await;
    assert_eq!(
        failure(&commit)["reason"],
        "This server cannot commit a desktop app update."
    );
}

// ── Module 2: the remaining families ─────────────────────────────────

#[tokio::test]
async fn tools_trackers_apps_and_standalone_requests_persist_state() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let project_root = server.home.path().join("tools-project");
    std::fs::create_dir_all(project_root.join(".claude/skills/review")).expect("skills");
    std::fs::write(
        project_root.join(".claude/skills/review/SKILL.md"),
        "---\nname: review\ndescription: Reviews code\n---\nbody\n",
    )
    .expect("skill");
    let project_root = std::fs::canonicalize(project_root).expect("root");
    create_project(&mut ws, "project-tools", &project_root).await;
    write_settings(
        &server,
        &json!({ "mcpServers": { "docs": { "enabled": true, "transport": { "type": "stdio", "command": "npx", "args": ["-y", "docs"], "env": [] } },
                                  "web": { "transport": { "type": "http", "url": "https://mcp.example.com", "headers": [] } } } }),
    );

    let tools = call(
        &mut ws,
        "tools.list",
        json!({ "projectId": "project-tools" }),
    )
    .await;
    let tools = success(&tools);
    assert_eq!(tools["mcpServers"][0]["name"], "docs");
    assert_eq!(tools["mcpServers"][0]["summary"], "npx -y docs");
    assert_eq!(tools["mcpServers"][0]["definedBy"], "settings");
    assert!(
        tools["skills"]
            .as_array()
            .expect("skills")
            .iter()
            .any(|skill| skill["name"] == "review" && skill["description"] == "Reviews code"),
        "case {tools}"
    );
    let missing_thread = call(
        &mut ws,
        "tools.list",
        json!({ "threadId": "thread-missing" }),
    )
    .await;
    assert_eq!(failure(&missing_thread)["_tag"], "AgentToolsListError");
    let agent_servers = call(&mut ws, "tools.agentMcpServers", json!({})).await;
    assert!(success(&agent_servers)["servers"].is_array());

    let sign_in = call(
        &mut ws,
        "mcpGateway.signIn.start",
        json!({ "server": "nope" }),
    )
    .await;
    assert_eq!(failure(&sign_in)["_tag"], "ProviderMcpSignInError");
    let stdio = call(
        &mut ws,
        "mcpGateway.signIn.start",
        json!({ "server": "docs" }),
    )
    .await;
    assert!(
        failure(&stdio)["detail"]
            .as_str()
            .expect("detail")
            .contains("no sign-in")
    );
    let token = server.state_dir.join("secrets/mcp-oauth/web.json");
    std::fs::create_dir_all(token.parent().expect("parent")).expect("token dir");
    std::fs::write(&token, "{}").expect("token");
    let signed_out = call(&mut ws, "mcpGateway.signOut", json!({ "server": "web" })).await;
    assert_eq!(success(&signed_out), &Value::Null);
    assert!(!token.exists(), "case the stored sign-in was forgotten");
    let complete = call(
        &mut ws,
        "mcpGateway.signIn.complete",
        json!({ "server": "web", "callbackUrl": "http://localhost/cb?code=1" }),
    )
    .await;
    assert_eq!(failure(&complete)["_tag"], "ProviderMcpSignInError");

    let trackers = call(&mut ws, "issueTrackers.list", json!({})).await;
    let trackers = success(&trackers);
    assert_eq!(trackers["trackers"].as_array().expect("trackers").len(), 2);
    assert_eq!(trackers["trackers"][0]["connected"], false);
    let unknown = call(
        &mut ws,
        "issueTrackers.connect",
        json!({ "tracker": "asana", "token": "x" }),
    )
    .await;
    assert_eq!(failure(&unknown)["reason"], "unknown-tracker");
    let jira = call(&mut ws, "issueTrackers.connect", json!({ "tracker": "jira", "token": "x", "fields": { "site": "evil.example.com", "email": "a@b.c" } })).await;
    assert_eq!(failure(&jira)["reason"], "rejected");
    let unbound = call(
        &mut ws,
        "issueTrackers.bindProject",
        json!({ "projectId": "project-tools", "binding": { "tracker": "linear", "scope": "ENG" } }),
    )
    .await;
    assert_eq!(
        failure(&unbound)["reason"],
        "rejected",
        "case binding before connecting"
    );
    // P2-1: the Jira site is parsed as an origin, not matched as a suffix.
    let suffix_trick = call(&mut ws, "issueTrackers.connect", json!({ "tracker": "jira", "token": "x", "fields": { "site": "https://evil.example/.atlassian.net", "email": "a@b.c" } })).await;
    assert_eq!(failure(&suffix_trick)["reason"], "rejected");
    let ghost_account = call(
        &mut ws,
        "issueTrackers.connect",
        json!({ "tracker": "linear", "accountId": "a0badf00d", "token": "x" }),
    )
    .await;
    assert_eq!(
        failure(&ghost_account)["reason"],
        "rejected",
        "case unknown accounts get no secret"
    );
    assert!(
        !server
            .state_dir
            .join("secrets/issue-trackers/linear--a0badf00d.json")
            .exists()
    );
    let bad_account = call(
        &mut ws,
        "issueTrackers.bindProject",
        json!({ "projectId": "project-tools", "accountId": "../x", "binding": null }),
    )
    .await;
    assert!(is_defect(&bad_account), "case {bad_account}");

    // P0-4: the secret folders are forced owner-only, and a planted symlink is replaced, not
    // followed.
    let secrets = server.state_dir.join("secrets");
    let tracker_secrets = secrets.join("issue-trackers");
    std::fs::create_dir_all(&tracker_secrets).expect("secrets");
    for dir in [&secrets, &tracker_secrets] {
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("loosen");
    }
    let decoy = server.home.path().join("decoy.txt");
    std::fs::write(&decoy, "untouched").expect("decoy");
    std::os::unix::fs::symlink(&decoy, tracker_secrets.join("linear.json")).expect("plant");
    let linear = call(
        &mut ws,
        "issueTrackers.connect",
        json!({ "tracker": "linear", "token": "lin_api_secret" }),
    )
    .await;
    let mode_of = |path: &Path| {
        std::os::unix::fs::PermissionsExt::mode(
            &std::fs::symlink_metadata(path)
                .expect("metadata")
                .permissions(),
        ) & 0o777
    };
    assert_eq!(mode_of(&secrets), 0o700, "case secrets/ is owner-only");
    assert_eq!(
        mode_of(&tracker_secrets),
        0o700,
        "case issue-trackers/ is owner-only"
    );
    assert_eq!(std::fs::read_to_string(&decoy).expect("decoy"), "untouched");
    assert!(
        !std::fs::symlink_metadata(tracker_secrets.join("linear.json"))
            .expect("credential")
            .file_type()
            .is_symlink()
    );
    let leftovers: Vec<_> = std::fs::read_dir(&tracker_secrets)
        .expect("list")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "case no temporary file is left behind"
    );
    let linear = success(&linear);
    assert_eq!(linear["connected"], true);
    assert!(
        !linear.to_string().contains("lin_api_secret"),
        "case the token never leaves the server"
    );
    let credential = server.state_dir.join("secrets/issue-trackers/linear.json");
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(&credential)
            .expect("credential")
            .permissions(),
    );
    assert_eq!(mode & 0o777, 0o600, "case the credential is owner-only");
    let bound = call(&mut ws, "issueTrackers.bindProject", json!({ "projectId": "project-tools", "binding": { "tracker": "linear", "scope": "ENG", "additionalScopes": ["OPS"] } })).await;
    assert_eq!(success(&bound), &Value::Null);
    let listed = call(&mut ws, "issueTrackers.list", json!({})).await;
    assert_eq!(
        success(&listed)["bindings"]["project-tools"],
        json!({ "tracker": "linear", "scope": "ENG", "additionalScopes": ["OPS"] })
    );
    let disconnected = call(
        &mut ws,
        "issueTrackers.connect",
        json!({ "tracker": "linear", "token": null }),
    )
    .await;
    assert_eq!(success(&disconnected)["connected"], false);
    assert!(!credential.exists());
    let listed = call(&mut ws, "issueTrackers.list", json!({})).await;
    assert_eq!(
        success(&listed)["bindings"],
        json!({}),
        "case disconnecting unbinds"
    );

    let guest = call(
        &mut ws,
        "guestShare.create",
        json!({ "threadId": "thread-1" }),
    )
    .await;
    assert_eq!(failure(&guest)["reason"], "disabled");
    let editor = call(
        &mut ws,
        "shell.openInEditor",
        json!({ "cwd": "/tmp", "editor": "notepad" }),
    )
    .await;
    assert_eq!(
        failure(&editor)["_tag"],
        "ExternalLauncherUnknownEditorError"
    );
    let quoted = call(
        &mut ws,
        "shell.openInEditor",
        json!({ "cwd": "/tmp/a\"b", "editor": "vscode" }),
    )
    .await;
    assert_eq!(
        failure(&quoted)["_tag"],
        "ExternalLauncherUnsupportedTargetError"
    );
    // P0-3: only absolute, existing local paths launch; URLs, relative paths and option-like
    // targets are refused for every launch style.
    for (cwd, editor) in [
        ("https://evil.example/payload", "vscode"),
        ("file:///etc/passwd", "file-manager"),
        ("relative/dir", "zed"),
        ("-rf", "idea"),
        ("--goto=/etc/passwd", "vscode"),
        ("/definitely/not/here/t3", "cursor"),
    ] {
        let refused = call(
            &mut ws,
            "shell.openInEditor",
            json!({ "cwd": cwd, "editor": editor, "position": { "line": 3, "column": 2 } }),
        )
        .await;
        assert_eq!(
            failure(&refused)["_tag"],
            "ExternalLauncherUnsupportedTargetError",
            "case {cwd} with {editor}"
        );
    }
    let project_root = call(
        &mut ws,
        "shell.openInEditor",
        json!({ "cwd": "/tmp", "editor": "idea", "projectRoot": "-Dx=y" }),
    )
    .await;
    assert_eq!(
        failure(&project_root)["_tag"],
        "ExternalLauncherUnsupportedTargetError"
    );
    let reveal_missing = call(
        &mut ws,
        "shell.openInEditor",
        json!({ "cwd": "/definitely/not/here/t3", "editor": "file-manager", "reveal": true }),
    )
    .await;
    assert_eq!(
        failure(&reveal_missing)["_tag"],
        "ExternalLauncherRevealTargetMissingError"
    );
    let moved = call(
        &mut ws,
        "threads.moveWorkspace",
        json!({ "threadId": "thread-missing", "target": { "type": "scratch" } }),
    )
    .await;
    assert_eq!(failure(&moved)["_tag"], "OrchestrationDispatchCommandError");

    // Feedback and secret cards: answered once, then settled in the projection.
    seed_thread(&server, "thread-cards", "project-tools", &json!({}));
    let unknown_card = call(&mut ws, "agentFeedback.answerRequest", json!({ "threadId": "thread-cards", "turnItemId": "feedback-request:r1", "answer": "decline" })).await;
    assert_eq!(failure(&unknown_card)["reason"], "not_found");
    seed_turn_item(
        &server,
        "feedback-request:r1",
        "thread-cards",
        "feedback_request",
        "waiting",
        None,
        &json!({
            "feedbackStatus": "pending",
            "preview": { "kind": "bug", "subject": "s", "expected": "e", "actual": "a", "workaround": "w", "trace": null },
        }),
    );
    let sent = call(&mut ws, "agentFeedback.answerRequest", json!({ "threadId": "thread-cards", "turnItemId": "feedback-request:r1", "answer": "send" })).await;
    assert_eq!(success(&sent), &Value::Null);
    let again = call(&mut ws, "agentFeedback.answerRequest", json!({ "threadId": "thread-cards", "turnItemId": "feedback-request:r1", "answer": "decline" })).await;
    assert_eq!(failure(&again)["reason"], "already_answered");
    let (stored_kind, sent_flag): (String, i64) = db(&server)
        .query_row(
            "SELECT kind, sent FROM agent_feedback WHERE id = 'r1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("stored report");
    assert_eq!((stored_kind.as_str(), sent_flag), ("bug", 0));
    seed_turn_item(
        &server,
        "secret-1",
        "thread-cards",
        "secret_request",
        "waiting",
        None,
        &json!({ "secretStatus": "pending" }),
    );
    let declined = call(&mut ws, "secrets.answerRequest", json!({ "threadId": "thread-cards", "turnItemId": "secret-1", "answer": { "type": "decline" } })).await;
    assert_eq!(success(&declined), &Value::Null);
    let status: String = db(&server)
        .query_row("SELECT json_extract(payload_json, '$.secretStatus') FROM orchestration_v2_projection_turn_items WHERE turn_item_id = 'secret-1'", [], |row| row.get(0))
        .expect("secret status");
    assert_eq!(status, "declined");
    let repeat = call(&mut ws, "secrets.answerRequest", json!({ "threadId": "thread-cards", "turnItemId": "secret-1", "answer": { "type": "decline" } })).await;
    assert_eq!(failure(&repeat)["reason"], "already_answered");

    // MCP apps: only a real app item, and model context persists for its conversation.
    seed_turn_item(
        &server,
        "item-app",
        "thread-cards",
        "dynamic_tool",
        "completed",
        Some("pt-1"),
        &json!({
            "toolName": "docs.show", "output": { "t3McpApp": { "server": "docs", "tool": "show" } },
        }),
    );
    seed_turn_item(
        &server,
        "item-plain",
        "thread-cards",
        "dynamic_tool",
        "completed",
        Some("pt-1"),
        &json!({ "toolName": "x", "output": {} }),
    );
    let not_app = call(
        &mut ws,
        "mcpApps.toolInfo",
        json!({ "threadId": "thread-cards", "itemId": "item-plain", "name": "show" }),
    )
    .await;
    assert_eq!(failure(&not_app)["reason"], "not-an-app");
    let stopped = call(&mut ws, "mcpApps.callTool", json!({ "threadId": "thread-cards", "itemId": "item-app", "name": "show", "arguments": {} })).await;
    assert_eq!(failure(&stopped)["reason"], "session-stopped");
    let context = call(&mut ws, "mcpApps.updateModelContext", json!({
        "threadId": "thread-cards", "itemId": "item-app", "conversationThreadId": "thread-cards",
        "content": [{ "type": "text", "text": "selected row 3" }], "structuredContent": { "row": 3 },
    }))
    .await;
    assert_eq!(success(&context), &Value::Null);
    let text: String = db(&server)
        .query_row("SELECT text FROM mcp_app_model_context WHERE thread_id = 'thread-cards' AND item_id = 'item-app'", [], |row| row.get(0))
        .expect("model context");
    assert_eq!(text, "selected row 3\n{\"row\":3}");
    let image = call(&mut ws, "mcpApps.updateModelContext", json!({
        "threadId": "thread-cards", "itemId": "item-app", "conversationThreadId": "thread-cards",
        "content": [{ "type": "image", "data": "x" }],
    }))
    .await;
    assert_eq!(failure(&image)["reason"], "unsupported-content");
    let foreign = call(&mut ws, "mcpApps.updateModelContext", json!({
        "threadId": "thread-cards", "itemId": "item-app", "conversationThreadId": "thread-other", "content": [],
    }))
    .await;
    assert_eq!(failure(&foreign)["reason"], "not-an-app");

    let options = call(
        &mut ws,
        "threadHandoff.options",
        json!({ "threadId": "thread-cards" }),
    )
    .await;
    assert_eq!(success(&options), &json!({ "options": [] }));
    let missing = call(
        &mut ws,
        "threadHandoff.options",
        json!({ "threadId": "thread-none" }),
    )
    .await;
    assert_eq!(failure(&missing)["reason"], "not_found");
    let start = call(
        &mut ws,
        "threadHandoff.start",
        json!({ "threadId": "thread-cards", "environmentId": "env-other" }),
    )
    .await;
    assert_eq!(failure(&start)["reason"], "refused");
    let cancel = call(
        &mut ws,
        "threadHandoff.cancel",
        json!({ "threadId": "thread-cards" }),
    )
    .await;
    assert_eq!(success(&cancel), &json!({}));
    let adopt = call(
        &mut ws,
        "threadHandoff.adopt",
        json!({ "threadId": "thread-cards" }),
    )
    .await;
    assert_eq!(failure(&adopt)["reason"], "refused");

    let relay = call(&mut ws, "cloud.getRelayClientStatus", json!({})).await;
    assert!(matches!(
        success(&relay)["status"].as_str(),
        Some("available" | "missing" | "unsupported")
    ));
    let mut install = subscribe(&mut ws, "cloud.installRelayClient", json!({})).await;
    pump(&mut ws, &mut install, 2, Duration::from_secs(10)).await;
    assert_eq!(
        install.values.first(),
        Some(&json!({ "type": "progress", "stage": "checking" }))
    );

    let scan = call(&mut ws, "agentSessions.scan", json!({})).await;
    let scan = success(&scan);
    assert!(scan["candidates"].is_array() && scan["scannedAt"].is_string());
    let import = call(
        &mut ws,
        "agentSessions.import",
        json!({ "projectId": "project-none" }),
    )
    .await;
    assert_eq!(
        failure(&import)["_tag"],
        "AgentSessionImportProjectNotFoundError"
    );
    let changed = call(
        &mut ws,
        "agentSessions.import",
        json!({ "projectId": "project-tools", "expectedWorkspaceRoot": "/elsewhere" }),
    )
    .await;
    assert_eq!(
        failure(&changed)["_tag"],
        "AgentSessionImportProjectChangedError"
    );
}

// ── Module 2: git.* ──────────────────────────────────────────────────

#[tokio::test]
async fn git_stacked_actions_commit_for_real_and_refuse_moved_checkouts() {
    let server = start().await;
    let mut ws = connect(&server, &server.full).await;
    let cwd = server.repo.display().to_string();

    let unresolvable = call(
        &mut ws,
        "git.resolvePullRequest",
        json!({ "cwd": cwd, "reference": "not a pr" }),
    )
    .await;
    assert_eq!(failure(&unresolvable)["_tag"], "GitManagerError");
    let outside = call(
        &mut ws,
        "git.preparePullRequestThread",
        json!({ "cwd": "/", "reference": "1", "mode": "local" }),
    )
    .await;
    // P1-1: git workflow boundary refusals are the GitManager's own error.
    assert_eq!(failure(&outside)["_tag"], "GitManagerError");
    let refused = call(
        &mut ws,
        "git.resolvePullRequest",
        json!({ "cwd": "/", "reference": "1" }),
    )
    .await;
    assert_eq!(failure(&refused)["_tag"], "GitManagerError");
    let mut outside_action = subscribe(
        &mut ws,
        "git.runStackedAction",
        json!({ "actionId": "a-0", "cwd": "/", "action": "commit", "commitMessage": "x" }),
    )
    .await;
    pump(&mut ws, &mut outside_action, 1, Duration::from_secs(30)).await;
    let exit = outside_action.exit.clone().expect("refused action exits");
    assert_eq!(failure(&exit)["_tag"], "GitManagerError");

    let mut action = subscribe(
        &mut ws,
        "git.runStackedAction",
        json!({ "actionId": "a-1", "cwd": cwd, "action": "commit", "commitMessage": "Save work\n\nBody", "expectedBranch": "feature" }),
    )
    .await;
    pump(&mut ws, &mut action, 3, Duration::from_secs(30)).await;
    let kinds: Vec<&str> = action
        .values
        .iter()
        .map(|event| event["kind"].as_str().expect("kind"))
        .collect();
    assert_eq!(
        kinds,
        vec!["action_started", "phase_started", "action_finished"],
        "case {:?}",
        action.values
    );
    let result = &action.values[2]["result"];
    assert_eq!(result["commit"]["status"], "created");
    assert_eq!(result["commit"]["subject"], "Save work");
    assert_eq!(
        result["commit"]["commitSha"],
        git(&server.repo, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        git(&server.repo, &["status", "--porcelain"]),
        "",
        "case every change was committed"
    );
    assert!(
        result["toast"]["title"]
            .as_str()
            .expect("title")
            .starts_with("Committed ")
    );

    let mut moved = subscribe(
        &mut ws,
        "git.runStackedAction",
        json!({ "actionId": "a-2", "cwd": cwd, "action": "commit", "commitMessage": "x", "expectedBranch": "main" }),
    )
    .await;
    pump(&mut ws, &mut moved, 2, Duration::from_secs(30)).await;
    assert_eq!(
        moved.values[1]["kind"], "action_failed",
        "case {:?}",
        moved.values
    );
    assert!(
        moved.values[1]["message"]
            .as_str()
            .expect("message")
            .contains("moved")
    );

    std::fs::write(server.repo.join("scoped.txt"), "s\n").expect("write");
    std::fs::write(server.repo.join("left.txt"), "l\n").expect("write");
    let mut escaping = subscribe(
        &mut ws,
        "git.runStackedAction",
        json!({ "actionId": "a-3", "cwd": cwd, "action": "commit", "commitMessage": "x", "filePaths": ["../outside.txt"] }),
    )
    .await;
    pump(&mut ws, &mut escaping, 3, Duration::from_secs(30)).await;
    assert_eq!(
        escaping.values.last().expect("event")["kind"],
        "action_failed",
        "case {:?}",
        escaping.values
    );
    let mut scoped = subscribe(
        &mut ws,
        "git.runStackedAction",
        json!({ "actionId": "a-4", "cwd": cwd, "action": "commit", "commitMessage": "only scoped", "filePaths": ["scoped.txt"] }),
    )
    .await;
    pump(&mut ws, &mut scoped, 3, Duration::from_secs(30)).await;
    assert_eq!(
        scoped.values.last().expect("event")["kind"],
        "action_finished",
        "case {:?}",
        scoped.values
    );
    assert_eq!(
        git(&server.repo, &["status", "--porcelain"]),
        "?? left.txt",
        "case only the listed file was committed"
    );
}
