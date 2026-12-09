//! `--headless-snapshot <out-dir>`: starts a real `t3-server` in a scratch state directory, fills
//! it through the client runtime (projects, threads, Replay (dev) turns, a terminal session, MCP
//! servers and a rebound shortcut), synchronises a store from it and renders the workspace shell
//! to PNGs and layout trees with Rune's real renderer, no display server needed. Every panel
//! variant is also laid out headless and audited (overlaps, offscreen and spilling boxes,
//! duplicate keys) into `audit.txt`; a problem fails the run.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use rune::TextEdit;
use serde_json::{Value, json};
use t3_client_runtime::commands::{self, ModelSelection, RuntimeMode};
use t3_client_runtime::local_server::{LocalServer, LocalServerOptions};
use t3_client_runtime::store::{ClientStore, ConnectionStatus, ServerLink, ServerLinkKind};
use t3_client_runtime::utility_rpc::{Feed, Fetched, IssueList, PullRequestList, UsageReport};
use t3_client_runtime::wire::{ShellLocation, ShellStreamItem, TerminalOpenInput};
use t3_client_runtime::{ClientError, StoreHandle, T3Client, sync};

use crate::app::{self, App, DRAWER_TERMINAL_ID, Overlay, Panel};
use crate::error::UiError;
use crate::favicons::{self, FaviconCache};
use crate::view::{issues_panel::IssuesPanel, pull_requests_panel::PullRequestsPanel};

pub mod parity;

pub use parity::export_ui_parity;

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
    /// The open overlay.
    pub overlay: Overlay,
    /// The thread details card open, with Settled expanded; the conversation then holds a
    /// pending approval and a recorded edit, and the card its editors, scripts and subagents
    /// (see [`overlay_agent_requests`] and [`overlay_details`]).
    pub details: bool,
    /// A built-in theme's id; empty draws the default.
    pub theme: &'static str,
    /// The panel shown in the workspace's place.
    pub panel: Option<Panel>,
    /// Keys the layout tree must hold besides the shell's own.
    pub expect: &'static [&'static str],
}

/// The plain shell of Phase 4A's variants.
const SHELL: Variant = Variant {
    name: "",
    width: 1440,
    height: 900,
    dark: true,
    terminal_open: false,
    offline: None,
    sidebar: None,
    overlay: Overlay::None,
    details: false,
    theme: "",
    panel: None,
    expect: &[],
};

/// A panel variant: `panel` open in the shell at `width` x `height`.
const fn panel_variant(
    name: &'static str,
    panel: Panel,
    dark: bool,
    (width, height): (u32, u32),
    expect: &'static [&'static str],
) -> Variant {
    Variant {
        name,
        width,
        height,
        dark,
        panel: Some(panel),
        expect,
        ..SHELL
    }
}

const WIDE: (u32, u32) = (1280, 820);
const SMALL: (u32, u32) = (640, 480);
const GIT: &[&str] = &["panel", "git", "git/header", "git/unstaged", "git/branches"];
const MCP: &[&str] = &["panel", "mcp", "mcp/summary", "mcp/server/linear"];
const KEYS: &[&str] = &["panel", "keys", "keys/list"];
const ENV: &[&str] = &["panel", "env", "env/local"];
const PRS: &[&str] = &["panel", "prs", "prs/toolbar"];
const ISSUES: &[&str] = &["panel", "issues", "issues/toolbar"];
const DESKTOP: (u32, u32) = (1440, 900);
const DETAILS: &[&str] = &[
    "thread-details",
    "thread-details/open-in",
    "thread-details/scripts",
    "thread-details/branch",
    "thread-details/git",
    "thread-details/changes",
    "thread-details/lineage",
    "approval/req-seeded-approval",
    "sidebar/settled",
];

/// The variants a snapshot run renders.
pub const VARIANTS: [Variant; 32] = [
    Variant {
        name: "dark-1440x900",
        width: 1440,
        height: 900,
        dark: true,
        terminal_open: false,
        offline: None,
        sidebar: None,
        ..SHELL
    },
    Variant {
        name: "light-1440x900",
        width: 1440,
        height: 900,
        dark: false,
        terminal_open: false,
        offline: None,
        sidebar: None,
        ..SHELL
    },
    Variant {
        name: "dark-terminal-1280x720",
        width: 1280,
        height: 720,
        dark: true,
        terminal_open: true,
        offline: None,
        sidebar: None,
        ..SHELL
    },
    Variant {
        name: "dark-compact-1024x700",
        width: 1024,
        height: 700,
        dark: true,
        terminal_open: false,
        offline: None,
        sidebar: None,
        ..SHELL
    },
    Variant {
        name: "dark-offline-1440x900",
        width: 1440,
        height: 900,
        dark: true,
        terminal_open: false,
        offline: Some("websocket failed: Connection refused (os error 111)"),
        sidebar: None,
        ..SHELL
    },
    Variant {
        name: "light-narrow-sidebar-700x600",
        width: 700,
        height: 600,
        dark: false,
        terminal_open: false,
        offline: None,
        sidebar: Some(true),
        ..SHELL
    },
    Variant {
        name: "light-ansi-terminal-1440x900",
        dark: false,
        terminal_open: true,
        overlay: Overlay::ModelPicker,
        expect: &["terminal", "model-picker"],
        ..SHELL
    },
    Variant {
        name: "dark-thread-details-1440x900",
        details: true,
        expect: DETAILS,
        ..SHELL
    },
    Variant {
        name: "light-thread-details-1440x900",
        dark: false,
        details: true,
        expect: DETAILS,
        ..SHELL
    },
    Variant {
        name: "ember-thread-details-1440x900",
        details: true,
        theme: "ember",
        expect: DETAILS,
        ..SHELL
    },
    Variant {
        name: "dark-command-palette-1440x900",
        overlay: Overlay::Palette,
        expect: &["palette", "palette/results"],
        ..SHELL
    },
    Variant {
        name: "dark-settings-1440x900",
        overlay: Overlay::Settings,
        expect: &["settings", "settings/nav", "settings/thread-notifications"],
        ..SHELL
    },
    Variant {
        name: "light-settings-1728x1080",
        width: 1728,
        height: 1080,
        dark: false,
        overlay: Overlay::Settings,
        expect: &["settings", "settings/nav", "settings/thread-notifications"],
        ..SHELL
    },
    Variant {
        name: "dark-usage-1440x900",
        overlay: Overlay::Usage,
        expect: &["usage/modal", "usage", "usage/toolbar"],
        ..SHELL
    },
    panel_variant(
        "dark-pull-requests-1440x900",
        Panel::PullRequests,
        true,
        DESKTOP,
        PRS,
    ),
    panel_variant(
        "light-issues-1440x900",
        Panel::Issues,
        false,
        DESKTOP,
        ISSUES,
    ),
    panel_variant("dark-git-1280x820", Panel::Git, true, WIDE, GIT),
    panel_variant("light-git-1280x820", Panel::Git, false, WIDE, GIT),
    panel_variant("dark-git-640x480", Panel::Git, true, SMALL, GIT),
    panel_variant("light-git-640x480", Panel::Git, false, SMALL, GIT),
    panel_variant("dark-mcp-1280x820", Panel::Mcp, true, WIDE, MCP),
    panel_variant("light-mcp-1280x820", Panel::Mcp, false, WIDE, MCP),
    panel_variant("dark-mcp-640x480", Panel::Mcp, true, SMALL, MCP),
    panel_variant("light-mcp-640x480", Panel::Mcp, false, SMALL, MCP),
    panel_variant(
        "dark-keybindings-1280x820",
        Panel::Keybindings,
        true,
        WIDE,
        KEYS,
    ),
    panel_variant(
        "light-keybindings-1280x820",
        Panel::Keybindings,
        false,
        WIDE,
        KEYS,
    ),
    panel_variant(
        "dark-keybindings-640x480",
        Panel::Keybindings,
        true,
        SMALL,
        KEYS,
    ),
    panel_variant(
        "light-keybindings-640x480",
        Panel::Keybindings,
        false,
        SMALL,
        KEYS,
    ),
    panel_variant(
        "dark-environments-1280x820",
        Panel::Environments,
        true,
        WIDE,
        ENV,
    ),
    panel_variant(
        "light-environments-1280x820",
        Panel::Environments,
        false,
        WIDE,
        ENV,
    ),
    panel_variant(
        "dark-environments-640x480",
        Panel::Environments,
        true,
        SMALL,
        ENV,
    ),
    panel_variant(
        "light-environments-640x480",
        Panel::Environments,
        false,
        SMALL,
        ENV,
    ),
];

/// The keys a duplicate counts for in the shell: its own and the panels'.
const AUDITED_KEYS: [&str; 14] = [
    "root",
    "shell",
    "sidebar",
    "workspace",
    "header",
    "panel",
    "git",
    "mcp",
    "keys",
    "env",
    "pair",
    "prs",
    "issues",
    "usage",
];

/// One seeded thread: where it lives, what it is called and what was asked on it.
struct SeedThread {
    project: usize,
    title: &'static str,
    branch: &'static str,
    prompts: &'static [&'static str],
    visited: bool,
    settled: bool,
    archived: bool,
}

/// T3 Code's own icon, which the seeded `t3code` project serves as its favicon.
const T3_FAVICON: &[u8] = include_bytes!("../../../../apps/web/public/favicon.ico");

/// Each project's name, the branch its threads start on, and the favicon it serves.
const PROJECTS: [(&str, &str, Option<&[u8]>); 3] = [
    ("postplan", "t3/share-links", None),
    ("t3code", "t3/screenshot-cropping", Some(T3_FAVICON)),
    ("harbor-api", "feat/search-rate-limit", None),
];

const THREADS: [SeedThread; 7] = [
    SeedThread {
        project: 2,
        title: "Migrate uploads to signed URLs",
        branch: "feat/signed-uploads",
        prompts: &[],
        visited: true,
        settled: false,
        archived: true,
    },
    SeedThread {
        project: 0,
        title: "Disk and RAM check",
        branch: "main",
        prompts: &["How much disk and memory does this box have left?"],
        visited: true,
        settled: true,
        archived: false,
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
        archived: false,
    },
    SeedThread {
        project: 1,
        title: "Dark mode dashboard polish",
        branch: "t3/dark-dashboard",
        prompts: &[],
        visited: true,
        settled: false,
        archived: false,
    },
    SeedThread {
        project: 0,
        title: "Require login for uploads",
        branch: "t3/require-login",
        prompts: &["Only signed-in users may upload files; anonymous uploads get a 401."],
        visited: true,
        settled: false,
        archived: false,
    },
    SeedThread {
        project: 1,
        title: "Built-in screenshot cropping",
        branch: "t3/screenshot-cropping",
        prompts: &["Let people crop a screenshot before it is attached to the composer."],
        visited: false,
        settled: false,
        archived: false,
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
        archived: false,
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
fn seed_repository(
    root: &Path,
    name: &str,
    branch: &str,
    favicon: Option<&[u8]>,
) -> Result<String, UiError> {
    let repo = root.join(name);
    let write = |path: &str, body: &[u8]| {
        std::fs::write(repo.join(path), body).map_err(|error| UiError::Seed(error.to_string()))
    };
    std::fs::create_dir_all(repo.join("src")).map_err(|error| UiError::Seed(error.to_string()))?;
    if let Some(icon) = favicon {
        std::fs::create_dir_all(repo.join("public"))
            .map_err(|error| UiError::Seed(error.to_string()))?;
        write("public/favicon.ico", icon)?;
    }
    git(&repo, &["init", "-q", "-b", "main"])?;
    git(&repo, &["config", "user.email", "snapshots@t3.invalid"])?;
    git(&repo, &["config", "user.name", "T3 Snapshots"])?;
    write("README.md", format!("# {name}\n").as_bytes())?;
    write("src/links.ts", b"export const ttlDays = 30;\n")?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-q", "-m", "Initial commit"])?;
    git(&repo, &["checkout", "-q", "-b", branch])?;
    write(
        "src/links.ts",
        b"export const ttlDays = 7;\nexport const expiresAt = (from: Date) =>\n  new Date(from.getTime() + ttlDays * 86_400_000);\n",
    )?;
    write(
        "src/links.test.ts",
        b"import { expiresAt } from \"./links\";\n",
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
            &[],
            None,
            commands::DispatchMode::Auto,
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
        options: None,
    };
    let mut projects = Vec::new();
    for (name, branch, favicon) in PROJECTS {
        let repo = seed_repository(root, name, branch, favicon)?;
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
        let mut command = commands::thread_create(
            &id("cmd")?,
            &thread_id,
            project_id,
            seed.title,
            &model,
            RuntimeMode::FullAccess,
        );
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
        if seed.archived {
            client
                .dispatch_command(commands::thread_archive(&id("cmd")?, &thread_id))
                .await?;
            continue;
        }
        opened = Some((thread_id, repo.clone()));
    }
    opened.ok_or_else(|| UiError::Seed("no thread was seeded".into()))
}

/// What `sh ../check` prints: a test report in ANSI colours.
const CHECK_SCRIPT: &str = r#"#!/bin/sh
e=$(printf '\033')
printf '%s\n' \
  "${e}[2m RUN ${e}[22m ${e}[36mv3.2.4${e}[39m ${e}[90m/workspaces/postplan${e}[39m" \
  '' \
  " ${e}[32m✓${e}[39m src/links.test.ts ${e}[2m(4 tests) 12ms${e}[22m" \
  " ${e}[32m✓${e}[39m src/share.test.ts ${e}[2m(7 tests) 31ms${e}[22m" \
  " ${e}[31m✗${e}[39m src/upload.test.ts ${e}[2m>${e}[22m ${e}[1mrejects anonymous uploads${e}[22m" \
  "   ${e}[31mAssertionError: expected 200 to be 401${e}[39m" \
  " ${e}[33m⚠${e}[39m ${e}[33m1 snapshot obsolete${e}[39m ${e}[38;5;208m(run with -u)${e}[39m" \
  '' \
  " ${e}[1mTest Files${e}[22m  ${e}[1;32m2 passed${e}[0m ${e}[90m|${e}[39m ${e}[1;31m1 failed${e}[0m" \
  "      ${e}[1mTests${e}[22m  ${e}[1;32m11 passed${e}[0m ${e}[90m|${e}[39m ${e}[1;31m1 failed${e}[0m" \
  "   ${e}[1mDuration${e}[22m  ${e}[38;2;139;92;246m412ms${e}[39m ${e}[7m watch ${e}[27m ${e}[4mpress h for help${e}[24m"
"#;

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
        .terminal_write(
            thread_id,
            DRAWER_TERMINAL_ID,
            "git -c color.ui=always status -sb\n",
        )
        .await?;
    wait_for(store, "git status", has("src/links.test.ts")).await?;
    client
        .terminal_write(
            thread_id,
            DRAWER_TERMINAL_ID,
            "git -c color.ui=always diff --stat\n",
        )
        .await?;
    wait_for(store, "git diff", has("1 file changed")).await?;
    // A test run's report: the 16 colours with bold and dim, a 256-colour and a truecolor run.
    let report = Path::new(repo)
        .parent()
        .ok_or_else(|| UiError::Seed("the repository has no parent".into()))?
        .join("check");
    std::fs::write(&report, CHECK_SCRIPT).map_err(|error| UiError::Seed(error.to_string()))?;
    client
        .terminal_write(thread_id, DRAWER_TERMINAL_ID, "sh ../check\n")
        .await?;
    wait_for(store, "the test report", has("11 passed")).await?;
    Ok(observer)
}

/// Three MCP servers (one turned off, one at a plain-http address agents won't send credentials
/// to) and a rebound shortcut, so the MCP and keybindings panels show real server state.
async fn seed_tools(client: &T3Client) -> Result<(), UiError> {
    let servers = json!({
        "playwright": { "transport": { "type": "stdio", "command": "npx",
            "args": ["@playwright/mcp@latest", "--headless"] } },
        "linear": { "transport": { "type": "http", "url": "https://mcp.linear.app/mcp" } },
        "metrics": { "transport": { "type": "http", "url": "http://metrics.internal:9000/mcp" } },
        "postgres": { "enabled": false, "transport": { "type": "stdio", "command": "uvx",
            "args": ["mcp-server-postgres", "--dsn", "postgres://app@localhost/app"] } },
    });
    let mut patch = serde_json::Map::new();
    patch.insert("mcpServers".into(), servers);
    client.update_settings(patch).await?;
    client
        .upsert_keybinding("mod+shift+y", "terminal.toggle", None, None)
        .await?;
    Ok(())
}

/// What the live server answered the Pull requests, Issues and Usage views' first reads.
struct Utility {
    pull_requests: Option<Fetched<PullRequestList>>,
    issues: Option<Fetched<IssueList>>,
    usage: Option<Fetched<UsageReport>>,
}

impl Utility {
    /// Asks the server each view's first read, as opening the view does.
    async fn read(client: &T3Client) -> Self {
        let mut pull_requests = PullRequestsPanel::default();
        pull_requests.request(None).run(client).await;
        let mut issues = IssuesPanel::default();
        issues.request(None).run(client).await;
        let mut usage = crate::view::usage_modal::UsageView::default();
        usage.request(app::now_ms(), false, None).run(client).await;
        Self {
            pull_requests: pull_requests.feed.take(),
            issues: issues.feed.take(),
            usage: usage.feed.take(),
        }
    }

    /// Lands the answers in `app`'s views, as the runtime thread does.
    fn land(&self, app: &mut App) {
        fn answer<T: Clone>(feed: &Feed<T>, fetched: Option<&Fetched<T>>) {
            if let Some(fetched) = fetched {
                feed.ask(None).answer(fetched.clone());
            }
        }
        answer(&app.pull_requests.feed, self.pull_requests.as_ref());
        answer(&app.issues.feed, self.issues.as_ref());
        answer(&app.usage.feed, self.usage.as_ref());
        crate::view::workspace::take_utility_answers(app);
    }
}

/// The live server a snapshot run seeded, kept running while the variants render.
struct Live {
    store: StoreHandle,
    thread_id: String,
    repo: String,
    client: T3Client,
    server: LocalServer,
    utility: Arc<Utility>,
    favicons: Arc<FaviconCache>,
}

/// The project icons `client` serves, with the icon of the project at `root` decoded before any
/// variant renders, so every snapshot draws it.
async fn warm_favicons(client: &T3Client, root: &Path) -> Result<FaviconCache, UiError> {
    let cache = FaviconCache::new(
        favicons::server_source(client.clone(), tokio::runtime::Handle::current()),
        Arc::new(|| {}),
    );
    let root = root.display().to_string();
    let loaded = async {
        while cache.image(&root).is_none() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(WAIT, loaded)
        .await
        .map_err(|_| UiError::Seed(format!("the favicon of {root} never loaded")))?;
    Ok(cache)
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
        async move { sync::run_shell_sync(&client, &store, None).await }
    });
    wait_for(&store, "the live shell", |state| {
        state.connection() == ConnectionStatus::Live
    })
    .await?;
    let (thread_id, repo) = seed(&client, &store, &scratch.join("workspaces")).await?;
    let observer = seed_terminal(&client, &store, &thread_id, &repo).await?;
    seed_tools(&client).await?;
    sync::load_projection(&client, &store, &thread_id).await?;
    sync::load_vcs(&client, &store, &repo).await?;
    sync::load_settings(&client, &store).await?;
    sync::load_archived(&client, &store).await?;
    sync::load_mcp(&client, &store).await?;
    let utility = Utility::read(&client).await;
    let favicons = warm_favicons(&client, &scratch.join("workspaces").join("t3code")).await?;
    store.update(|state| {
        state.set_server_link(ServerLink {
            origin: server.endpoint().origin().trim_end_matches('/').to_owned(),
            kind: ServerLinkKind::Started {
                t3_home: scratch.join("t3home").display().to_string(),
            },
        });
    });
    // The store is complete: freeze it so every variant renders the same state.
    shell.abort();
    observer.abort();
    Ok(Live {
        store,
        thread_id,
        repo,
        client,
        server,
        utility: Arc::new(utility),
        favicons: Arc::new(favicons),
    })
}

/// The base fields every turn item carries, copied from one the server wrote.
const ITEM_BASE_FIELDS: [&str; 14] = [
    "id",
    "threadId",
    "runId",
    "nodeId",
    "providerThreadId",
    "providerTurnId",
    "nativeItemRef",
    "parentItemId",
    "ordinal",
    "status",
    "title",
    "startedAt",
    "completedAt",
    "updatedAt",
];

/// The seeded approval's request id.
pub const SEEDED_APPROVAL: &str = "req-seeded-approval";

/// Replay (dev) neither asks for approvals nor edits files, so the details snapshot appends what
/// a real agent's run leaves in its projection: a `file_change` whose `diffStr` is the seeded
/// repository's real `git diff`, and a pending command approval with its runtime request. The
/// projection still decodes through the contract, so a malformed item fails the run.
fn overlay_agent_requests(store: &StoreHandle, thread_id: &str, repo: &str) -> Result<(), UiError> {
    let output = Command::new("git")
        .args(["-C", repo, "diff", "--", "src/links.ts"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .map_err(|error| UiError::Seed(format!("git diff: {error}")))?;
    let diff = String::from_utf8_lossy(&output.stdout).into_owned();
    let projection = store
        .read(|state| state.projection(thread_id).cloned())
        .ok_or_else(|| UiError::Seed("no projection to extend".into()))?;
    let mut value =
        serde_json::to_value(&projection).map_err(|error| UiError::Seed(error.to_string()))?;
    let items = value["turnItems"]
        .as_array_mut()
        .ok_or_else(|| UiError::Seed("the projection has no turn items".into()))?;
    let template = items
        .last()
        .cloned()
        .ok_or_else(|| UiError::Seed("the projection has no turn items".into()))?;
    let next_ordinal = items
        .iter()
        .filter_map(|item| item["ordinal"].as_u64())
        .max()
        .unwrap_or(0);
    let item = |id: &str, ordinal: u64, fields: Value| {
        let mut item = serde_json::Map::new();
        for key in ITEM_BASE_FIELDS {
            item.insert(key.to_owned(), template[key].clone());
        }
        item.insert("id".into(), json!(id));
        item.insert("ordinal".into(), json!(ordinal));
        item.insert("parentItemId".into(), Value::Null);
        item.insert("nativeItemRef".into(), Value::Null);
        item.insert("title".into(), Value::Null);
        if let Value::Object(fields) = fields {
            item.extend(fields);
        }
        Value::Object(item)
    };
    let before = items.len();
    items.push(item(
        "item-seeded-edit",
        next_ordinal + 1,
        json!({"type": "file_change", "status": "completed", "fileName": "src/links.ts",
               "diffStr": diff}),
    ));
    items.push(item(
        "item-seeded-approval",
        next_ordinal + 2,
        json!({"type": "approval_request", "status": "running", "requestId": SEEDED_APPROVAL,
               "requestKind": "command", "prompt": "pnpm vitest run src/links.test.ts",
               "reason": "Run the share-link tests before opening the pull request."}),
    ));
    let created = template["updatedAt"].clone();
    value["runtimeRequests"]
        .as_array_mut()
        .ok_or_else(|| UiError::Seed("the projection has no runtime requests".into()))?
        .push(json!({
            "id": SEEDED_APPROVAL, "nodeId": template["nodeId"], "providerTurnId": null,
            "nativeRequestRef": null, "kind": "command", "status": "pending",
            "responseCapability": {"type": "live", "providerSessionId": "replay-session"},
            "createdAt": created, "resolvedAt": null,
        }));
    let extended = serde_json::from_value(value)
        .map_err(|error| UiError::Seed(format!("the extended projection: {error}")))?;
    store.update(|state| state.set_projection(extended));
    let decoded = store.read(|state| {
        state
            .projection(thread_id)
            .map_or(0, |projection| projection.turn_items.len())
    });
    if decoded != before + 2 {
        return Err(UiError::Seed(
            "the seeded edit and approval did not decode as turn items".into(),
        ));
    }
    Ok(())
}

/// What the details card shows that a fresh `t3-server` has nothing of: editors to open the
/// checkout in (the Rust server probes none), two project scripts, and two finished subagents
/// of the thread, which the sidebar keeps out of its list.
fn overlay_details(store: &StoreHandle, thread_id: &str) -> Result<(), UiError> {
    fn seed(what: &'static str) -> impl Fn(serde_json::Error) -> UiError {
        move |error| UiError::Seed(format!("{what}: {error}"))
    }
    let (config, thread, project) = store.read(|state| {
        let thread = state.thread_or_archived(thread_id).cloned();
        let project = thread
            .as_ref()
            .and_then(|thread| state.project(thread.project_id.as_ref()).cloned());
        (state.config().cloned(), thread, project)
    });
    let (Some(config), Some(thread), Some(project)) = (config, thread, project) else {
        return Err(UiError::Seed(
            "no config, thread or project to extend".into(),
        ));
    };
    let mut config = serde_json::to_value(config).map_err(seed("the config"))?;
    config["availableEditors"] = json!(["zed", "cursor", "vscode", "file-manager"]);
    let config = serde_json::from_value(config).map_err(seed("the config"))?;
    let mut project = serde_json::to_value(project).map_err(seed("the project"))?;
    project["scripts"] = json!([
        { "id": "dev", "name": "Dev server", "command": "pnpm dev", "icon": "play",
          "runOnWorktreeCreate": false },
        { "id": "test", "name": "Test", "command": "pnpm test", "icon": "test",
          "runOnWorktreeCreate": false },
    ]);
    let project = serde_json::from_value(project).map_err(seed("the project"))?;
    let agent = |id: &str, title: &str, status: &str| -> Result<_, UiError> {
        let mut agent = serde_json::to_value(&thread).map_err(seed("the thread"))?;
        agent["id"] = json!(id);
        agent["title"] = json!(title);
        agent["status"] = json!(status);
        agent["activeRunId"] = Value::Null;
        agent["lineage"] = json!({ "parentThreadId": thread_id, "rootThreadId": thread_id,
                                   "relationshipToParent": "subagent" });
        serde_json::from_value(agent).map_err(seed("a subagent"))
    };
    let agents = [
        agent("seeded-agent-audit", "Audit share-link expiry", "completed")?,
        agent("seeded-agent-tests", "Write the link tests", "failed")?,
    ];
    store.update(|state| {
        state.set_config(config);
        let mut sequence = state.sequence();
        sequence += 1;
        state.apply_shell_item(ShellStreamItem::ProjectUpdated {
            sequence,
            project: Box::new(project),
        });
        for agent in agents {
            sequence += 1;
            state.apply_shell_item(ShellStreamItem::ThreadUpdated {
                sequence,
                location: ShellLocation::Active,
                thread: Box::new(agent),
            });
        }
    });
    Ok(())
}

/// The window a variant shows, over the live store.
fn window(variant: Variant, live: &Live) -> impl FnOnce() -> App + 'static {
    let store = live.store.clone();
    let thread_id = live.thread_id.clone();
    let utility = Arc::clone(&live.utility);
    let favicons = Arc::clone(&live.favicons);
    let now = app::now_ms();
    move || {
        let mut app = App::new(store, None, now);
        app.favicons = Some(favicons);
        app.ui.selected_thread = Some(thread_id);
        app.ui.terminal_open = variant.terminal_open;
        app.sidebar_choice = variant.sidebar;
        if variant.details {
            app.ui.inspector_open = true;
            app.ui.settled_open = true;
        }
        if !variant.theme.is_empty() {
            variant.theme.clone_into(&mut app.theme_id);
        }
        app.refresh();
        if variant.overlay != Overlay::None {
            app.open_overlay(variant.overlay);
        }
        if variant.overlay == Overlay::Palette {
            app.palette_query = TextEdit::new("li");
            app.palette_edited();
            app.palette_move(1);
        }
        if let Some(panel) = variant.panel {
            app.open_panel(panel);
        }
        utility.land(&mut app);
        app
    }
}

/// Lays `variant` out headless and audits its geometry.
fn audit(variant: Variant, live: &Live) -> (usize, Vec<String>) {
    let points = |value: u32| f32::from(u16::try_from(value).unwrap_or(u16::MAX));
    let size = (points(variant.width), points(variant.height));
    let mut runtime = crate::app()
        .init(window(variant, live))
        .headless_runtime(size, rune::Env::new(variant.dark, 2.0));
    for _ in 0..90 {
        runtime.frame(1.0 / 60.0);
    }
    let layer = (variant.overlay == Overlay::Usage).then_some("usage/modal/layer");
    crate::audit::audit_within(&runtime, size, &AUDITED_KEYS, layer)
}

fn render(variant: Variant, live: &Live, out_dir: &Path) -> Result<PathBuf, UiError> {
    let png = out_dir.join(format!("{}.png", variant.name));
    let tree = out_dir.join(format!("{}.json", variant.name));
    let state = window(variant, live);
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
    crate::app()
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
    let mut overlaid = false;
    let mut report = String::new();
    let mut failed = Vec::new();
    let audited = |variant: &&Variant| variant.panel.is_some() || variant.overlay == Overlay::Usage;
    for variant in VARIANTS.iter().filter(audited) {
        let (elements, problems) = audit(*variant, &live);
        let _ = writeln!(
            report,
            "{}: {elements} elements, {} problems",
            variant.name,
            problems.len()
        );
        for problem in &problems {
            let _ = writeln!(report, "  {problem}");
        }
        if !problems.is_empty() {
            failed.push(variant.name);
        }
    }
    std::fs::write(out_dir.join("audit.txt"), &report)
        .map_err(|error| UiError::Render(error.to_string()))?;
    let rendered: Result<Vec<PathBuf>, UiError> = VARIANTS
        .iter()
        .map(|variant| {
            if variant.details && !overlaid {
                overlay_agent_requests(&live.store, &live.thread_id, &live.repo)?;
                overlay_details(&live.store, &live.thread_id)?;
                overlaid = true;
            }
            let live_status = live.store.read(ClientStore::connection);
            if let Some(reason) = variant.offline {
                live.store.update(|state| {
                    state.set_connection(ConnectionStatus::Offline(reason.to_owned()));
                });
            }
            let png = render(*variant, &live, out_dir);
            live.store.update(|state| state.set_connection(live_status));
            png
        })
        .collect();
    runtime.block_on(live.shutdown());
    if !failed.is_empty() {
        return Err(UiError::Render(format!(
            "layout problems in {failed:?}:\n{report}"
        )));
    }
    rendered
}

impl From<ClientError> for UiError {
    fn from(error: ClientError) -> Self {
        Self::Client(error.to_string())
    }
}
