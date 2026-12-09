//! The client runtime against a spawned `t3-server`: bootstrap exchange, config, the shell stream
//! with live deltas, a Replay (dev) turn, the projection, terminals, VCS status and the archive
//! snapshot, all through the store and view model a native UI renders.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::Value;
use t3_client_runtime::auth::ServerEndpoint;
use t3_client_runtime::commands::{self, ModelSelection};
use t3_client_runtime::local_server::{LocalServer, LocalServerOptions, locate_server_binary};
use t3_client_runtime::session::Session as ReconnectingSession;
use t3_client_runtime::settings::SettingsDraft;
use t3_client_runtime::store::{ClientStore, ConnectionStatus, SettingsSave};
use t3_client_runtime::sync;
use t3_client_runtime::view_model::{RowStatus, TimelineEntry};
use t3_client_runtime::wire::TerminalOpenInput;
use t3_client_runtime::{AppViewModel, ClientError, StoreHandle, T3Client, UiState};

const WAIT: Duration = Duration::from_secs(60);
const PROMPT: &str = "Hello from the native Rust client";
const TERMINAL: &str = "term-e2e";

/// The `t3-server` binary of this workspace, built first when it is missing.
fn server_binary() -> PathBuf {
    if let Some(binary) = locate_server_binary() {
        return binary;
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let status = Command::new(cargo)
        .args([
            "build",
            "-p",
            "t3-server",
            "--bin",
            "t3-server",
            "--manifest-path",
        ])
        .arg(&manifest)
        .status()
        .expect("cargo runs");
    assert!(status.success(), "building t3-server failed");
    locate_server_binary().expect("t3-server next to the test binary")
}

/// Waits (event-driven, on the store's revision) until `ready` holds.
async fn wait_for<T>(
    store: &StoreHandle,
    what: &str,
    mut ready: impl FnMut(&ClientStore) -> Option<T>,
) -> T {
    let mut revisions = store.subscribe();
    let wait = async {
        loop {
            if let Some(found) = store.read(&mut ready) {
                return found;
            }
            revisions.changed().await.expect("the store lives");
        }
    };
    tokio::time::timeout(WAIT, wait)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

/// A committed repository with one untracked file.
fn workspace(root: &Path) -> String {
    let repo = root.join("workspace");
    std::fs::create_dir_all(&repo).expect("workspace dir");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "native@t3.invalid"]);
    git(&repo, &["config", "user.name", "Native Client"]);
    std::fs::write(repo.join("README.md"), "hello\n").expect("readme");
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-q", "-m", "initial"]);
    std::fs::write(repo.join("dirty.txt"), "one\ntwo\n").expect("dirty file");
    repo.display().to_string()
}

/// A connected client whose store follows the shell stream.
struct Session {
    client: T3Client,
    store: StoreHandle,
    shell: tokio::task::JoinHandle<sync::ShellSyncEnd>,
    repo: String,
}

/// Connects (after proving a wrong credential is refused), loads the config and goes live.
async fn connect(server: &LocalServer, repo: String) -> Session {
    let refused = T3Client::connect_with_bootstrap(server.endpoint().clone(), "wrong-token").await;
    assert!(
        matches!(refused, Err(ClientError::Auth { status: 401, .. })),
        "a wrong bootstrap token is refused: {:?}",
        refused.err()
    );
    let endpoint = ServerEndpoint::parse(server.endpoint().origin()).expect("endpoint");
    let client = T3Client::connect_with_bootstrap(endpoint, server.bootstrap_token())
        .await
        .expect("connected");
    let store = StoreHandle::new();
    sync::load_config(&client, &store).await.expect("config");
    let shell = tokio::spawn({
        let client = client.clone();
        let store = store.clone();
        async move { sync::run_shell_sync(&client, &store, None).await }
    });
    wait_for(&store, "the live shell", |store| {
        (store.connection() == ConnectionStatus::Live).then_some(())
    })
    .await;
    Session {
        client,
        store,
        shell,
        repo,
    }
}

/// Creates a project and a thread, runs one Replay (dev) turn and returns the thread id with the
/// sequence `thread.create` committed at.
async fn run_turn(session: &Session) -> (String, u64) {
    let Session {
        client,
        store,
        repo,
        ..
    } = session;
    let instance_id = store.read(|store| {
        store
            .config()
            .and_then(|config| config.providers.first())
            .and_then(|provider| provider.get("instanceId"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .expect("server.getConfig advertises a provider")
    });
    let project_id = commands::new_id("project").expect("id");
    let project = client
        .mutate_project(commands::project_create(
            &commands::new_id("cmd").expect("id"),
            &project_id,
            "native-e2e",
            repo,
        ))
        .await
        .expect("project.create");
    assert_eq!(project["id"], Value::String(project_id.clone()));
    wait_for(store, "the project.updated delta", |store| {
        store.project(&project_id).map(drop)
    })
    .await;

    let thread_id = commands::new_id("thread").expect("id");
    let model = ModelSelection {
        instance_id,
        model: "showcase".to_owned(),
        options: None,
    };
    let created = client
        .dispatch_command(commands::thread_create(
            &commands::new_id("cmd").expect("id"),
            &thread_id,
            &project_id,
            "Native client turn",
            &model,
            commands::RuntimeMode::FullAccess,
        ))
        .await
        .expect("thread.create");
    wait_for(store, "the thread.updated delta", |store| {
        store.thread(&thread_id).map(drop)
    })
    .await;
    assert!(store.read(ClientStore::sequence) >= created.sequence);

    let dispatched = client
        .dispatch_command(commands::message_dispatch(
            &commands::new_id("cmd").expect("id"),
            &thread_id,
            &commands::new_id("message").expect("id"),
            PROMPT,
            &[],
            None,
            commands::DispatchMode::Auto,
        ))
        .await
        .expect("message.dispatch");
    assert!(dispatched.sequence > created.sequence);
    wait_for(store, "the run to settle", |store| {
        store.thread(&thread_id).and_then(|thread| {
            (thread.active_run_id.is_none() && thread.latest_run_completed_at.flatten().is_some())
                .then_some(())
        })
    })
    .await;
    (thread_id, created.sequence)
}

/// Loads the projection and VCS status and checks what the view model shows.
async fn check_view_model(session: &Session, thread_id: &str) {
    let Session {
        client,
        store,
        repo,
        ..
    } = session;
    sync::load_projection(client, store, thread_id)
        .await
        .expect("projection");
    sync::load_vcs_status(client, store, repo)
        .await
        .expect("vcs status");
    let ui = UiState {
        selected_thread: Some(thread_id.to_owned()),
        terminal_open: false,
        terminal_id: TERMINAL.to_owned(),
        inspector_open: true,
        ..UiState::default()
    };
    let view = store.read(|store| AppViewModel::derive(store, &ui, 0));
    let conversation = view.conversation.expect("the open thread");
    assert_eq!(conversation.project_title, "native-e2e");
    assert!(
        conversation
            .entries
            .iter()
            .any(|entry| matches!(entry, TimelineEntry::User { text, .. } if text == PROMPT)),
        "the prompt is on the timeline: {:?}",
        conversation.entries
    );
    let reply = format!("Replay (dev) received: {PROMPT}");
    assert!(
        conversation.entries.iter().any(|entry| matches!(
            entry,
            TimelineEntry::Assistant { text, streaming: false, .. } if *text == reply
        )),
        "the replayed reply is on the timeline: {:?}",
        conversation.entries
    );
    let details = view.inspector.expect("the details panel");
    assert!(details.loaded && details.is_repo, "the checkout's status");
    assert_eq!(details.branch.as_deref(), Some("main"));
    assert_eq!(
        details.quick_action.label, "Commit",
        "dirty.txt waits to be committed in a repository without a remote"
    );
    assert_eq!(details.changes.base_label(), "Uncommitted");
    let row = view
        .sidebar
        .rows
        .iter()
        .find(|row| row.thread_id == thread_id)
        .expect("the sidebar row");
    assert!(row.selected);
    assert_eq!(row.status, RowStatus::Done);
    assert!(view.composer.enabled);
}

/// Opens, observes, writes to, resizes and closes a terminal.
async fn terminal_round_trip(session: &Session, thread_id: &str) {
    let Session {
        client,
        store,
        repo,
        ..
    } = session;
    let opened = client
        .terminal_open(&TerminalOpenInput {
            thread_id: thread_id.to_owned(),
            terminal_id: TERMINAL.to_owned(),
            cwd: repo.clone(),
            cols: Some(100),
            rows: Some(30),
        })
        .await
        .expect("terminal.open");
    assert_eq!(opened.status, "running");
    let observer = tokio::spawn({
        let client = client.clone();
        let store = store.clone();
        let thread_id = thread_id.to_owned();
        async move { sync::run_terminal_sync(&client, &store, &thread_id, TERMINAL).await }
    });
    wait_for(store, "the terminal snapshot", |store| {
        store.terminal(thread_id, TERMINAL).map(drop)
    })
    .await;
    client
        .terminal_write(thread_id, TERMINAL, "echo T3_NATIVE_$((40+2))_OK\n")
        .await
        .expect("terminal.write");
    wait_for(store, "the echoed output", |store| {
        store
            .terminal(thread_id, TERMINAL)
            .filter(|buffer| buffer.lines().iter().any(|line| line == "T3_NATIVE_42_OK"))
            .map(drop)
    })
    .await;
    client
        .terminal_resize(thread_id, TERMINAL, 120, 40)
        .await
        .expect("terminal.resize");
    let ui = UiState {
        selected_thread: Some(thread_id.to_owned()),
        terminal_open: true,
        terminal_id: TERMINAL.to_owned(),
        ..UiState::default()
    };
    let drawer = store.read(|store| AppViewModel::derive(store, &ui, 0).terminal);
    assert!(
        drawer.is_some_and(|drawer| drawer
            .lines
            .iter()
            .any(|line| line.text() == "T3_NATIVE_42_OK")),
        "the drawer shows the output"
    );
    client
        .terminal_close(thread_id, TERMINAL)
        .await
        .expect("terminal.close");
    wait_for(store, "the closed terminal", |store| {
        store
            .terminal(thread_id, TERMINAL)
            .filter(|buffer| buffer.status == "closed" || buffer.status == "exited")
            .map(drop)
    })
    .await;
    assert!(
        tokio::time::timeout(WAIT, observer).await.is_ok(),
        "the observe stream ends with the session"
    );
}

/// Archives the thread: the shell streams `thread.removed` and the archive snapshot lists it.
async fn archive(session: &Session, thread_id: &str, created_sequence: u64) {
    let Session { client, store, .. } = session;
    let before = client
        .get_archived_shell_snapshot()
        .await
        .expect("archived snapshot");
    assert!(
        before
            .threads
            .iter()
            .all(|thread| thread.id.to_string() != thread_id),
        "not archived yet"
    );
    client
        .dispatch_command(commands::thread_archive(
            &commands::new_id("cmd").expect("id"),
            thread_id,
        ))
        .await
        .expect("thread.archive");
    wait_for(store, "the thread.removed delta", |store| {
        store.thread(thread_id).is_none().then_some(())
    })
    .await;
    let after = client
        .get_archived_shell_snapshot()
        .await
        .expect("archived snapshot");
    assert!(after.snapshot_sequence >= created_sequence);
    let archived_ids: Vec<String> = after
        .threads
        .iter()
        .map(|thread| thread.id.to_string())
        .collect();
    assert!(
        archived_ids.iter().any(|id| id == thread_id),
        "the archive lists the thread: {archived_ids:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_native_client_drives_a_live_server_end_to_end() {
    let scratch = tempfile::tempdir().expect("scratch dir");
    let repo = workspace(scratch.path());
    let mut server = LocalServer::spawn(&LocalServerOptions {
        binary: server_binary(),
        t3_home: scratch.path().join("t3home"),
        port: None,
    })
    .expect("spawned");
    server.wait_ready(WAIT).await.expect("ready");

    let session = connect(&server, repo).await;
    let (thread_id, created_sequence) = run_turn(&session).await;
    check_view_model(&session, &thread_id).await;
    terminal_round_trip(&session, &thread_id).await;
    archive(&session, &thread_id, created_sequence).await;

    session.shell.abort();
    drop(session);
    server.stop();
}

fn spawn_server(scratch: &Path) -> LocalServer {
    LocalServer::spawn(&LocalServerOptions {
        binary: server_binary(),
        t3_home: scratch.join("t3home"),
        port: None,
    })
    .expect("spawned")
}

/// Settings read, validated, saved and read back; providers refreshed. Answers the provider
/// instance a thread can use.
async fn settings_round_trip(session: &Session) -> String {
    let Session { client, store, .. } = session;

    sync::load_settings(client, store)
        .await
        .expect("server.getSettings");
    let saved = store
        .read(|store| store.settings().cloned())
        .expect("settings");
    let mut draft = SettingsDraft::from_settings(&saved);
    draft.worktrees_directory = "not/absolute".into();
    assert_eq!(
        draft.validate().len(),
        1,
        "a relative path never reaches the server"
    );
    draft.worktrees_directory = "/srv/t3-worktrees".into();
    draft.default_runtime_mode = commands::RuntimeMode::ApprovalRequired;
    draft.keep_awake = !saved.keep_awake_while_agents_work;
    assert!(draft.validate().is_empty());
    let patch = draft.patch(&saved);
    assert_eq!(patch.len(), 3, "only what changed: {patch:?}");
    sync::save_settings(client, store, patch, None)
        .await
        .expect("server.updateSettings");
    assert_eq!(
        store.read(|store| store.settings_save().clone()),
        SettingsSave::Saved
    );
    let reread = client
        .get_settings()
        .await
        .expect("server.getSettings again");
    assert_eq!(reread.worktrees_directory, "/srv/t3-worktrees");
    assert_eq!(reread.default_runtime_mode, "approval-required");
    assert_eq!(
        SettingsDraft::from_settings(&reread),
        draft,
        "the round trip is lossless"
    );
    sync::refresh_providers(client, store)
        .await
        .expect("server.refreshProviders");
    let providers = store.read(|store| {
        t3_client_runtime::wire::ProviderSummary::list(&store.config().expect("config").providers)
    });
    assert!(!providers.is_empty(), "refreshed providers decode");
    providers[0].instance_id.clone()
}

/// A thread created in approval-required mode, switched to full access through
/// `thread.runtime-mode.set`.
async fn runtime_mode_round_trip(session: &Session, instance_id: String) {
    let Session { client, store, .. } = session;

    let project_id = commands::new_id("project").expect("id");
    client
        .mutate_project(commands::project_create(
            &commands::new_id("cmd").expect("id"),
            &project_id,
            "modes",
            &session.repo,
        ))
        .await
        .expect("project.create");
    let thread_id = commands::new_id("thread").expect("id");
    client
        .dispatch_command(commands::thread_create(
            &commands::new_id("cmd").expect("id"),
            &thread_id,
            &project_id,
            "New thread",
            &ModelSelection {
                instance_id,
                model: "showcase".to_owned(),
                options: None,
            },
            commands::RuntimeMode::ApprovalRequired,
        ))
        .await
        .expect("thread.create");
    let mode_of = |thread_id: &str| {
        let thread_id = thread_id.to_owned();
        move |store: &ClientStore| {
            store.thread(&thread_id).map(|thread| {
                serde_json::to_value(thread.runtime_mode)
                    .ok()
                    .and_then(|mode| mode.as_str().map(str::to_owned))
                    .unwrap_or_default()
            })
        }
    };
    assert_eq!(
        wait_for(store, "the new thread", mode_of(&thread_id)).await,
        "approval-required"
    );
    client
        .dispatch_command(commands::thread_runtime_mode_set(
            &commands::new_id("cmd").expect("id"),
            &thread_id,
            commands::RuntimeMode::FullAccess,
        ))
        .await
        .expect("thread.runtime-mode.set");
    let mode = mode_of(&thread_id);
    wait_for(store, "the runtime mode delta", |store| {
        mode(store).filter(|mode| mode == "full-access")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_round_trip_and_runtime_mode_follow_the_server() {
    let scratch = tempfile::tempdir().expect("scratch dir");
    let repo = workspace(scratch.path());
    let mut server = spawn_server(scratch.path());
    server.wait_ready(WAIT).await.expect("ready");
    let session = connect(&server, repo).await;
    let instance_id = settings_round_trip(&session).await;
    runtime_mode_round_trip(&session, instance_id).await;
    session.shell.abort();
    drop(session);
    server.stop();
}

/// A TCP relay to the server that can drop every connection and refuse new ones, the way a
/// network flap looks to the client.
struct Relay {
    origin: String,
    open: std::sync::Arc<std::sync::atomic::AtomicBool>,
    links: std::sync::Arc<std::sync::Mutex<Vec<tokio::task::AbortHandle>>>,
    accept: tokio::task::JoinHandle<()>,
}

impl Relay {
    async fn start(upstream: &str) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let origin = format!("http://{}", listener.local_addr().expect("addr"));
        let upstream = upstream
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_owned();
        let open = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let links = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let accept = tokio::spawn({
            let open = std::sync::Arc::clone(&open);
            let links = std::sync::Arc::clone(&links);
            async move {
                while let Ok((mut inbound, _)) = listener.accept().await {
                    if !open.load(std::sync::atomic::Ordering::SeqCst) {
                        continue;
                    }
                    let upstream = upstream.clone();
                    let link = tokio::spawn(async move {
                        if let Ok(mut outbound) = tokio::net::TcpStream::connect(upstream).await {
                            let _ =
                                tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                        }
                    });
                    links.lock().expect("links").push(link.abort_handle());
                }
            }
        });
        Self {
            origin,
            open,
            links,
            accept,
        }
    }

    /// Drops every relayed connection and refuses new ones until [`Self::restore`].
    fn cut(&self) {
        self.open.store(false, std::sync::atomic::Ordering::SeqCst);
        for link in self.links.lock().expect("links").drain(..) {
            link.abort();
        }
    }

    fn restore(&self) {
        self.open.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The socket drops mid-session: the session reconnects on its own, resumes the shell after the
/// last applied sequence (no second snapshot) and catches up on what changed while it was away.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_connection_reconnects_and_resumes_after_the_last_sequence() {
    let scratch = tempfile::tempdir().expect("scratch dir");
    let repo = workspace(scratch.path());
    let mut server = spawn_server(scratch.path());
    server.wait_ready(WAIT).await.expect("ready");
    let relay = Relay::start(server.endpoint().origin()).await;
    let connector = std::sync::Arc::new(t3_client_runtime::session::BootstrapConnector::new(
        ServerEndpoint::parse(&relay.origin).expect("relay endpoint"),
        server.bootstrap_token().to_owned(),
    ));

    let store = StoreHandle::new();
    let session = ReconnectingSession::new();
    let handle = session.handle();
    let connects = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let running = tokio::spawn({
        let store = store.clone();
        let connects = std::sync::Arc::clone(&connects);
        async move {
            session
                .run(&store, || {
                    connects.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let connector = std::sync::Arc::clone(&connector);
                    async move { connector.connect().await }
                })
                .await;
        }
    });
    wait_for(&store, "the live shell", |store| {
        (store.connection() == ConnectionStatus::Live).then_some(())
    })
    .await;
    assert_eq!(store.read(ClientStore::snapshot_count), 1);
    let cursor = store.read(ClientStore::sequence);

    relay.cut();
    wait_for(&store, "the reconnecting status", |store| {
        matches!(store.connection(), ConnectionStatus::Reconnecting { .. }).then_some(())
    })
    .await;
    assert!(handle.client().is_none(), "no client while disconnected");

    // A change lands while the client is away; the direct socket bypasses the relay. Its own
    // bootstrap exchange also revokes the session's bearer, so the resume must exchange again.
    let direct =
        T3Client::connect_with_bootstrap(server.endpoint().clone(), server.bootstrap_token())
            .await
            .expect("a direct client");
    let project_id = commands::new_id("project").expect("id");
    direct
        .mutate_project(commands::project_create(
            &commands::new_id("cmd").expect("id"),
            &project_id,
            "made-while-away",
            &repo,
        ))
        .await
        .expect("project.create");

    relay.restore();
    handle.reconnect();
    wait_for(&store, "the missed project after the resume", |store| {
        (store.connection() == ConnectionStatus::Live && store.project(&project_id).is_some())
            .then_some(())
    })
    .await;
    assert!(store.read(ClientStore::sequence) > cursor);
    assert_eq!(
        store.read(ClientStore::snapshot_count),
        1,
        "the resume replayed deltas after the cursor instead of a fresh snapshot"
    );
    assert!(connects.load(std::sync::atomic::Ordering::SeqCst) >= 2);
    assert!(handle.client().is_some(), "the new client is published");

    running.abort();
    relay.accept.abort();
    drop(direct);
    server.stop();
}
