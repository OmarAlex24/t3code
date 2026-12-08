//! Plug and play, live: with no server running, the app's auto-start spawns the real `t3-server`
//! for a scratch state directory, exchanges its bootstrap credential, and the client runtime goes
//! live, creates a project and a thread and runs a turn; a second start joins that server through
//! `t3 pair` instead of starting another; and stopping leaves no process behind. Then the window's
//! own bridge answers a live ACP permission request through the inline approval card.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{cli_binary, server_binary};
use rune::TextEdit;
use serde_json::json;
use t3_client_runtime::commands::{self, ApprovalDecision, ModelSelection, RuntimeMode};
use t3_client_runtime::local_server::discover_running_server;
use t3_client_runtime::store::{ConnectionStatus, ServerLinkKind};
use t3_client_runtime::view_model::TimelineEntry;
use t3_client_runtime::{ClientStore, StoreHandle, T3Client, sync};
use t3_ui_rune::app::{App, UiCommand, now_ms};
use t3_ui_rune::autostart::{self, AutoStart, Plan};
use t3_ui_rune::bridge::{self, Target};

const WAIT: Duration = Duration::from_secs(60);

/// The tests count this process's `t3-server` children, so they run one at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

async fn wait_for(store: &StoreHandle, what: &str, mut ready: impl FnMut(&ClientStore) -> bool) {
    let mut revisions = store.subscribe();
    let waited = tokio::time::timeout(WAIT, async {
        while !store.read(&mut ready) {
            revisions.changed().await.expect("the store lives");
        }
    })
    .await;
    assert!(waited.is_ok(), "timed out waiting for {what}");
}

fn id(prefix: &str) -> String {
    commands::new_id(prefix).expect("an id")
}

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// A client of `endpoint`, its store synchronised with the live shell.
async fn live_client(
    endpoint: &t3_client_runtime::auth::ServerEndpoint,
    token: &str,
) -> (T3Client, StoreHandle, tokio::task::JoinHandle<()>) {
    let client = T3Client::connect_with_bootstrap(endpoint.clone(), token)
        .await
        .expect("the credential exchanges for a bearer and the socket opens");
    let store = StoreHandle::new();
    sync::load_config(&client, &store)
        .await
        .expect("server.getConfig");
    let shell = tokio::spawn({
        let (client, store) = (client.clone(), store.clone());
        async move {
            sync::run_shell_sync(&client, &store, None).await;
        }
    });
    wait_for(&store, "the live shell", |state| {
        state.connection() == ConnectionStatus::Live
    })
    .await;
    (client, store, shell)
}

/// Creates a project in `workspace` and a thread in it, runs one Replay (dev) turn and checks
/// its answer; returns the thread.
async fn run_a_turn(client: &T3Client, store: &StoreHandle, workspace: &Path) -> String {
    std::fs::create_dir_all(workspace).expect("a workspace");
    let project_id = id("project");
    client
        .mutate_project(commands::project_create(
            &id("cmd"),
            &project_id,
            "plug-and-play",
            &workspace.display().to_string(),
        ))
        .await
        .expect("projects.mutate");
    wait_for(store, "the project", |state| {
        state.project(&project_id).is_some()
    })
    .await;
    let instance_id = store
        .read(|state| {
            state
                .config()
                .and_then(|config| config.providers.first())
                .and_then(|provider| provider.get("instanceId"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .expect("a provider");
    let thread_id = id("thread");
    client
        .dispatch_command(commands::thread_create(
            &id("cmd"),
            &thread_id,
            &project_id,
            "Plug and play",
            &ModelSelection {
                instance_id,
                model: "showcase".to_owned(),
            },
            RuntimeMode::FullAccess,
        ))
        .await
        .expect("thread.create");
    wait_for(store, "the thread", |state| {
        state.thread(&thread_id).is_some()
    })
    .await;
    client
        .dispatch_command(commands::message_dispatch(
            &id("cmd"),
            &thread_id,
            &id("message"),
            "hello from the desktop app",
            None,
        ))
        .await
        .expect("message.dispatch");
    wait_for(store, "the turn to settle", |state| {
        state.thread(&thread_id).is_some_and(|thread| {
            thread.latest_run_id.is_some()
                && thread.active_run_id.is_none()
                && thread.latest_run_completed_at.flatten().is_some()
        })
    })
    .await;
    sync::load_projection(client, store, &thread_id)
        .await
        .expect("the projection");
    let replied = store.read(|state| {
        serde_json::to_string(&state.projection(&thread_id))
            .unwrap_or_default()
            .contains("Replay (dev) received: hello from the desktop app")
    });
    assert!(replied, "the Replay (dev) turn answered");
    thread_id
}

#[cfg(target_os = "linux")]
#[test]
fn zero_config_start_spawns_joins_and_leaves_nothing_behind() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let scratch = tempfile::tempdir().expect("a scratch dir");
        let home = scratch.path().join("state");
        assert!(
            discover_running_server(&home).await.is_none(),
            "no server runs for a fresh state directory"
        );
        let auto = AutoStart {
            plan: Plan::Home(home.clone()),
            server_bin: Some(server_binary()),
            cli_bin: Some(cli_binary()),
        };

        let clock = Instant::now();
        let first = autostart::start(&auto)
            .await
            .expect("the app starts its server");
        let ready_in = clock.elapsed();
        assert!(
            matches!(first.link.kind, ServerLinkKind::Started { .. }),
            "{:?}",
            first.link
        );
        let managed = first.managed.expect("the app owns the server it started");
        let pid = managed.pid().expect("a running process");
        assert!(alive(pid), "the sidecar runs");
        assert!(
            first.endpoint.origin().starts_with("http://127.0.0.1:"),
            "loopback only: {}",
            first.endpoint.origin()
        );

        let (client, store, shell) = live_client(&first.endpoint, &first.bootstrap_token).await;
        let thread_id = run_a_turn(&client, &store, &scratch.path().join("workspace")).await;
        // A second launch for the same directory joins the running server instead.
        let second = autostart::start(&auto).await.expect("the app joins");
        assert!(
            matches!(second.link.kind, ServerLinkKind::Joined { .. }),
            "{:?}",
            second.link
        );
        assert!(
            second.managed.is_none(),
            "a joined server is not the app's to stop"
        );
        assert_eq!(second.endpoint, first.endpoint, "the same server");
        let (joined, joined_store, joined_shell) =
            live_client(&second.endpoint, &second.bootstrap_token).await;
        assert!(
            joined_store.read(|state| state.thread(&thread_id).is_some()),
            "the joined window sees the thread"
        );

        drop((client, joined));
        shell.abort();
        joined_shell.abort();
        managed.shutdown().await;
        assert!(!alive(pid), "the sidecar is stopped and reaped");
        assert!(
            discover_running_server(&home).await.is_none(),
            "a stopped server is not discovered again"
        );
        println!("autostart: spawned, ready and authenticated in {ready_in:?}");
    });
}

/// The pids of this process's children named `t3-server`.
fn server_children() -> Vec<u32> {
    let me = std::process::id();
    std::fs::read_dir("/proc")
        .expect("procfs")
        .flatten()
        .filter_map(|entry| {
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let (head, rest) = stat.rsplit_once(") ")?;
            let (child, comm) = head.split_once(" (")?;
            let parent: u32 = rest.split_whitespace().nth(1)?.parse().ok()?;
            (comm == "t3-server" && parent == me).then(|| child.parse().ok())?
        })
        .collect()
}

fn node() -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("node"))
        .find(|candidate| candidate.is_file())
}

/// The open approval card of the window's thread.
fn open_card(app: &App) -> Option<String> {
    app.vm.conversation.as_ref().and_then(|conversation| {
        conversation.entries.iter().find_map(|entry| match entry {
            TimelineEntry::Approval(card) if card.state.is_open() => Some(card.request_id.clone()),
            _ => None,
        })
    })
}

/// Re-derives the window until an approval card is open; answers its request.
fn wait_for_open_card(app: &mut App) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        app.refresh();
        if let Some(request_id) = open_card(app) {
            return request_id;
        }
        assert!(Instant::now() < deadline, "the approval card appears");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Re-derives the window until the card closed, the agent went on ("allowed") and the run ended.
fn wait_until_answered(app: &mut App, store: &StoreHandle, thread_id: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        app.refresh();
        let settled = store.read(|state| {
            state.thread(thread_id).is_some_and(|thread| {
                thread.active_run_id.is_none() && thread.latest_run_completed_at.flatten().is_some()
            })
        });
        let answered = open_card(app).is_none()
            && store.read(|state| {
                serde_json::to_string(&state.projection(thread_id))
                    .unwrap_or_default()
                    .contains("allowed")
            });
        if settled && answered {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the agent continues once approved"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_window_answers_a_live_approval_through_its_own_server() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(node) = node() else {
        eprintln!("skipped: the mock ACP agent needs node on PATH");
        return;
    };
    let scratch = tempfile::tempdir().expect("a scratch dir");
    let home = scratch.path().join("state");
    let agent = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../t3-provider/tests/support/acp_pi_mock.mjs")
        .canonicalize()
        .expect("the mock ACP agent");
    // Replay (dev) never asks; the mock ACP agent opens `session/request_permission` instead.
    std::fs::create_dir_all(home.join("userdata")).expect("the state dir");
    std::fs::write(
        home.join("userdata/settings.json"),
        json!({ "providerInstances": { "devReplay": {
            "displayName": "Replay (dev)", "driver": "acpRegistry",
            "config": { "source": "local", "commandPath": node.display().to_string(),
                        "commandArgs": [agent.display().to_string(), "acp-permission"] },
        } } })
        .to_string(),
    )
    .expect("settings.json");
    let workspace = scratch.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("a workspace");

    let store = StoreHandle::new();
    let (link, guard) = bridge::start(
        Target::Auto(AutoStart {
            plan: Plan::Home(home),
            server_bin: Some(server_binary()),
            cli_bin: None,
        }),
        &store,
        Arc::default(),
    );
    let waiter = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    waiter.block_on(wait_for(&store, "the window's server", |state| {
        state.connection() == ConnectionStatus::Live
    }));
    assert!(
        store.read(|state| matches!(
            state.server_link().map(|link| &link.kind),
            Some(ServerLinkKind::Started { .. })
        )),
        "the window started its own server"
    );
    assert_eq!(server_children().len(), 1, "one sidecar");

    let mut app = App::new(store.clone(), Some(link.clone()), now_ms());
    app.project_path = TextEdit::new(workspace.display().to_string());
    app.submit_project();
    waiter.block_on(wait_for(&store, "the project", |state| {
        state.projects().len() == 1
    }));
    let project_id = store.read(|state| state.projects()[0].id.to_string());
    let thread_id = id("thread");
    link.commands
        .send(UiCommand::CreateThread {
            thread_id: thread_id.clone(),
            project_id,
            model: ModelSelection {
                instance_id: "devReplay".to_owned(),
                model: "showcase".to_owned(),
            },
            runtime_mode: RuntimeMode::ApprovalRequired,
        })
        .expect("the bridge takes commands");
    waiter.block_on(wait_for(&store, "the thread", |state| {
        state.thread(&thread_id).is_some()
    }));
    app.refresh();
    app.select_thread(&thread_id);
    link.commands
        .send(UiCommand::Send {
            thread_id: thread_id.clone(),
            text: "Run the command".to_owned(),
            model: None,
        })
        .expect("the bridge takes commands");

    let request_id = wait_for_open_card(&mut app);
    app.respond(&request_id, ApprovalDecision::Accept);
    assert!(
        app.responding.contains(&request_id),
        "the card shows it is answering"
    );
    wait_until_answered(&mut app, &store, &thread_id);
    assert!(app.responding.is_empty(), "no card is left answering");

    drop(guard);
    assert_eq!(
        server_children(),
        Vec::<u32>::new(),
        "closing the window stops its server"
    );
}
