//! `--headless-snapshot <out-dir>`: starts a real `t3-server` in a scratch state directory, fills
//! it through the client runtime (projects, threads, Replay (dev) turns, a terminal session),
//! synchronises a store from it and renders the workspace shell to PNGs and layout trees with
//! Rune's real renderer, no display server needed.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use rune::App as RuneApp;
use t3_client_runtime::commands::{self, ModelSelection};
use t3_client_runtime::local_server::{LocalServer, LocalServerOptions};
use t3_client_runtime::store::{ClientStore, ConnectionStatus};
use t3_client_runtime::wire::TerminalOpenInput;
use t3_client_runtime::{ClientError, StoreHandle, T3Client, sync};

use crate::app::{self, App, DRAWER_TERMINAL_ID};
use crate::error::UiError;

const WAIT: Duration = Duration::from_secs(60);

/// One rendered variant.
#[derive(Debug, Clone, Copy)]
pub struct Variant {
    /// The file stem.
    pub name: &'static str,
    /// Window width in points.
    pub width: u32,
    /// Window height in points.
    pub height: u32,
    /// The appearance.
    pub dark: bool,
    /// Whether the terminal drawer is open.
    pub terminal_open: bool,
    /// Render as offline, with this reason.
    pub offline: Option<&'static str>,
    /// The user's sidebar choice (`None` follows the window width).
    pub sidebar: Option<bool>,
}

/// The variants a snapshot run renders.
pub const VARIANTS: [Variant; 6] = [
    Variant {
        name: "dark-1440x900",
        width: 1440,
        height: 900,
        dark: true,
        terminal_open: false,
        offline: None,
        sidebar: None,
    },
    Variant {
        name: "light-1440x900",
        width: 1440,
        height: 900,
        dark: false,
        terminal_open: false,
        offline: None,
        sidebar: None,
    },
    Variant {
        name: "dark-terminal-1280x720",
        width: 1280,
        height: 720,
        dark: true,
        terminal_open: true,
        offline: None,
        sidebar: None,
    },
    Variant {
        name: "dark-compact-1024x700",
        width: 1024,
        height: 700,
        dark: true,
        terminal_open: false,
        offline: None,
        sidebar: None,
    },
    Variant {
        name: "dark-offline-1440x900",
        width: 1440,
        height: 900,
        dark: true,
        terminal_open: false,
        offline: Some("websocket failed: Connection refused (os error 111)"),
        sidebar: None,
    },
    Variant {
        name: "light-narrow-sidebar-700x600",
        width: 700,
        height: 600,
        dark: false,
        terminal_open: false,
        offline: None,
        sidebar: Some(true),
    },
];

/// One seeded thread: where it lives, what it is called and what was asked on it.
struct SeedThread {
    project: usize,
    title: &'static str,
    branch: &'static str,
    prompts: &'static [&'static str],
    visited: bool,
    settled: bool,
}

const PROJECTS: [(&str, &str); 3] = [
    ("postplan", "t3/share-links"),
    ("t3code", "t3/screenshot-cropping"),
    ("harbor-api", "feat/search-rate-limit"),
];

const THREADS: [SeedThread; 6] = [
    SeedThread {
        project: 0,
        title: "Disk and RAM check",
        branch: "main",
        prompts: &["How much disk and memory does this box have left?"],
        visited: true,
        settled: true,
    },
    SeedThread {
        project: 2,
        title: "Rate limit the public search endpoint",
        branch: "feat/search-rate-limit",
        prompts: &[
            "Add a rate limit to the public search endpoint: 60 requests per minute per API key.",
        ],
        visited: true,
        settled: false,
    },
    SeedThread {
        project: 1,
        title: "Dark mode dashboard polish",
        branch: "t3/dark-dashboard",
        prompts: &[],
        visited: true,
        settled: false,
    },
    SeedThread {
        project: 0,
        title: "Require login for uploads",
        branch: "t3/require-login",
        prompts: &["Only signed-in users may upload files; anonymous uploads get a 401."],
        visited: true,
        settled: false,
    },
    SeedThread {
        project: 1,
        title: "Built-in screenshot cropping",
        branch: "t3/screenshot-cropping",
        prompts: &["Let people crop a screenshot before it is attached to the composer."],
        visited: false,
        settled: false,
    },
    SeedThread {
        project: 0,
        title: "Add expiring draft share links",
        branch: "t3/share-links",
        prompts: &[
            "Add expiring share links to drafts, so a link stops working after seven days.",
            "/replay tool",
            "Summarise what changed for the pull request.",
        ],
        visited: true,
        settled: false,
    },
];

fn git(repo: &Path, args: &[&str]) -> Result<(), UiError> {
    let status = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .map_err(|error| UiError::Seed(format!("git {args:?}: {error}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(UiError::Seed(format!("git {args:?} exited {status}")))
    }
}

/// A repository on `branch` with one edited and one new file, so the VCS line has something.
fn seed_repository(root: &Path, name: &str, branch: &str) -> Result<String, UiError> {
    let repo = root.join(name);
    let write = |path: &str, body: &str| {
        std::fs::write(repo.join(path), body).map_err(|error| UiError::Seed(error.to_string()))
    };
    std::fs::create_dir_all(repo.join("src")).map_err(|error| UiError::Seed(error.to_string()))?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    git(&repo, &["config", "user.email", "snapshots@t3.invalid"])?;
    git(&repo, &["config", "user.name", "T3 Snapshots"])?;
    write("README.md", &format!("# {name}\n"))?;
    write("src/links.ts", "export const ttlDays = 30;\n")?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-q", "-m", "Initial commit"])?;
    git(&repo, &["checkout", "-q", "-b", branch])?;
    write(
        "src/links.ts",
        "export const ttlDays = 7;\nexport const expiresAt = (from: Date) =>\n  new Date(from.getTime() + ttlDays * 86_400_000);\n",
    )?;
    write(
        "src/links.test.ts",
        "import { expiresAt } from \"./links\";\n",
    )?;
    Ok(repo.display().to_string())
}

async fn wait_for(
    store: &StoreHandle,
    what: &str,
    mut ready: impl FnMut(&ClientStore) -> bool,
) -> Result<(), UiError> {
    let mut revisions = store.subscribe();
    let wait = async {
        loop {
            if store.read(&mut ready) {
                return Ok(());
            }
            if revisions.changed().await.is_err() {
                return Err(UiError::Seed(format!(
                    "the store closed waiting for {what}"
                )));
            }
        }
    };
    tokio::time::timeout(WAIT, wait)
        .await
        .map_err(|_| UiError::Seed(format!("timed out waiting for {what}")))?
}

fn id(prefix: &str) -> Result<String, UiError> {
    Ok(commands::new_id(prefix)?)
}

/// Runs one Replay (dev) turn and waits until the thread settles.
async fn turn(
    client: &T3Client,
    store: &StoreHandle,
    thread_id: &str,
    prompt: &str,
) -> Result<(), UiError> {
    let before = store.read(|state| {
        state
            .thread(thread_id)
            .and_then(|thread| thread.latest_run_id.as_ref().map(ToString::to_string))
    });
    client
        .dispatch_command(commands::message_dispatch(
            &id("cmd")?,
            thread_id,
            &id("message")?,
            prompt,
        ))
        .await?;
    wait_for(store, "the turn to settle", |state| {
        state.thread(thread_id).is_some_and(|thread| {
            let latest = thread.latest_run_id.as_ref().map(ToString::to_string);
            latest.is_some()
                && latest != before
                && thread.active_run_id.is_none()
                && thread.latest_run_completed_at.flatten().is_some()
        })
    })
    .await
}

/// Fills the server and the store; returns the thread to open and the repository it works in.
async fn seed(
    client: &T3Client,
    store: &StoreHandle,
    root: &Path,
) -> Result<(String, String), UiError> {
    let instance_id = store
        .read(|state| {
            state
                .config()
                .and_then(|config| config.providers.first())
                .and_then(|provider| provider.get("instanceId"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .ok_or_else(|| UiError::Seed("server.getConfig advertises no provider".into()))?;
    let model = ModelSelection {
        instance_id,
        model: "showcase".to_owned(),
    };
    let mut projects = Vec::new();
    for (name, branch) in PROJECTS {
        let repo = seed_repository(root, name, branch)?;
        let project_id = id("project")?;
        client
            .mutate_project(commands::project_create(
                &id("cmd")?,
                &project_id,
                name,
                &repo,
            ))
            .await?;
        projects.push((project_id, repo));
    }
    let mut opened = None;
    for seed in &THREADS {
        let (project_id, repo) = &projects[seed.project];
        let thread_id = id("thread")?;
        let mut command =
            commands::thread_create(&id("cmd")?, &thread_id, project_id, seed.title, &model);
        command["branch"] = serde_json::Value::String(seed.branch.to_owned());
        client.dispatch_command(command).await?;
        wait_for(store, "the new thread", |state| {
            state.thread(&thread_id).is_some()
        })
        .await?;
        for prompt in seed.prompts {
            turn(client, store, &thread_id, prompt).await?;
        }
        if seed.visited {
            client
                .dispatch_command(commands::thread_visit(
                    &id("cmd")?,
                    &thread_id,
                    &commands::now_iso()?,
                ))
                .await?;
        }
        if seed.settled {
            client
                .dispatch_command(commands::thread_settle(&id("cmd")?, &thread_id))
                .await?;
        }
        opened = Some((thread_id, repo.clone()));
    }
    opened.ok_or_else(|| UiError::Seed("no thread was seeded".into()))
}

/// Runs a few commands in a real PTY on the open thread; returns the task observing it.
async fn seed_terminal(
    client: &T3Client,
    store: &StoreHandle,
    thread_id: &str,
    repo: &str,
) -> Result<tokio::task::JoinHandle<Result<(), ClientError>>, UiError> {
    client
        .terminal_open(&TerminalOpenInput {
            thread_id: thread_id.to_owned(),
            terminal_id: DRAWER_TERMINAL_ID.to_owned(),
            cwd: repo.to_owned(),
            cols: Some(110),
            rows: Some(14),
        })
        .await?;
    let observer = tokio::spawn({
        let client = client.clone();
        let store = store.clone();
        let thread_id = thread_id.to_owned();
        async move { sync::run_terminal_sync(&client, &store, &thread_id, DRAWER_TERMINAL_ID).await }
    });
    let has = |needle: &'static str| {
        move |state: &ClientStore| {
            state
                .terminal(thread_id, DRAWER_TERMINAL_ID)
                .is_some_and(|buffer| buffer.lines().iter().any(|line| line.contains(needle)))
        }
    };
    // A plain prompt, then a full-screen clear the store honours like a terminal would.
    client
        .terminal_write(
            thread_id,
            DRAWER_TERMINAL_ID,
            "export PS1='$ ' PROMPT_COMMAND=''; echo T3_READY; printf '\\033[H\\033[2J'\n",
        )
        .await?;
    wait_for(store, "the shell", |state| {
        state
            .terminal(thread_id, DRAWER_TERMINAL_ID)
            .is_some_and(|buffer| buffer.output.contains("T3_READY\r\n"))
    })
    .await?;
    client
        .terminal_write(thread_id, DRAWER_TERMINAL_ID, "git status -sb\n")
        .await?;
    wait_for(store, "git status", has("src/links.test.ts")).await?;
    client
        .terminal_write(thread_id, DRAWER_TERMINAL_ID, "git diff --stat\n")
        .await?;
    wait_for(store, "git diff", has("1 file changed")).await?;
    Ok(observer)
}

/// The live server a snapshot run seeded, kept running while the variants render.
struct Live {
    store: StoreHandle,
    thread_id: String,
    client: T3Client,
    server: LocalServer,
}

impl Live {
    /// Closes the drawer's terminal (so no shell outlives the run) and stops the server.
    async fn shutdown(mut self) {
        let _ = self
            .client
            .terminal_close(&self.thread_id, DRAWER_TERMINAL_ID)
            .await;
        drop(self.client);
        self.server.shutdown().await;
    }
}

/// Starts the server, seeds it and synchronises a store with the thread to open.
async fn live_store(server_bin: PathBuf, scratch: &Path) -> Result<Live, UiError> {
    let mut server = LocalServer::spawn(&LocalServerOptions {
        binary: server_bin,
        t3_home: scratch.join("t3home"),
        port: None,
    })?;
    server.wait_ready(WAIT).await?;
    let client =
        T3Client::connect_with_bootstrap(server.endpoint().clone(), server.bootstrap_token())
            .await?;
    let store = StoreHandle::new();
    sync::load_config(&client, &store).await?;
    let shell = tokio::spawn({
        let client = client.clone();
        let store = store.clone();
        async move { sync::run_shell_sync(&client, &store).await }
    });
    wait_for(&store, "the live shell", |state| {
        state.connection() == ConnectionStatus::Live
    })
    .await?;
    let (thread_id, repo) = seed(&client, &store, &scratch.join("workspaces")).await?;
    let observer = seed_terminal(&client, &store, &thread_id, &repo).await?;
    sync::load_projection(&client, &store, &thread_id).await?;
    sync::load_vcs_status(&client, &store, &repo).await?;
    // The store is complete: freeze it so every variant renders the same state.
    shell.abort();
    observer.abort();
    Ok(Live {
        store,
        thread_id,
        client,
        server,
    })
}

fn render(
    variant: Variant,
    store: &StoreHandle,
    thread_id: &str,
    out_dir: &Path,
) -> Result<PathBuf, UiError> {
    let png = out_dir.join(format!("{}.png", variant.name));
    let tree = out_dir.join(format!("{}.json", variant.name));
    let store = store.clone();
    let thread_id = thread_id.to_owned();
    let now = app::now_ms();
    let state = move || {
        let mut app = App::new(store, None, now);
        app.ui.selected_thread = Some(thread_id);
        app.ui.terminal_open = variant.terminal_open;
        app.sidebar_choice = variant.sidebar;
        app.refresh();
        app
    };
    let argv = vec![
        "--snap".to_owned(),
        png.display().to_string(),
        "--tree".to_owned(),
        tree.display().to_string(),
        "--size".to_owned(),
        format!("{}x{}", variant.width, variant.height),
        "--scale".to_owned(),
        "2".to_owned(),
        "--theme".to_owned(),
        if variant.dark { "dark" } else { "light" }.to_owned(),
        // Settled geometry: the timeline's stick-to-bottom viewport has scrolled to the end.
        "--settle".to_owned(),
    ];
    RuneApp::new(crate::spec())
        .init(state)
        .args(argv)
        .try_run()
        .map_err(UiError::Render)?;
    Ok(png)
}

/// Seeds a live server, then renders every [`VARIANTS`] entry into `out_dir`.
pub fn run(out_dir: &Path, server_bin: PathBuf) -> Result<Vec<PathBuf>, UiError> {
    std::fs::create_dir_all(out_dir).map_err(|error| UiError::Seed(error.to_string()))?;
    let scratch = tempfile::tempdir().map_err(|error| UiError::Seed(error.to_string()))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| UiError::Seed(error.to_string()))?;
    let live = runtime.block_on(live_store(server_bin, scratch.path()))?;
    let rendered = VARIANTS
        .iter()
        .map(|variant| {
            let live_status = live.store.read(ClientStore::connection);
            if let Some(reason) = variant.offline {
                live.store.update(|state| {
                    state.set_connection(ConnectionStatus::Offline(reason.to_owned()));
                });
            }
            let png = render(*variant, &live.store, &live.thread_id, out_dir);
            live.store.update(|state| state.set_connection(live_status));
            png
        })
        .collect();
    runtime.block_on(live.shutdown());
    rendered
}

impl From<ClientError> for UiError {
    fn from(error: ClientError) -> Self {
        Self::Client(error.to_string())
    }
}
