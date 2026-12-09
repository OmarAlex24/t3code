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
                options: None,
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
            &[],
            None,
            commands::DispatchMode::Auto,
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
                options: None,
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
            images: Vec::new(),
            responses: Vec::new(),
            mode: commands::DispatchMode::Auto,
        })
        .expect("the bridge takes commands");

    let request_id = wait_for_open_card(&mut app);
    app.respond(&request_id, ApprovalDecision::Accept);
    assert!(
        app.responding.contains_key(&request_id),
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

/// A window bridged to its own server for a fresh state directory seeded with `settings`, once
/// live; the guard stops the server.
fn live_window(
    home: &Path,
    settings: Option<serde_json::Value>,
) -> (
    StoreHandle,
    t3_ui_rune::app::Link,
    bridge::BridgeGuard,
    tokio::runtime::Runtime,
) {
    if let Some(settings) = settings {
        std::fs::create_dir_all(home.join("userdata")).expect("the state dir");
        std::fs::write(home.join("userdata/settings.json"), settings.to_string())
            .expect("settings.json");
    }
    let store = StoreHandle::new();
    let (link, guard) = bridge::start(
        Target::Auto(AutoStart {
            plan: Plan::Home(home.to_path_buf()),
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
        state.connection() == ConnectionStatus::Live && state.config().is_some()
    }));
    (store, link, guard, waiter)
}

fn saved_settings(home: &Path) -> serde_json::Value {
    serde_json::from_str(
        &std::fs::read_to_string(home.join("userdata/settings.json")).expect("settings.json"),
    )
    .expect("settings JSON")
}

fn gateway_server(state: &ClientStore, name: &str) -> Option<(String, Option<String>)> {
    state.mcp_gateway()?.servers.iter().find_map(|server| {
        (server.name == name).then(|| (server.summary.clone(), server.unavailable.clone()))
    })
}

/// `server.updateSettings` replaces an `mcpServers` entry whole: turning a server off and on
/// again from the panel keeps its transport, headers, OAuth client and secrets.
#[cfg(target_os = "linux")]
#[test]
fn toggling_an_mcp_server_keeps_its_whole_config() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let scratch = tempfile::tempdir().expect("a scratch dir");
    let home = scratch.path().join("state");
    let docs = json!({
        "type": "http",
        "url": "https://mcp.example.com/mcp",
        "headers": [{ "name": "Authorization", "value": "Bearer header-secret", "sensitive": true }],
        "oauth": { "clientId": "client-1", "clientSecret": { "value": "oauth-secret", "sensitive": true } },
    });
    let files = json!({
        "type": "stdio",
        "command": "npx",
        "args": ["-y", "files-mcp"],
        "env": [
            { "name": "TOKEN", "value": "env-secret", "sensitive": true },
            { "name": "MODE", "value": "fast", "sensitive": false },
        ],
    });
    let (store, link, guard, waiter) = live_window(
        &home,
        Some(json!({
            "mcpGatewayEnabled": true,
            "mcpServers": {
                "docs": { "enabled": true, "transport": docs },
                "files": { "enabled": true, "transport": files },
            },
        })),
    );
    let send = |command: UiCommand| link.commands.send(command).expect("the bridge takes it");
    send(UiCommand::LoadMcp);
    waiter.block_on(wait_for(&store, "the MCP servers", |state| {
        gateway_server(state, "docs").is_some()
    }));

    for (name, transport) in [("docs", &docs), ("files", &files)] {
        send(UiCommand::SetMcpEnabled {
            name: name.to_owned(),
            enabled: false,
        });
        waiter.block_on(wait_for(&store, "the server turned off", |_| {
            saved_settings(&home)["mcpServers"][name]["enabled"] == json!(false)
        }));
        let saved = saved_settings(&home);
        assert_eq!(
            &saved["mcpServers"][name]["transport"], transport,
            "{name}: turning it off keeps its transport and secrets"
        );
        send(UiCommand::SetMcpEnabled {
            name: name.to_owned(),
            enabled: true,
        });
        waiter.block_on(wait_for(&store, "the server turned on", |_| {
            saved_settings(&home)["mcpServers"][name]["enabled"] == json!(true)
        }));
        assert_eq!(
            &saved_settings(&home)["mcpServers"][name]["transport"],
            transport,
            "{name}: turning it on again keeps its transport and secrets"
        );
    }
    send(UiCommand::SetMcpEnabled {
        name: "docs".to_owned(),
        enabled: false,
    });
    waiter.block_on(wait_for(&store, "docs listed as turned off", |state| {
        gateway_server(state, "docs").is_some_and(|(_, why)| why.as_deref() == Some("turned-off"))
    }));
    let listed = store.read(|state| {
        (
            gateway_server(state, "docs"),
            gateway_server(state, "files"),
        )
    });
    assert_eq!(
        listed,
        (
            Some((
                "https://mcp.example.com/mcp".to_owned(),
                Some("turned-off".to_owned())
            )),
            Some((
                "npx -y files-mcp".to_owned(),
                Some("runs-locally".to_owned())
            )),
        ),
        "both servers stay visible in mcpGateway.servers with their transports"
    );
    drop(guard);
}

/// The rules of `command` in the window's config, as `(key, when)`.
fn rules_of(state: &ClientStore, command: &str) -> Vec<(String, Option<String>)> {
    use t3_client_runtime::view_model::keybindings::{key_text, keybinding_rows};
    state.config().map_or_else(Vec::new, |config| {
        keybinding_rows(&config.keybindings)
            .into_iter()
            .filter(|row| row.command == command)
            .map(|row| (key_text(&row.keys), row.when))
            .collect()
    })
}

/// The rules the keybindings file saves for `command`.
fn saved_rules(path: &str, command: &str) -> Vec<serde_json::Value> {
    let saved: serde_json::Value = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!([]));
    saved
        .as_array()
        .into_iter()
        .flatten()
        .filter(|rule| rule["command"] == json!(command))
        .cloned()
        .collect()
}

/// The command bound in two contexts, and the context of its second (macOS) row.
const COMMAND: &str = "terminal.previous";
const MAC: &str = "terminalFocus && isMac";

/// A command bound in two contexts: editing one row keeps that row's `when`, editing it again
/// replaces the saved rule in one write, and resetting removes it, `when` and all.
#[cfg(target_os = "linux")]
#[test]
fn editing_and_resetting_a_contextual_shortcut_keeps_its_when() {
    use t3_ui_rune::app::keys_dispatch;
    use t3_ui_rune::view::keybindings_panel::KeybindingAction;
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let scratch = tempfile::tempdir().expect("a scratch dir");
    let home = scratch.path().join("state");
    let (store, link, guard, waiter) = live_window(&home, None);
    let config_path = store.read(|state| {
        state
            .config()
            .map(|config| config.keybindings_config_path.to_string())
            .expect("the config")
    });
    let mut app = App::new(store.clone(), Some(link), now_ms());
    app.mac = true;
    app.refresh();
    let mac_row = |app: &App| {
        app.key_rows
            .iter()
            .position(|row| row.command == COMMAND && row.when.as_deref() == Some(MAC))
            .expect("the macOS row")
    };
    let defaults = store.read(|state| rules_of(state, COMMAND));
    assert_eq!(defaults.len(), 2, "two contexts: {defaults:?}");
    assert_eq!(
        defaults[0].1.as_deref(),
        Some("terminalFocus && !isMac"),
        "the macOS row is not the command's first"
    );

    let record = |app: &mut App, keys: &[&str]| {
        let index = mac_row(app);
        keys_dispatch(app, KeybindingAction::Record(index));
        keys_dispatch(
            app,
            KeybindingAction::Save(index, keys.iter().map(|&key| key.to_owned()).collect()),
        );
    };
    record(&mut app, &["⌃", "⌥", "P"]);
    waiter.block_on(wait_for(&store, "the edited shortcut", |state| {
        rules_of(state, COMMAND) == vec![("ctrl+alt+p".to_owned(), Some(MAC.to_owned()))]
    }));
    assert_eq!(
        saved_rules(&config_path, COMMAND),
        vec![json!({ "key": "ctrl+alt+p", "command": COMMAND, "when": MAC })],
        "the edited row keeps its own when"
    );

    app.refresh();
    record(&mut app, &["⌃", "⌥", "O"]);
    waiter.block_on(wait_for(&store, "the re-edited shortcut", |state| {
        rules_of(state, COMMAND) == vec![("ctrl+alt+o".to_owned(), Some(MAC.to_owned()))]
    }));
    assert_eq!(
        saved_rules(&config_path, COMMAND),
        vec![json!({ "key": "ctrl+alt+o", "command": COMMAND, "when": MAC })],
        "the replaced rule is gone in the same write"
    );

    app.refresh();
    let index = mac_row(&app);
    keys_dispatch(&mut app, KeybindingAction::Reset(index));
    waiter.block_on(wait_for(&store, "the defaults back", |state| {
        rules_of(state, COMMAND) == defaults
    }));
    assert_eq!(
        saved_rules(&config_path, COMMAND),
        Vec::<serde_json::Value>::new(),
        "resetting removes the rule under its when"
    );
    drop(guard);
}

/// A real `t3-server` another app runs on `home` (standing in for T3 Code Nightly on `~/.t3`),
/// and its environment id.
fn external_server(
    waiter: &tokio::runtime::Runtime,
    home: &Path,
) -> (
    autostart::ManagedServer,
    t3_client_runtime::auth::ServerEndpoint,
    String,
) {
    let started = waiter
        .block_on(autostart::start(&AutoStart {
            plan: Plan::Home(home.to_path_buf()),
            server_bin: Some(server_binary()),
            cli_bin: Some(cli_binary()),
        }))
        .expect("the external server starts");
    let environment_id = std::fs::read_to_string(home.join("userdata/environment-id"))
        .expect("its environment id")
        .trim()
        .to_owned();
    (
        started.managed.expect("the test owns it"),
        started.endpoint,
        environment_id,
    )
}

fn current_thread() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
}

/// The app's zero-flag start on `state_dir`.
fn app_target(state_dir: &Path) -> Target {
    Target::Auto(AutoStart {
        plan: Plan::Home(state_dir.to_path_buf()),
        server_bin: Some(server_binary()),
        cli_bin: None,
    })
}

fn link_kind(state: &ClientStore) -> Option<ServerLinkKind> {
    state.server_link().map(|link| link.kind.clone())
}

fn environment_of(state: &ClientStore) -> Option<String> {
    state
        .config()
        .map(|config| config.environment.environment_id.to_string())
}

/// What a directory holds: every entry's name, length and modification time.
fn listing(dir: &Path) -> Vec<(String, u64, std::time::SystemTime)> {
    let mut entries: Vec<_> = walk(dir)
        .into_iter()
        .map(|path| {
            let meta = std::fs::symlink_metadata(&path).expect("metadata");
            (
                path.display().to_string(),
                meta.len(),
                meta.modified().expect("mtime"),
            )
        })
        .collect();
    entries.sort();
    entries
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = vec![dir.to_path_buf()];
    for entry in std::fs::read_dir(dir).expect("a directory").flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else {
            found.push(path);
        }
    }
    found
}

/// Discovery only reads a T3 home's runtime record and environment id: it finds the real server
/// they name, and refuses a record whose environment or host does not match, leaving the home
/// exactly as it was.
#[cfg(target_os = "linux")]
#[test]
fn live_server_discovery_is_read_only_and_verified() {
    use t3_client_runtime::local_server::discover_running_server;
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let waiter = current_thread();
    let scratch = tempfile::tempdir().expect("a scratch dir");
    let (server, endpoint, environment_id) =
        external_server(&waiter, &scratch.path().join("server"));
    let runtime_record: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(scratch.path().join("server/userdata/server-runtime.json"))
            .expect("the runtime record"),
    )
    .expect("JSON");
    // A home holding only what discovery may read, so any write to it would show.
    let observed = |name: &str, record: &serde_json::Value, id: &str| {
        let home = scratch.path().join(name);
        std::fs::create_dir_all(home.join("userdata")).expect("userdata");
        std::fs::write(
            home.join("userdata/server-runtime.json"),
            record.to_string(),
        )
        .expect("record");
        std::fs::write(home.join("userdata/environment-id"), id).expect("environment-id");
        home
    };
    let home = observed("live", &runtime_record, &environment_id);
    let before = listing(&home);
    let found = waiter
        .block_on(discover_running_server(&home))
        .expect("the running server is found");
    assert_eq!(found.endpoint, endpoint);
    assert_eq!(found.environment_id, environment_id);
    assert!(!found.label.is_empty());
    assert!(
        found
            .server_version
            .as_deref()
            .is_some_and(|version| !version.is_empty()),
        "{found:?}"
    );
    assert_eq!(listing(&home), before, "discovery wrote nothing");

    let other = observed("other", &runtime_record, "another-environment");
    assert!(
        waiter.block_on(discover_running_server(&other)).is_none(),
        "a record naming another environment is refused"
    );
    let mut remote = runtime_record.clone();
    remote["origin"] = json!(format!(
        "http://192.0.2.1:{}",
        endpoint.authority().rsplit(':').next().expect("a port")
    ));
    let remote = observed("remote", &remote, &environment_id);
    assert!(
        waiter.block_on(discover_running_server(&remote)).is_none(),
        "a non-loopback origin is refused"
    );
    waiter.block_on(server.shutdown());
}

/// Pairing with a server another app runs saves the bearer (`0600`); the next zero-flag launch
/// reconnects to that same server with it, without pairing again and without starting a server
/// of its own; "Disconnect & use local server" forgets it and starts the app's own server.
#[cfg(target_os = "linux")]
#[test]
fn a_paired_session_survives_a_restart_and_disconnects_to_local() {
    use std::os::unix::fs::PermissionsExt as _;
    use t3_client_runtime::local_server::mint_pairing_token;
    use t3_client_runtime::paired_session;
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let waiter = current_thread();
    let scratch = tempfile::tempdir().expect("a scratch dir");
    let live_home = scratch.path().join("live");
    let (server, endpoint, environment_id) = external_server(&waiter, &live_home);
    let external_pid = server.pid().expect("running");
    let state_dir = scratch.path().join("rune");
    let saved_file = paired_session::path(&state_dir);

    // First launch: no saved session, so the app starts its own server, then pairs.
    let store = StoreHandle::new();
    let (link, guard) = bridge::start(app_target(&state_dir), &store, Arc::default());
    waiter.block_on(wait_for(&store, "the app's own server", |state| {
        state.connection() == ConnectionStatus::Live
            && matches!(link_kind(state), Some(ServerLinkKind::Started { .. }))
    }));
    let token = mint_pairing_token(&cli_binary(), &live_home).expect("a pairing token");
    link.commands
        .send(UiCommand::Connect(Target::Remote {
            origin: endpoint.origin().to_owned(),
            bootstrap_token: token,
        }))
        .expect("the bridge takes it");
    waiter.block_on(wait_for(&store, "the paired server", |state| {
        state.connection() == ConnectionStatus::Live
            && link_kind(state) == Some(ServerLinkKind::Paired)
            && environment_of(state).as_deref() == Some(environment_id.as_str())
            && state.saved_session().is_some()
    }));
    let mode = std::fs::metadata(&saved_file)
        .expect("paired-session.json")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let saved = paired_session::load(&state_dir).expect("a usable saved session");
    assert_eq!(saved.environment_id, environment_id);
    assert_eq!(saved.origin, endpoint.origin().trim_end_matches('/'));
    let project_id = id("project");
    link.commands
        .send(UiCommand::AddProject {
            project_id: project_id.clone(),
            title: "shared".to_owned(),
            workspace_root: scratch.path().display().to_string(),
        })
        .expect("the bridge takes it");
    waiter.block_on(wait_for(&store, "the project", |state| {
        state.project(&project_id).is_some()
    }));
    drop(guard);
    assert_eq!(
        server_children(),
        vec![external_pid],
        "closing the app stopped only its own server"
    );

    // Second launch, zero flags: straight to the saved server with the saved bearer.
    let store = StoreHandle::new();
    let (link, guard) = bridge::start(app_target(&state_dir), &store, Arc::default());
    waiter.block_on(wait_for(&store, "the saved session", |state| {
        state.connection() == ConnectionStatus::Live
            && link_kind(state) == Some(ServerLinkKind::Paired)
            && state.project(&project_id).is_some()
    }));
    assert_eq!(
        store.read(environment_of),
        Some(environment_id.clone()),
        "the same server"
    );
    assert!(store.read(|state| state.saved_session().is_some()));
    assert_eq!(
        server_children(),
        vec![external_pid],
        "no server of its own was started"
    );

    link.commands
        .send(UiCommand::DisconnectPaired)
        .expect("the bridge takes it");
    waiter.block_on(wait_for(&store, "the app's own server again", |state| {
        state.connection() == ConnectionStatus::Live
            && matches!(link_kind(state), Some(ServerLinkKind::Started { .. }))
    }));
    assert!(!saved_file.exists(), "the saved session is forgotten");
    assert!(store.read(|state| state.saved_session().is_none()));
    assert_eq!(
        server_children().len(),
        2,
        "the external one and the app's own"
    );
    drop(guard);
    waiter.block_on(server.shutdown());
    assert_eq!(server_children(), Vec::<u32>::new());
}

/// A saved bearer the verified server refuses (revoked, expired) is forgotten at once: the
/// window goes `Offline` saying so, and switching to the local server recovers.
#[cfg(target_os = "linux")]
#[test]
fn a_revoked_saved_session_goes_offline_and_recovers_locally() {
    use t3_client_runtime::auth::AccessToken;
    use t3_client_runtime::paired_session::{self, PairedSession};
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let waiter = current_thread();
    let scratch = tempfile::tempdir().expect("a scratch dir");
    let (server, endpoint, environment_id) = external_server(&waiter, &scratch.path().join("live"));
    let state_dir = scratch.path().join("rune");
    let revoked = AccessToken {
        token: "a-bearer-the-server-never-issued".to_owned(),
        expires_in: None,
        scope: String::new(),
    };
    paired_session::save(
        &state_dir,
        &PairedSession::new(&endpoint, &environment_id, "Nightly", &revoked),
    )
    .expect("a saved session");

    let store = StoreHandle::new();
    let (link, guard) = bridge::start(app_target(&state_dir), &store, Arc::default());
    waiter.block_on(wait_for(&store, "the revoked session", |state| {
        matches!(state.connection(), ConnectionStatus::Offline(why) if why.contains("expired or was revoked"))
    }));
    assert!(!paired_session::path(&state_dir).exists(), "forgotten");
    assert!(store.read(|state| state.saved_session().is_none()));
    assert_eq!(server_children().len(), 1, "nothing was started meanwhile");

    link.commands
        .send(UiCommand::ConnectLocal)
        .expect("the bridge takes it");
    waiter.block_on(wait_for(&store, "the local server", |state| {
        state.connection() == ConnectionStatus::Live
            && matches!(link_kind(state), Some(ServerLinkKind::Started { .. }))
    }));
    drop(guard);
    waiter.block_on(server.shutdown());
    assert_eq!(server_children(), Vec::<u32>::new());
}
