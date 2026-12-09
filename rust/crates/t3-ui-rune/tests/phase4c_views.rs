//! Phase 4C's standalone panels (git, MCP, keybindings, environments) on Rune's headless runtime:
//! their state helpers and actions, a layout audit of every scene in both appearances, and real
//! PNG renders with their layout trees, decoded and checked for content.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use rune::{AppSpec, Cx, El, Env, Runtime, TextEdit, el};
use t3_ui_rune::theme::Palette;
use t3_ui_rune::view::git_panel::{
    self as git, Branch, Checks, FileStatus, GitAction, GitFile, GitPanel, Mergeable, PullRequest,
    PullRequestState, RemoteOp, Repo,
};
use t3_ui_rune::view::keybindings_panel::{
    self as keys, Category, Keybinding, KeybindingAction, KeybindingsPanel, Recording,
};
use t3_ui_rune::view::mcp_panel::{
    self as mcp, Health, McpAction, McpPanel, McpServer, McpTool, Transport,
};
use t3_ui_rune::view::onboarding::{
    self as env, Access, Connection, Environment, EnvironmentAction, LiveServer, Onboarding,
    PairingError, PairingStatus, PairingTarget,
};
use t3_ui_rune::view::parts::Bind;

const SIZE: (f32, f32) = (1280.0, 820.0);
const PIXELS: (u32, u32) = (2560, 1640);
const PREVIEW_DIR: &str = "/tmp/phase4c-preview";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scene {
    Git,
    GitEmpty,
    Mcp,
    McpEmpty,
    Keys,
    Environments,
    SavedOffline,
    Welcome,
}

impl Scene {
    const ALL: [Self; 8] = [
        Self::Git,
        Self::GitEmpty,
        Self::Mcp,
        Self::McpEmpty,
        Self::Keys,
        Self::Environments,
        Self::SavedOffline,
        Self::Welcome,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Git => "git",
            Self::GitEmpty => "git-empty",
            Self::Mcp => "mcp",
            Self::McpEmpty => "mcp-empty",
            Self::Keys => "keybindings",
            Self::Environments => "environments",
            Self::SavedOffline => "environments-saved-offline",
            Self::Welcome => "welcome",
        }
    }

    /// Keys the scene's layout tree must hold.
    fn expect(self) -> &'static [&'static str] {
        match self {
            Self::Git => &[
                "git/header",
                "git/branch",
                "git/upstream",
                "git/state",
                "git/fetch",
                "git/push",
                "git/branch-filter",
                "git/branch/main",
                "git/error",
                "git/composer",
                "git/commit",
                "git/staged/src/links.ts",
                "git/unstaged/scripts/seed-links.ts",
                "git/pr",
                "git/pr/state",
                "git/pr/checks",
                "git/pr/mergeable",
                "git/staged/toggle",
                "git/unstaged/toggle",
                "git/pr-section/toggle",
            ],
            Self::GitEmpty => &["git/empty", "git/init"],
            Self::Mcp => &[
                "mcp/summary",
                "mcp/search",
                "mcp/degraded",
                "mcp/server/github",
                "mcp/server/github/tools",
                "mcp/server/postgres/redacted",
                "mcp/server/postgres/override",
                "mcp/server/linear/reason",
            ],
            Self::McpEmpty => &["mcp/empty", "mcp/add"],
            Self::Keys => &[
                "keys/config-error",
                "keys/conflicts",
                "keys/search",
                "keys/categories",
                "keys/category/pill",
                "keys/recording",
                "keys/row/0/palette.toggle/conflict",
                "keys/row/6/terminal.toggle/modified",
                "keys/row/7/terminal.clear/when",
            ],
            Self::Environments => &[
                "env/mac",
                "env/mac/current",
                "env/boat/connection",
                "env/boat/access",
                "env/pi/reconnect",
                "pair",
                "pair/access",
                "pair/error",
                "pair/connect",
            ],
            Self::SavedOffline => &[
                "env/recovery/banner",
                "env/recovery/retry",
                "env/recovery/pair",
                "env/recovery/local",
                "env/remote/saved",
                "env/remote/forget",
                "env/live",
                "env/live/origin",
                "env/live/use",
                "pair",
            ],
            Self::Welcome => &["env/welcome", "env/start-local", "pair", "pair/connect"],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Sent {
    Git(GitAction),
    Mcp(McpAction),
    Keys(KeybindingAction),
    Env(EnvironmentAction),
}

struct Host {
    scene: Scene,
    git: GitPanel,
    mcp: McpPanel,
    keys: KeybindingsPanel,
    env: Onboarding,
    sent: Vec<Sent>,
}

fn git_model(host: &mut Host) -> &mut GitPanel {
    &mut host.git
}
fn git_dispatch(host: &mut Host, action: GitAction) {
    if host.git.reduce(&action) {
        host.sent.push(Sent::Git(action));
    }
}
fn mcp_model(host: &mut Host) -> &mut McpPanel {
    &mut host.mcp
}
fn mcp_dispatch(host: &mut Host, action: McpAction) {
    if host.mcp.reduce(&action) {
        host.sent.push(Sent::Mcp(action));
    }
}
fn keys_model(host: &mut Host) -> &mut KeybindingsPanel {
    &mut host.keys
}
fn keys_dispatch(host: &mut Host, action: KeybindingAction) {
    if host.keys.reduce(&action) {
        host.sent.push(Sent::Keys(action));
    }
}
fn env_model(host: &mut Host) -> &mut Onboarding {
    &mut host.env
}
fn env_dispatch(host: &mut Host, action: EnvironmentAction) {
    if host.env.reduce(&action) {
        host.sent.push(Sent::Env(action));
    }
}

fn view(host: &Host, cx: &mut Cx<Host>) -> El {
    let palette = Palette::new(cx.system_dark());
    let panel = match host.scene {
        Scene::Git | Scene::GitEmpty => git::render(
            &host.git,
            &palette,
            cx.window_size().0,
            Bind {
                model: git_model,
                dispatch: git_dispatch,
            },
        ),
        Scene::Mcp | Scene::McpEmpty => mcp::render(
            &host.mcp,
            &palette,
            Bind {
                model: mcp_model,
                dispatch: mcp_dispatch,
            },
        ),
        Scene::Keys => keys::render(
            &host.keys,
            &palette,
            Bind {
                model: keys_model,
                dispatch: keys_dispatch,
            },
        ),
        Scene::Environments | Scene::SavedOffline | Scene::Welcome => env::render(
            &host.env,
            &palette,
            Bind {
                model: env_model,
                dispatch: env_dispatch,
            },
        ),
    };
    el().key("root")
        .w_full()
        .h_full()
        .fill(palette.background)
        .child(panel)
}

fn file(path: &str, status: FileStatus, additions: u32, deletions: u32) -> GitFile {
    GitFile {
        path: path.to_owned(),
        status,
        additions,
        deletions,
    }
}

fn branch(name: &str) -> Branch {
    Branch {
        name: name.to_owned(),
        remote: name.starts_with("origin/"),
    }
}

fn git_fixture() -> GitPanel {
    GitPanel {
        repo: Some(Repo {
            branch: Some("t3/share-links".to_owned()),
            upstream: Some("origin/t3/share-links".to_owned()),
            ahead: 2,
            behind: 1,
            branches: [
                "origin/main",
                "main",
                "t3/share-links",
                "origin/t3/share-links",
                "t3/screenshot-cropping",
                "feat/search-rate-limit",
            ]
            .map(branch)
            .to_vec(),
            staged: vec![
                file("src/links.ts", FileStatus::Modified, 42, 8),
                file("src/routes/share.ts", FileStatus::Added, 88, 0),
            ],
            unstaged: vec![
                file("README.md", FileStatus::Modified, 3, 1),
                file("src/legacy/upload.ts", FileStatus::Deleted, 0, 57),
                file("scripts/seed-links.ts", FileStatus::Untracked, 24, 0),
            ],
            pull_request: Some(PullRequest {
                number: 412,
                title: "Add expiring draft share links".to_owned(),
                state: PullRequestState::Open,
                checks: Checks::Pending,
                passed: 6,
                total: 8,
                mergeable: Mergeable::Clean,
            }),
        }),
        error: Some(
            "git push: rejected (non-fast-forward). Pull first, then push again.".to_owned(),
        ),
        branch_filter: TextEdit::default(),
        subject: TextEdit::new("Add expiring share links"),
        busy: None,
        read_only: false,
        collapsed: std::collections::BTreeSet::new(),
    }
}

fn tool(name: &str, description: &str, read_only: bool) -> McpTool {
    McpTool {
        name: name.to_owned(),
        description: description.to_owned(),
        read_only,
    }
}

fn mcp_fixture() -> McpPanel {
    McpPanel {
        servers: vec![
            McpServer {
                id: "github".to_owned(),
                name: "GitHub".to_owned(),
                transport: Transport::Http,
                endpoint: "https://api.githubcopilot.com/mcp/?access_token=ghp_live123".to_owned(),
                project_override: false,
                health: Health::Connected,
                tools: vec![
                    tool("search_code", "Search code across repositories.", true),
                    tool("get_pull_request", "Read a pull request and its checks.", true),
                    tool("create_issue", "Open an issue in a repository.", false),
                    tool("list_commits", "List commits on a branch.", true),
                ],
            },
            McpServer {
                id: "postgres".to_owned(),
                name: "Postgres (staging)".to_owned(),
                transport: Transport::Stdio,
                endpoint: "npx -y @modelcontextprotocol/server-postgres postgres://admin:s3cret@db.internal:5432/app"
                    .to_owned(),
                project_override: true,
                health: Health::Connected,
                tools: vec![
                    tool("query", "Run a read-only SQL query.", true),
                    tool("list_tables", "List tables and their columns.", true),
                ],
            },
            McpServer {
                id: "linear".to_owned(),
                name: "Linear".to_owned(),
                transport: Transport::Sse,
                endpoint: "https://mcp.linear.app/sse".to_owned(),
                project_override: false,
                health: Health::Degraded(
                    "401 Unauthorized: the OAuth token expired. Sign in again to refresh it."
                        .to_owned(),
                ),
                tools: vec![
                    tool("list_issues", "List issues in a team.", true),
                    tool("update_issue", "Change an issue's state or assignee.", false),
                    tool("create_comment", "Comment on an issue.", false),
                ],
            },
            McpServer {
                id: "browser".to_owned(),
                name: "Browser".to_owned(),
                transport: Transport::Stdio,
                endpoint: "API_KEY=sk-live-123 node ./mcp/browser.js --token abc --headless"
                    .to_owned(),
                project_override: false,
                health: Health::Disabled,
                tools: vec![
                    tool("navigate", "Open a URL.", false),
                    tool("screenshot", "Capture the page.", true),
                ],
            },
        ],
        expanded: ["github".to_owned()].into(),
        collapsed: std::collections::BTreeSet::new(),
        filter: TextEdit::default(),
        adding: false,
        reloads: std::collections::BTreeMap::new(),
    }
}

fn binding(
    command: &str,
    title: &str,
    category: Category,
    keys: &[&str],
    default_keys: &[&str],
    when: Option<&str>,
) -> Keybinding {
    let owned = |keys: &[&str]| keys.iter().map(|key| (*key).to_owned()).collect();
    Keybinding {
        command: command.to_owned(),
        title: title.to_owned(),
        category,
        keys: owned(keys),
        default_keys: owned(default_keys),
        when: when.map(str::to_owned),
    }
}

fn keys_fixture() -> KeybindingsPanel {
    use Category::{Custom, Editor, Navigation, Terminal, Threads};
    KeybindingsPanel {
        bindings: vec![
            binding("palette.toggle", "Command palette", Navigation, &["⌘", "K"], &["⌘", "K"], None),
            binding("settings.open", "Open settings", Navigation, &["⌘", ","], &["⌘", ","], None),
            binding(
                "sidebar.toggle",
                "Toggle sidebar",
                Navigation,
                &["⌘", "B"],
                &["⌘", "B"],
                Some("!terminalFocus"),
            ),
            binding("thread.new", "New thread", Threads, &["⌘", "N"], &["⌘", "N"], None),
            binding("thread.next", "Next thread", Threads, &["⌃", "Tab"], &["⌃", "Tab"], None),
            binding("thread.interrupt", "Stop the run", Threads, &["⌘", "."], &["⌘", "."], None),
            binding("terminal.toggle", "Toggle terminal", Terminal, &["⌘", "J"], &["⌃", "`"], None),
            binding(
                "terminal.clear",
                "Clear terminal",
                Terminal,
                &["⌘", "K"],
                &["⌘", "K"],
                Some("terminalFocus"),
            ),
            binding(
                "composer.send",
                "Send message",
                Editor,
                &["⌘", "↵"],
                &["⌘", "↵"],
                Some("composerFocus"),
            ),
            binding(
                "composer.modelPicker",
                "Pick a model",
                Editor,
                &["⇧", "⌘", "M"],
                &["⇧", "⌘", "M"],
                None,
            ),
            binding("custom.openInCursor", "Open in Cursor", Custom, &["⇧", "⌘", "O"], &[], None),
        ],
        filter: TextEdit::default(),
        category: Category::All,
        recording: Some(Recording {
            index: 4,
            command: "thread.next".to_owned(),
            captured: vec!["⌥".to_owned(), "⌘".to_owned()],
        }),
        config_error: Some(
            "Line 14: expected ',' or '}' after an object entry. The entries after it were skipped."
                .to_owned(),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn environment(
    id: &str,
    name: &str,
    host: &str,
    local: bool,
    connection: Connection,
    latency_ms: Option<u32>,
    counts: (u32, u32),
    access: Access,
    current: bool,
) -> Environment {
    Environment {
        id: id.to_owned(),
        environment_id: None,
        name: name.to_owned(),
        host: host.to_owned(),
        local,
        connection,
        latency_ms,
        projects: counts.0,
        active_threads: counts.1,
        access,
        current,
        saved: false,
    }
}

fn env_fixture() -> Onboarding {
    let mut model = Onboarding {
        environments: vec![
            environment(
                "mac",
                "Mac",
                "localhost:3773",
                true,
                Connection::Live,
                Some(3),
                (6, 2),
                Access::Full,
                true,
            ),
            environment(
                "boat",
                "Boat",
                "boat.tail4b2e.ts.net",
                false,
                Connection::Live,
                Some(48),
                (3, 1),
                Access::Full,
                false,
            ),
            environment(
                "vps",
                "Hetzner VPS",
                "vps.example.dev:3773",
                false,
                Connection::Reconnecting,
                None,
                (2, 0),
                Access::ReadOnly,
                false,
            ),
            environment(
                "pi",
                "Raspberry Pi",
                "pi.local:3773",
                false,
                Connection::Offline,
                None,
                (1, 0),
                Access::ReadOnly,
                false,
            ),
        ],
        ..Onboarding::default()
    };
    model.pairing.server_url = TextEdit::new("http://studio.tail4b2e.ts.net:3773");
    model.pairing.token = TextEdit::new("t3p_9f2c41d7e0");
    model.pairing.access = Some(Access::Full);
    model.pairing.status = PairingStatus::Failed(
        "This pairing token was already used. Run t3 pair again for a new one.".to_owned(),
    );
    model
}

/// The app relaunched onto a saved paired server that is not answering (T3 Code Nightly is
/// closed), while a T3 Code server is running on this computer.
fn saved_offline_fixture() -> Onboarding {
    let mut remote = environment(
        "remote",
        "Nightly",
        "127.0.0.1:3773",
        false,
        Connection::Offline,
        None,
        (0, 0),
        Access::Full,
        true,
    );
    remote.saved = true;
    Onboarding {
        environments: vec![
            environment(
                "local",
                "This computer",
                "Starts on demand",
                true,
                Connection::Offline,
                None,
                (0, 0),
                Access::Full,
                false,
            ),
            remote,
        ],
        live: Some(LiveServer {
            label: "T3 Code (Stable)".to_owned(),
            origin: "http://127.0.0.1:3780".to_owned(),
            version: Some("0.0.27".to_owned()),
        }),
        ..Onboarding::default()
    }
}

fn host(scene: Scene) -> Host {
    let mut host = Host {
        scene,
        git: git_fixture(),
        mcp: mcp_fixture(),
        keys: keys_fixture(),
        env: env_fixture(),
        sent: Vec::new(),
    };
    match scene {
        Scene::GitEmpty => host.git = GitPanel::default(),
        Scene::McpEmpty => host.mcp = McpPanel::default(),
        Scene::Welcome => host.env = Onboarding::default(),
        Scene::SavedOffline => host.env = saved_offline_fixture(),
        _ => {}
    }
    host
}

fn first_host() -> Host {
    host(Scene::Git)
}

fn spec() -> AppSpec<Host> {
    AppSpec::new("Phase 4C views", SIZE, first_host, view)
}

fn runtime(scene: Scene, dark: bool) -> Runtime<Host> {
    let mut runtime = rune::App::new(spec())
        .init(move || host(scene))
        .headless_runtime(SIZE, Env::new(dark, 2.0));
    settle(&mut runtime);
    runtime
}

fn settle(runtime: &mut Runtime<Host>) {
    for _ in 0..60 {
        runtime.frame(1.0 / 60.0);
    }
}

fn click(runtime: &mut Runtime<Host>, key: &str) {
    assert!(runtime.presented(key).is_some(), "{key} is on screen");
    runtime.click(key);
    settle(runtime);
}

fn sent(runtime: &mut Runtime<Host>) -> Vec<Sent> {
    std::mem::take(&mut runtime.state.sent)
}

// ---------------------------------------------------------------------------------------------
// Git

#[test]
fn git_branches_filter_and_list_local_before_remote() {
    let mut model = git_fixture();
    let names = |model: &GitPanel| {
        model
            .filtered_branches()
            .iter()
            .map(|branch| branch.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&model),
        [
            "main",
            "t3/share-links",
            "t3/screenshot-cropping",
            "feat/search-rate-limit",
            "origin/main",
            "origin/t3/share-links",
        ]
    );
    model.branch_filter = TextEdit::new("  SHARE ");
    assert_eq!(names(&model), ["t3/share-links", "origin/t3/share-links"]);
    model.branch_filter = TextEdit::new("nothing-like-this");
    assert!(names(&model).is_empty());
    assert!(GitPanel::default().filtered_branches().is_empty());
}

#[test]
fn git_commit_needs_a_subject_something_staged_and_nothing_running() {
    let mut model = git_fixture();
    assert!(model.can_commit());
    model.subject = TextEdit::new("   ");
    assert!(!model.can_commit(), "a blank subject");
    model.subject = TextEdit::new("Ship it");
    model.busy = Some(RemoteOp::Push);
    assert!(!model.can_commit(), "a push in flight");
    model.busy = None;
    if let Some(repo) = model.repo.as_mut() {
        repo.staged.clear();
    }
    assert!(!model.can_commit(), "nothing staged");
    assert!(!GitPanel::default().can_commit(), "no repository");
    let repo = model.repo.as_mut().expect("a repo");
    assert!(!repo.is_clean());
    repo.unstaged.clear();
    assert!(repo.is_clean());
    assert_eq!(
        [
            FileStatus::Modified,
            FileStatus::Added,
            FileStatus::Deleted,
            FileStatus::Renamed,
            FileStatus::Untracked
        ]
        .map(FileStatus::letter),
        ["M", "A", "D", "R", "U"]
    );
}

#[test]
fn git_rows_stage_unstage_commit_and_switch_branches() {
    let mut runtime = runtime(Scene::Git, true);
    click(&mut runtime, "git/staged/src/links.ts/toggle");
    click(&mut runtime, "git/unstaged/README.md/toggle");
    click(&mut runtime, "git/stage-all");
    click(&mut runtime, "git/commit");
    click(&mut runtime, "git/branch/main");
    click(&mut runtime, "git/pr");
    assert_eq!(
        sent(&mut runtime),
        [
            Sent::Git(GitAction::Unstage("src/links.ts".to_owned())),
            Sent::Git(GitAction::Stage("README.md".to_owned())),
            Sent::Git(GitAction::StageAll),
            Sent::Git(GitAction::Commit("Add expiring share links".to_owned())),
            Sent::Git(GitAction::Checkout("main".to_owned())),
            Sent::Git(GitAction::OpenPullRequest(412)),
        ]
    );
    click(&mut runtime, "git/branch/t3/share-links");
    assert!(
        sent(&mut runtime).is_empty(),
        "the current branch is not a switch"
    );

    runtime.update(|host, _| host.git.subject = TextEdit::default());
    settle(&mut runtime);
    click(&mut runtime, "git/commit");
    assert!(
        sent(&mut runtime).is_empty(),
        "commit is disabled without a subject"
    );
}

#[test]
fn git_remote_operations_run_one_at_a_time_and_errors_dismiss_locally() {
    let mut runtime = runtime(Scene::Git, false);
    click(&mut runtime, "git/push");
    assert_eq!(
        sent(&mut runtime),
        [Sent::Git(GitAction::Remote(RemoteOp::Push))]
    );
    assert_eq!(runtime.state.git.busy, Some(RemoteOp::Push));
    click(&mut runtime, "git/fetch");
    click(&mut runtime, "git/pull");
    assert!(
        sent(&mut runtime).is_empty(),
        "other remote operations wait"
    );

    click(&mut runtime, "git/error/dismiss");
    assert!(runtime.state.git.error.is_none());
    assert!(
        sent(&mut runtime).is_empty(),
        "dismissing is the panel's own"
    );
    assert!(runtime.presented("git/error").is_none());
}

#[test]
fn git_outside_a_repository_offers_to_initialize_one() {
    let mut runtime = runtime(Scene::GitEmpty, true);
    assert!(runtime.presented("git/composer").is_none());
    assert!(runtime.presented("git/fetch").is_none());
    click(&mut runtime, "git/init");
    assert_eq!(sent(&mut runtime), [Sent::Git(GitAction::Init)]);
}

// ---------------------------------------------------------------------------------------------
// MCP

#[test]
fn mcp_summary_counts_servers_by_health_and_tools_of_enabled_ones() {
    let summary = mcp_fixture().summary();
    assert_eq!(
        (
            summary.servers,
            summary.connected,
            summary.degraded,
            summary.disabled,
            summary.tools
        ),
        (4, 2, 1, 1, 9)
    );
    assert_eq!(McpPanel::default().summary(), mcp::Summary::default());
}

#[test]
fn mcp_endpoints_hide_secrets() {
    let cases = [
        (
            "https://api.githubcopilot.com/mcp/?access_token=ghp_live123&org=t3",
            "https://api.githubcopilot.com/mcp/?access_token=••••&org=t3",
            1,
        ),
        (
            "npx server-postgres postgres://admin:s3cret@db.internal:5432/app",
            "npx server-postgres postgres://••••@db.internal:5432/app",
            1,
        ),
        (
            "API_KEY=sk-live-123 LOG=debug node browser.js --token abc --headless",
            "API_KEY=•••• LOG=debug node browser.js --token •••• --headless",
            2,
        ),
        (
            "node server.js --auth-token=xyz",
            "node server.js --auth-token=••••",
            1,
        ),
        (
            "https://mcp.linear.app/sse",
            "https://mcp.linear.app/sse",
            0,
        ),
        ("uvx mcp-server-time", "uvx mcp-server-time", 0),
    ];
    for (endpoint, shown, count) in cases {
        assert_eq!(
            mcp::redact(endpoint),
            (shown.to_owned(), count),
            "{endpoint}"
        );
    }
}

#[test]
fn mcp_search_finds_tools_across_servers_and_opens_their_catalogs() {
    let mut model = mcp_fixture();
    assert_eq!(model.visible_servers().len(), 4);
    assert!(!model.is_expanded(&model.servers[1]));
    model.filter = TextEdit::new("issue");
    let shown: Vec<&str> = model
        .visible_servers()
        .iter()
        .map(|server| server.id.as_str())
        .collect();
    assert_eq!(shown, ["github", "linear"]);
    let linear = &model.servers[2];
    let tools: Vec<&str> = model
        .visible_tools(linear)
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(tools, ["list_issues", "update_issue", "create_comment"]);
    assert!(model.is_expanded(linear), "a search opens what it found");
    model.filter = TextEdit::new("postgres");
    assert_eq!(
        model.visible_tools(&model.servers[1]).len(),
        2,
        "a name match shows all"
    );
    model.filter = TextEdit::new("zzz");
    assert!(model.visible_servers().is_empty());
}

#[test]
fn mcp_cards_toggle_locally_and_send_enable_reload_and_add() {
    let mut runtime = runtime(Scene::Mcp, true);
    assert!(runtime.presented("mcp/server/github/tools").is_some());
    click(&mut runtime, "mcp/server/github/toggle");
    assert!(runtime.presented("mcp/server/github/tools").is_none());
    click(&mut runtime, "mcp/server/postgres/toggle");
    assert!(runtime.presented("mcp/server/postgres/tools").is_some());
    assert!(
        sent(&mut runtime).is_empty(),
        "expanding is the panel's own"
    );

    click(&mut runtime, "mcp/server/github/enabled");
    click(&mut runtime, "mcp/server/linear/reload");
    click(&mut runtime, "mcp/server/linear/reload");
    assert_eq!(
        runtime.state.mcp.reloads.get("linear"),
        Some(&2),
        "each reload turns the glyph once more"
    );
    assert!(runtime.presented("mcp/add-form").is_none());
    click(&mut runtime, "mcp/add");
    assert!(runtime.state.mcp.adding, "Add server opens its card");
    assert!(runtime.presented("mcp/add-form/example").is_some());
    click(&mut runtime, "mcp/add-form/cancel");
    assert!(
        runtime.presented("mcp/add-form").is_none(),
        "Cancel folds it"
    );
    click(&mut runtime, "mcp/add");
    click(&mut runtime, "mcp/add-form/locate");
    assert!(!runtime.state.mcp.adding);
    assert_eq!(
        sent(&mut runtime),
        [
            Sent::Mcp(McpAction::SetEnabled("github".to_owned(), false)),
            Sent::Mcp(McpAction::Reload("linear".to_owned())),
            Sent::Mcp(McpAction::Reload("linear".to_owned())),
            Sent::Mcp(McpAction::AddServer),
        ]
    );

    let mut empty = runtime_for_empty_mcp();
    click(&mut empty, "mcp/add");
    click(&mut empty, "mcp/add-form/locate");
    assert_eq!(sent(&mut empty), [Sent::Mcp(McpAction::AddServer)]);
    assert!(empty.presented("mcp/summary").is_none());
}

fn runtime_for_empty_mcp() -> Runtime<Host> {
    runtime(Scene::McpEmpty, false)
}

// ---------------------------------------------------------------------------------------------
// Keybindings

#[test]
fn keybinding_contexts_overlap_unless_one_negates_the_other() {
    assert!(keys::contexts_overlap(None, None));
    assert!(keys::contexts_overlap(None, Some("terminalFocus")));
    assert!(keys::contexts_overlap(
        Some("terminalFocus"),
        Some("terminalFocus")
    ));
    assert!(keys::contexts_overlap(
        Some("terminalFocus"),
        Some("composerFocus")
    ));
    assert!(!keys::contexts_overlap(
        Some("terminalFocus"),
        Some("!terminalFocus")
    ));
    assert!(!keys::contexts_overlap(
        Some("! terminalFocus"),
        Some("terminalFocus")
    ));
}

#[test]
fn keybinding_conflicts_share_a_chord_in_an_overlapping_context() {
    let mut model = keys_fixture();
    assert_eq!(
        model.conflicts(),
        [keys::Conflict {
            chord: "⌘ K".to_owned(),
            commands: vec!["palette.toggle".to_owned(), "terminal.clear".to_owned()],
            bindings: vec![0, 7],
        }]
    );
    model.bindings[7].when = None;
    model.bindings.push(binding(
        "editor.kill",
        "Delete line",
        Category::Editor,
        &["⌘", "K"],
        &["⌘", "K"],
        Some("!terminalFocus"),
    ));
    let conflicts = model.conflicts();
    assert_eq!(conflicts.len(), 1, "one chord, one conflict");
    assert_eq!(
        conflicts[0].commands,
        ["palette.toggle", "terminal.clear", "editor.kill"]
    );
    model.bindings[7].when = Some("!terminalFocus".to_owned());
    model.bindings[0].when = Some("terminalFocus".to_owned());
    model.bindings.pop();
    assert!(
        model.conflicts().is_empty(),
        "negated contexts never collide"
    );
    let unbound = KeybindingsPanel {
        bindings: vec![
            binding("a", "A", Category::Custom, &[], &[], None),
            binding("b", "B", Category::Custom, &[], &[], None),
        ],
        ..KeybindingsPanel::default()
    };
    assert!(
        unbound.conflicts().is_empty(),
        "unbound commands never collide"
    );
}

#[test]
fn keybindings_filter_by_category_query_and_chord() {
    let mut model = keys_fixture();
    assert_eq!(model.visible().len(), 11);
    model.category = Category::Terminal;
    let commands = |model: &KeybindingsPanel| {
        model
            .visible()
            .iter()
            .map(|(_, binding)| binding.command.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(commands(&model), ["terminal.toggle", "terminal.clear"]);
    model.filter = TextEdit::new("clear");
    assert_eq!(commands(&model), ["terminal.clear"]);
    model.category = Category::All;
    model.filter = TextEdit::new("⌘ K");
    assert_eq!(commands(&model), ["palette.toggle", "terminal.clear"]);
    model.filter = TextEdit::new("THREAD.");
    assert_eq!(
        commands(&model),
        ["thread.new", "thread.next", "thread.interrupt"]
    );
    let modified: Vec<&str> = model
        .bindings
        .iter()
        .filter(|binding| binding.is_modified())
        .map(|binding| binding.command.as_str())
        .collect();
    assert_eq!(modified, ["terminal.toggle", "custom.openInCursor"]);
}

#[test]
fn keybinding_rows_record_save_and_reset() {
    let mut runtime = runtime(Scene::Keys, true);
    click(&mut runtime, "keys/category/Terminal");
    assert_eq!(runtime.state.keys.category, Category::Terminal);
    assert!(runtime.presented("keys/row/0/palette.toggle").is_none());

    click(&mut runtime, "keys/recording/cancel");
    assert!(runtime.state.keys.recording.is_none());
    assert!(runtime.presented("keys/recording").is_none());

    click(&mut runtime, "keys/row/7/terminal.clear/edit");
    assert_eq!(
        runtime.state.keys.recording,
        Some(Recording {
            index: 7,
            command: "terminal.clear".to_owned(),
            captured: Vec::new(),
        })
    );
    click(&mut runtime, "keys/recording/save");
    assert!(sent(&mut runtime).is_empty(), "save waits for keys");
    runtime.update(|host, _| {
        host.keys.recording.as_mut().expect("recording").captured =
            vec!["⌃".to_owned(), "L".to_owned()];
    });
    settle(&mut runtime);
    click(&mut runtime, "keys/recording/save");
    assert!(runtime.state.keys.recording.is_none());

    click(&mut runtime, "keys/row/7/terminal.clear/reset");
    click(&mut runtime, "keys/row/6/terminal.toggle/reset");
    click(&mut runtime, "keys/open-config");
    assert_eq!(
        sent(&mut runtime),
        [
            Sent::Keys(KeybindingAction::Save(
                7,
                vec!["⌃".to_owned(), "L".to_owned()],
            )),
            Sent::Keys(KeybindingAction::Reset(6)),
            Sent::Keys(KeybindingAction::OpenConfig),
        ],
        "an unmodified binding has nothing to reset"
    );
}

#[test]
fn a_broken_keybindings_file_keeps_the_defaults_listed() {
    let runtime = runtime(Scene::Keys, false);
    assert!(runtime.presented("keys/config-error").is_some());
    for (index, binding) in keys_fixture().bindings[..4].iter().enumerate() {
        assert!(
            runtime
                .presented(&format!("keys/row/{index}/{}", binding.command))
                .is_some(),
            "{} still listed",
            binding.command
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Environments

#[test]
fn pairing_reads_a_link_or_a_url_and_token() {
    let target = |url: &str, token: &str| PairingTarget {
        url: url.to_owned(),
        token: token.to_owned(),
    };
    assert_eq!(
        env::parse_pairing("", "http://boat.tail4b2e.ts.net:3773/pair#token=abc123"),
        Ok(target("http://boat.tail4b2e.ts.net:3773", "abc123"))
    );
    assert_eq!(
        env::parse_pairing(
            "http://ignored.dev",
            " http://boat.ts.net/pair#token=t1&x=1 "
        ),
        Ok(target("http://boat.ts.net", "t1")),
        "a pasted link wins over the URL field"
    );
    assert_eq!(
        env::parse_pairing("http://192.168.1.20:3773/pair#token=lan", ""),
        Ok(target("http://192.168.1.20:3773", "lan")),
        "a link in the URL field"
    );
    assert_eq!(
        env::parse_pairing(" http://studio.ts.net/ ", " t3p_1 "),
        Ok(target("http://studio.ts.net", "t3p_1"))
    );
    assert_eq!(
        env::parse_pairing("https://studio.ts.net", "t3p_1"),
        Err(PairingError::TlsUnsupported),
        "a TLS server is refused before anything is reset or sent"
    );
    assert_eq!(
        env::parse_pairing("", "https://boat.ts.net/pair#token=abc"),
        Err(PairingError::TlsUnsupported)
    );
    assert_eq!(
        env::parse_pairing(
            "",
            "https://app.t3.codes/pair?host=http%3A%2F%2F10.0.0.2%3A3773#token=abc"
        ),
        Err(PairingError::InsecureDowngrade),
        "an https link never silently sends its token to an http server"
    );
    assert_eq!(
        env::parse_pairing("http://10.0.0.2:3773", "abc"),
        Ok(target("http://10.0.0.2:3773", "abc")),
        "typing the http address is the explicit way in"
    );
    assert_eq!(
        env::parse_pairing("", "t3p_1"),
        Err(PairingError::MissingUrl)
    );
    assert_eq!(
        env::parse_pairing("studio.ts.net", "t3p_1"),
        Err(PairingError::InvalidUrl)
    );
    assert_eq!(
        env::parse_pairing("https://", "t3p_1"),
        Err(PairingError::InvalidUrl)
    );
    assert_eq!(
        env::parse_pairing("https://studio.ts.net", "  "),
        Err(PairingError::MissingToken)
    );
    assert_eq!(
        env::parse_pairing("", "https://studio.ts.net/pair#token="),
        Err(PairingError::MissingToken)
    );
}

#[test]
fn pairing_validates_only_once_something_is_typed() {
    let mut model = Onboarding::default();
    assert_eq!(model.validation(), None);
    assert_eq!(model.target(), Err(PairingError::MissingUrl));
    model.pairing.server_url = TextEdit::new("ftp://box");
    assert_eq!(model.validation(), Some(PairingError::InvalidUrl));
    model.pairing.server_url = TextEdit::new("http://box.ts.net");
    assert_eq!(model.validation(), Some(PairingError::MissingToken));
    model.pairing.token = TextEdit::new("t3p_1");
    assert_eq!(model.validation(), None);
    model.pairing.server_url = TextEdit::new("https://box.ts.net");
    assert_eq!(model.validation(), Some(PairingError::TlsUnsupported));
}

#[test]
fn environment_cards_switch_unlink_reconnect_and_connect() {
    let mut runtime = runtime(Scene::Environments, true);
    assert!(
        runtime.presented("env/mac/unlink").is_none(),
        "the local server can't be unlinked"
    );
    assert!(
        runtime.presented("env/mac/switch").is_none(),
        "the current one is not a switch"
    );
    click(&mut runtime, "env/boat/switch");
    click(&mut runtime, "env/boat/unlink");
    click(&mut runtime, "env/pi/reconnect");
    click(&mut runtime, "pair/connect");
    assert_eq!(
        sent(&mut runtime),
        [
            Sent::Env(EnvironmentAction::Switch("boat".to_owned())),
            Sent::Env(EnvironmentAction::Unlink("boat".to_owned())),
            Sent::Env(EnvironmentAction::Reconnect("pi".to_owned())),
            Sent::Env(EnvironmentAction::Connect(PairingTarget {
                url: "http://studio.tail4b2e.ts.net:3773".to_owned(),
                token: "t3p_9f2c41d7e0".to_owned(),
            })),
        ]
    );
    assert_eq!(runtime.state.env.pairing.status, PairingStatus::Connecting);
    assert!(runtime.presented("pair/error").is_none());
    click(&mut runtime, "pair/connect");
    assert!(sent(&mut runtime).is_empty(), "one connection at a time");
}

/// A saved session that does not answer offers every way out, and the live server's card fills
/// the pairing form and moves to the token.
#[test]
fn an_offline_saved_session_offers_recovery_and_the_live_server_fills_the_form() {
    let mut runtime = runtime(Scene::SavedOffline, true);
    click(&mut runtime, "env/recovery/retry");
    click(&mut runtime, "env/recovery/local");
    click(&mut runtime, "env/remote/forget");
    assert_eq!(
        sent(&mut runtime),
        [
            Sent::Env(EnvironmentAction::Reconnect("remote".to_owned())),
            Sent::Env(EnvironmentAction::Switch("local".to_owned())),
            Sent::Env(EnvironmentAction::ForgetSaved),
        ]
    );
    click(&mut runtime, "env/recovery/pair");
    assert!(runtime.state.env.pairing.server_url.focused);
    click(&mut runtime, "env/live/use");
    assert!(
        sent(&mut runtime).is_empty(),
        "the form handles both itself"
    );
    let pairing = &runtime.state.env.pairing;
    assert_eq!(pairing.server_url.text, "http://127.0.0.1:3780");
    assert!(pairing.token.focused, "the token is next");
}

#[test]
fn first_run_welcomes_and_blocks_connect_until_the_form_is_valid() {
    let mut runtime = runtime(Scene::Welcome, false);
    assert!(runtime.presented("env/header").is_none());
    assert!(
        runtime.presented("pair/validation").is_none(),
        "no nagging before typing"
    );
    click(&mut runtime, "pair/connect");
    assert!(sent(&mut runtime).is_empty());
    runtime.update(|host, _| host.env.pairing.server_url = TextEdit::new("box.ts.net"));
    settle(&mut runtime);
    assert!(runtime.presented("pair/validation").is_some());
    runtime.update(|host, _| {
        host.env.pairing.token = TextEdit::new("http://box.ts.net:3773/pair#token=t3p_2");
    });
    settle(&mut runtime);
    assert!(
        runtime.presented("pair/validation").is_none(),
        "the link fills both"
    );
    click(&mut runtime, "pair/connect");
    click(&mut runtime, "env/start-local/button");
    assert_eq!(
        sent(&mut runtime),
        [
            Sent::Env(EnvironmentAction::Connect(PairingTarget {
                url: "http://box.ts.net:3773".to_owned(),
                token: "t3p_2".to_owned(),
            })),
            Sent::Env(EnvironmentAction::StartLocal),
        ]
    );
}

// ---------------------------------------------------------------------------------------------
// Layout audit and renders

/// The panels' own keys, the ones a duplicate counts for.
const OWNED: [&str; 7] = ["root", "broken", "git", "mcp", "keys", "env", "pair"];

fn audit<S>(runtime: &Runtime<S>, size: (f32, f32)) -> (usize, Vec<String>) {
    t3_ui_rune::audit::audit(runtime, size, &OWNED)
}

#[allow(clippy::trivially_copy_pass_by_ref)] // `AppSpec::view` takes the state by reference.
fn broken_view(_: &(), _: &mut Cx<()>) -> El {
    el().key("root")
        .w_full()
        .h_full()
        .child(el().key("broken/a").absolute(10.0, 10.0).size(100.0, 100.0))
        .child(el().key("broken/b").absolute(60.0, 60.0).size(100.0, 100.0))
        .child(
            el().key("broken/flat")
                .absolute(300.0, 300.0)
                .size(120.0, 0.0),
        )
        .child(
            el().key("broken/off")
                .absolute(1200.0, 10.0)
                .size(200.0, 40.0),
        )
        .child(
            el().key("broken/box")
                .absolute(500.0, 500.0)
                .size(40.0, 40.0)
                .child(el().key("broken/spill").w(120.0).h(10.0)),
        )
        .child(
            el().absolute(700.0, 500.0)
                .size(10.0, 10.0)
                .child(el().key("broken/twice").size(10.0, 10.0)),
        )
        .child(
            el().absolute(720.0, 500.0)
                .size(10.0, 10.0)
                .child(el().key("broken/twice").size(10.0, 10.0)),
        )
}

#[test]
fn the_audit_flags_overlap_collapse_and_overflow() {
    let mut runtime = rune::App::new(AppSpec::new("broken", SIZE, || (), broken_view))
        .headless_runtime(SIZE, Env::new(true, 2.0));
    settle_any(&mut runtime);
    let (_, problems) = audit(&runtime, SIZE);
    let found = |needle: &str| problems.iter().any(|problem| problem.contains(needle));
    assert!(found("broken/a overlaps broken/b"), "{problems:?}");
    assert!(found("broken/flat has no size"), "{problems:?}");
    assert!(found("broken/off leaves the window"), "{problems:?}");
    assert!(
        found("broken/spill spills out of broken/box"),
        "{problems:?}"
    );
    assert!(found("broken/twice is keyed 2 times"), "{problems:?}");
}

fn settle_any<S>(runtime: &mut Runtime<S>) {
    for _ in 0..60 {
        runtime.frame(1.0 / 60.0);
    }
}

/// A minimal DEFLATE decoder (RFC 1951), enough to read back the renderer's PNGs.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)] // DEFLATE's codes, lengths and symbols are fixed-width fields.
mod inflate {
    struct Bits<'a> {
        data: &'a [u8],
        at: usize,
        buffer: u32,
        count: u32,
    }

    impl Bits<'_> {
        fn take(&mut self, bits: u32) -> u32 {
            while self.count < bits {
                self.buffer |= u32::from(self.data[self.at]) << self.count;
                self.at += 1;
                self.count += 8;
            }
            let value = self.buffer & ((1 << bits) - 1);
            self.buffer >>= bits;
            self.count -= bits;
            value
        }

        fn decode(&mut self, code: &Huffman) -> usize {
            let (mut value, mut first, mut index) = (0i32, 0i32, 0i32);
            for length in 1..16 {
                value |= self.take(1) as i32;
                let count = i32::from(code.counts[length]);
                if value - count < first {
                    return usize::from(code.symbols[(index + value - first) as usize]);
                }
                index += count;
                first = (first + count) << 1;
                value <<= 1;
            }
            panic!("an invalid Huffman code");
        }
    }

    struct Huffman {
        counts: [u16; 16],
        symbols: Vec<u16>,
    }

    impl Huffman {
        fn new(lengths: &[u8]) -> Self {
            let mut counts = [0u16; 16];
            for &length in lengths {
                counts[usize::from(length)] += 1;
            }
            counts[0] = 0;
            let mut offsets = [0u16; 16];
            for length in 1..16 {
                offsets[length] = offsets[length - 1] + counts[length - 1];
            }
            let mut symbols = vec![0u16; lengths.len()];
            for (symbol, &length) in lengths.iter().enumerate() {
                if length != 0 {
                    symbols[usize::from(offsets[usize::from(length)])] = symbol as u16;
                    offsets[usize::from(length)] += 1;
                }
            }
            Self { counts, symbols }
        }
    }

    const LENGTH_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LENGTH_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DISTANCE_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DISTANCE_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];

    fn codes(bits: &mut Bits, out: &mut Vec<u8>, lengths: &Huffman, distances: &Huffman) {
        loop {
            let symbol = bits.decode(lengths);
            match symbol {
                0..=255 => out.push(symbol as u8),
                256 => return,
                _ => {
                    let symbol = symbol - 257;
                    let length = usize::from(LENGTH_BASE[symbol])
                        + bits.take(u32::from(LENGTH_EXTRA[symbol])) as usize;
                    let symbol = bits.decode(distances);
                    let distance = usize::from(DISTANCE_BASE[symbol])
                        + bits.take(u32::from(DISTANCE_EXTRA[symbol])) as usize;
                    let start = out.len() - distance;
                    for offset in 0..length {
                        out.push(out[start + offset]);
                    }
                }
            }
        }
    }

    /// Inflates a raw DEFLATE stream.
    pub fn inflate(data: &[u8]) -> Vec<u8> {
        let mut bits = Bits {
            data,
            at: 0,
            buffer: 0,
            count: 0,
        };
        let mut out = Vec::new();
        loop {
            let last = bits.take(1) == 1;
            match bits.take(2) {
                0 => {
                    bits.buffer = 0;
                    bits.count = 0;
                    let length =
                        usize::from(u16::from_le_bytes([data[bits.at], data[bits.at + 1]]));
                    bits.at += 4;
                    out.extend_from_slice(&data[bits.at..bits.at + length]);
                    bits.at += length;
                }
                1 => {
                    let mut lengths = [0u8; 288];
                    for (symbol, length) in lengths.iter_mut().enumerate() {
                        *length = match symbol {
                            144..=255 => 9,
                            256..=279 => 7,
                            _ => 8,
                        };
                    }
                    codes(
                        &mut bits,
                        &mut out,
                        &Huffman::new(&lengths),
                        &Huffman::new(&[5; 30]),
                    );
                }
                2 => {
                    let literals = bits.take(5) as usize + 257;
                    let distances = bits.take(5) as usize + 1;
                    let code_lengths = bits.take(4) as usize + 4;
                    let mut order = [0u8; 19];
                    for &index in &ORDER[..code_lengths] {
                        order[index] = bits.take(3) as u8;
                    }
                    let order = Huffman::new(&order);
                    let mut lengths = vec![0u8; literals + distances];
                    let mut index = 0;
                    while index < lengths.len() {
                        let symbol = bits.decode(&order);
                        let (value, repeat) = match symbol {
                            0..=15 => (symbol as u8, 1),
                            16 => (lengths[index - 1], 3 + bits.take(2) as usize),
                            17 => (0, 3 + bits.take(3) as usize),
                            _ => (0, 11 + bits.take(7) as usize),
                        };
                        lengths[index..index + repeat].fill(value);
                        index += repeat;
                    }
                    codes(
                        &mut bits,
                        &mut out,
                        &Huffman::new(&lengths[..literals]),
                        &Huffman::new(&lengths[literals..]),
                    );
                }
                _ => panic!("an invalid block type"),
            }
            if last {
                return out;
            }
        }
    }
}

/// A decoded 8-bit RGB(A) PNG: width, height and RGB pixels.
fn decode_png(bytes: &[u8]) -> (u32, u32, Vec<[u8; 3]>) {
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "a PNG signature");
    let word =
        |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let (width, height) = (word(16), word(20));
    let (depth, color, interlace) = (bytes[24], bytes[25], bytes[28]);
    assert_eq!((depth, interlace), (8, 0), "8-bit, not interlaced");
    let channels = match color {
        2 => 3,
        6 => 4,
        other => panic!("color type {other}"),
    };
    let mut compressed = Vec::new();
    let mut at = 8;
    while at < bytes.len() {
        let length = word(at) as usize;
        if &bytes[at + 4..at + 8] == b"IDAT" {
            compressed.extend_from_slice(&bytes[at + 8..at + 8 + length]);
        }
        at += 12 + length;
    }
    let raw = inflate::inflate(&compressed[2..]);
    let stride = width as usize * channels;
    assert_eq!(raw.len(), (stride + 1) * height as usize, "every scanline");
    let mut pixels = vec![0u8; stride * height as usize];
    for row in 0..height as usize {
        let filter = raw[row * (stride + 1)];
        let line = &raw[row * (stride + 1) + 1..(row + 1) * (stride + 1)];
        for index in 0..stride {
            let left = if index >= channels {
                pixels[row * stride + index - channels]
            } else {
                0
            };
            let up = if row > 0 {
                pixels[(row - 1) * stride + index]
            } else {
                0
            };
            let corner = if row > 0 && index >= channels {
                pixels[(row - 1) * stride + index - channels]
            } else {
                0
            };
            let predicted = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => left.midpoint(up),
                4 => {
                    let estimate = i16::from(left) + i16::from(up) - i16::from(corner);
                    let (to_left, to_up, to_corner) = (
                        (estimate - i16::from(left)).abs(),
                        (estimate - i16::from(up)).abs(),
                        (estimate - i16::from(corner)).abs(),
                    );
                    if to_left <= to_up && to_left <= to_corner {
                        left
                    } else if to_up <= to_corner {
                        up
                    } else {
                        corner
                    }
                }
                other => panic!("filter {other}"),
            };
            pixels[row * stride + index] = line[index].wrapping_add(predicted);
        }
    }
    let rgb = pixels
        .chunks_exact(channels)
        .map(|pixel| [pixel[0], pixel[1], pixel[2]])
        .collect();
    (width, height, rgb)
}

fn render_png(scene: Scene, dark: bool, out: &Path) -> PathBuf {
    let stem = format!(
        "{}-{}-{}x{}",
        scene.name(),
        if dark { "dark" } else { "light" },
        SIZE.0,
        SIZE.1
    );
    let png = out.join(format!("{stem}.png"));
    let tree = out.join(format!("{stem}.json"));
    let argv = [
        "--snap",
        &png.display().to_string(),
        "--tree",
        &tree.display().to_string(),
        "--size",
        &format!("{}x{}", SIZE.0, SIZE.1),
        "--scale",
        "2",
        "--theme",
        if dark { "dark" } else { "light" },
        "--settle",
    ]
    .map(str::to_owned)
    .to_vec();
    rune::App::new(spec())
        .init(move || host(scene))
        .args(argv)
        .try_run()
        .unwrap_or_else(|error| panic!("{stem} renders: {error:?}"));
    png
}

#[test]
fn every_scene_lays_out_cleanly_and_renders_in_both_appearances() {
    let out = Path::new(PREVIEW_DIR);
    std::fs::create_dir_all(out).expect("the preview directory");
    let mut report = String::new();
    let mut failures = Vec::new();
    let mut renders = 0;
    for scene in Scene::ALL {
        let mut pngs = Vec::new();
        for dark in [true, false] {
            let appearance = if dark { "dark" } else { "light" };
            let runtime = runtime(scene, dark);
            let (elements, problems) = audit(&runtime, SIZE);
            writeln!(
                report,
                "{}-{appearance}: {elements} elements, {} problems",
                scene.name(),
                problems.len()
            )
            .expect("a String takes writes");
            for problem in &problems {
                writeln!(report, "  {problem}").expect("a String takes writes");
            }
            if !problems.is_empty() {
                failures.push(format!("{}-{appearance}", scene.name()));
            }

            let png = render_png(scene, dark, out);
            let bytes = std::fs::read(&png).expect("the PNG");
            let (width, height, pixels) = decode_png(&bytes);
            assert_eq!((width, height), PIXELS, "{} renders at 2x", png.display());
            let background = pixels[0];
            let inked = pixels
                .iter()
                .filter(|pixel| {
                    pixel
                        .iter()
                        .zip(background)
                        .any(|(channel, base)| channel.abs_diff(base) > 8)
                })
                .count();
            let colors: HashSet<[u8; 3]> = pixels.iter().step_by(7).copied().collect();
            let permille = inked * 1000 / pixels.len();
            writeln!(
                report,
                "  png {}: {inked} inked pixels ({permille}‰), {} colours",
                png.display(),
                colors.len()
            )
            .expect("a String takes writes");
            assert!(permille >= 2, "{} is not blank", png.display());
            assert!(colors.len() > 32, "{} has text and chrome", png.display());
            let luminance = |[red, green, blue]: [u8; 3]| {
                u32::from(red) * 3 + u32::from(green) * 6 + u32::from(blue)
            };
            assert_eq!(
                luminance(background) < 5 * 255,
                dark,
                "{} background matches its appearance",
                png.display()
            );

            let tree: serde_json::Value = serde_json::from_slice(
                &std::fs::read(png.with_extension("json")).expect("the layout tree"),
            )
            .expect("JSON");
            assert_eq!(tree["dark_system"], dark, "{} appearance", png.display());
            let keys: HashSet<&str> = tree["elements"]
                .as_array()
                .expect("elements")
                .iter()
                .filter_map(|element| element["key"].as_str())
                .collect();
            for key in scene.expect() {
                assert!(keys.contains(key), "{} lays out {key}", png.display());
            }
            assert_eq!(tree["animating"], false, "{} is at rest", png.display());
            pngs.push(bytes);
            renders += 1;
        }
        assert_ne!(pngs[0], pngs[1], "{} appearances differ", scene.name());
    }
    std::fs::write(out.join("audit.txt"), &report).expect("the audit report");
    println!("{report}");
    assert_eq!(renders, Scene::ALL.len() * 2);
    assert!(
        failures.is_empty(),
        "layout problems in {failures:?}:\n{report}"
    );
}

// ---------------------------------------------------------------------------------------------
// Review hardening: panics, secrets, contexts, and layout at the smallest window

/// `AppSpec::min_size` for the desktop shell.
const MIN_SIZE: (f32, f32) = (640.0, 480.0);

/// The fixtures with every string as long as a real one gets: branch and file names, titles,
/// endpoints, compound `when` clauses, five-key chords and long hosts.
fn extreme(host: &mut Host) {
    let long = "a-very-long-name-that-keeps-going-well-past-any-sensible-width-for-this-column";
    if let Some(repo) = host.git.repo.as_mut() {
        repo.branch = Some(format!("feature/{long}/{long}"));
        repo.upstream = Some(format!("origin/feature/{long}"));
        repo.branches
            .push(branch(&format!("feature/{long}/{long}")));
        repo.staged.push(file(
            &format!("src/{long}/{long}/{long}.generated.ts"),
            FileStatus::Added,
            123_456,
            0,
        ));
        repo.unstaged.push(file(
            &format!("{long}{long}.md"),
            FileStatus::Modified,
            1,
            98_765,
        ));
        if let Some(pr) = repo.pull_request.as_mut() {
            pr.title = format!("{long} {long} {long}");
        }
    }
    host.git.error = Some(format!("git push: {long} {long} {long} {long}"));
    for server in &mut host.mcp.servers {
        server.name = format!("{} {long}", server.name);
        server.endpoint = format!("{} --flag={long}{long}", server.endpoint);
        for tool in &mut server.tools {
            tool.name = format!("{}_{long}", tool.name);
            tool.description = format!("{} {long} {long}", tool.description);
        }
    }
    for binding in &mut host.keys.bindings {
        binding.title = format!("{} {long}", binding.title);
    }
    host.keys.bindings[7].when =
        Some("terminalFocus && !composerFocus && (sidebarOpen || inspectorOpen)".to_owned());
    host.keys.bindings[9].keys = ["⌃", "⌥", "⇧", "⌘", "PageDown"].map(str::to_owned).to_vec();
    for environment in &mut host.env.environments {
        environment.name = format!("{} {long}", environment.name);
        environment.host = format!("{long}.{long}.ts.net:3773");
        environment.projects = 1_234;
        environment.active_threads = 567;
        environment.latency_ms = environment.latency_ms.map(|_| 12_345);
    }
}

fn runtime_at(scene: Scene, dark: bool, size: (f32, f32), long: bool) -> Runtime<Host> {
    let mut runtime = rune::App::new(spec())
        .init(move || {
            let mut state = host(scene);
            if long {
                extreme(&mut state);
            }
            state
        })
        .headless_runtime(size, Env::new(dark, 2.0));
    settle(&mut runtime);
    runtime
}

fn presented_text(runtime: &Runtime<Host>, needle: &str) -> bool {
    runtime
        .elements()
        .iter()
        .any(|element| element.text.as_deref() == Some(needle))
}

#[test]
fn every_scene_lays_out_cleanly_at_the_smallest_window_and_with_extreme_text() {
    let mut report = String::new();
    let mut failures = Vec::new();
    let mut audits = 0;
    for size in [SIZE, MIN_SIZE] {
        for long in [false, true] {
            for scene in Scene::ALL {
                let runtime = runtime_at(scene, true, size, long);
                let (elements, problems) = audit(&runtime, size);
                let name = format!(
                    "{}-{}x{}{}",
                    scene.name(),
                    size.0,
                    size.1,
                    if long { "-extreme" } else { "" }
                );
                writeln!(
                    report,
                    "{name}: {elements} elements, {} problems",
                    problems.len()
                )
                .expect("a String takes writes");
                for problem in &problems {
                    writeln!(report, "  {problem}").expect("a String takes writes");
                }
                if !problems.is_empty() {
                    failures.push(name);
                }
                audits += 1;
            }
        }
    }
    println!("{report}");
    assert_eq!(audits, Scene::ALL.len() * 4);
    assert!(
        failures.is_empty(),
        "layout problems in {failures:?}:\n{report}"
    );
}

#[test]
fn controls_stay_on_screen_and_reachable_at_the_smallest_window() {
    let inside = |runtime: &Runtime<Host>, key: &str| {
        let elements = runtime.elements();
        let element = elements
            .iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} is laid out"));
        let [x, y, w, h] = element.visible;
        assert!(
            w > 1.0
                && h > 1.0
                && x >= 0.0
                && x + w <= MIN_SIZE.0 + 0.5
                && y + h <= MIN_SIZE.1 + 0.5,
            "{key} is fully visible at 640x480: {:?}",
            element.visible
        );
    };
    let mut git = runtime_at(Scene::Git, true, MIN_SIZE, true);
    for key in [
        "git/branch",
        "git/fetch",
        "git/pull",
        "git/push",
        "git/error/dismiss",
    ] {
        inside(&git, key);
    }
    let branch = git.presented("git/branch").expect("the branch pill").0;
    assert!(
        branch[2] <= 220.5,
        "a long branch is cut, not grown: {branch:?}"
    );
    click(&mut git, "git/push");
    assert_eq!(
        sent(&mut git),
        [Sent::Git(GitAction::Remote(RemoteOp::Push))]
    );

    let mut environments = runtime_at(Scene::Environments, true, MIN_SIZE, true);
    let cards = environments.presented("env/list").expect("the cards").0;
    let pairing = environments
        .presented("env/pairing")
        .expect("the pairing column")
        .0;
    assert!(
        pairing[1] >= cards[1] + cards[3] - 0.5,
        "pairing stacks under the cards when narrow: {cards:?} {pairing:?}"
    );
    assert!(
        (pairing[2] - cards[2]).abs() < 0.5,
        "both fill the width when stacked"
    );
    for key in ["env/boat/unlink", "env/boat/switch"] {
        inside(&environments, key);
    }
    click(&mut environments, "env/boat/unlink");
    click(&mut environments, "env/boat/switch");
    assert_eq!(
        sent(&mut environments),
        [
            Sent::Env(EnvironmentAction::Unlink("boat".to_owned())),
            Sent::Env(EnvironmentAction::Switch("boat".to_owned())),
        ]
    );

    let wide = runtime_at(Scene::Environments, true, SIZE, false);
    let cards = wide.presented("env/list").expect("the cards").0;
    let pairing = wide.presented("env/pairing").expect("the pairing column").0;
    assert!(
        (pairing[1] - cards[1]).abs() < 0.5,
        "side by side when wide"
    );
    assert!(
        (pairing[2] - 380.0).abs() < 0.5,
        "the pairing column keeps 380: {pairing:?}"
    );
}

#[test]
fn a_failing_pull_request_never_underflows_its_count() {
    for (passed, total, shown) in [(9, 8, "Failing"), (8, 8, "Failing"), (5, 8, "3 failing")] {
        let mut runtime = runtime(Scene::Git, true);
        runtime.update(move |host, _| {
            let pr = host
                .git
                .repo
                .as_mut()
                .and_then(|repo| repo.pull_request.as_mut())
                .expect("a pull request");
            pr.checks = Checks::Failing;
            pr.passed = passed;
            pr.total = total;
        });
        settle(&mut runtime);
        assert!(runtime.presented("git/pr/checks").is_some());
        assert!(
            presented_text(&runtime, shown),
            "{passed}/{total} shows {shown:?}"
        );
    }
}

#[test]
fn git_errors_outside_a_repository_dismiss_too() {
    let mut runtime = runtime(Scene::GitEmpty, true);
    runtime.update(|host, _| host.git.error = Some("fatal: not a git repository".to_owned()));
    settle(&mut runtime);
    click(&mut runtime, "git/error/dismiss");
    assert!(runtime.state.git.error.is_none());
    assert!(runtime.presented("git/error").is_none());
    assert!(sent(&mut runtime).is_empty());
}

#[test]
fn mcp_redaction_covers_every_review_vector() {
    let cases = [
        // A pathless URL with a query secret.
        ("https://mcp.dev?token=abc", "https://mcp.dev?token=••••", 1),
        // A fragment secret.
        (
            "https://mcp.dev/sse#token=abc&x=1",
            "https://mcp.dev/sse#token=••••&x=1",
            1,
        ),
        // `@` and `/` in the query are not credentials or a path.
        (
            "https://mcp.dev?next=a/b@c&api_key=k@1/2",
            "https://mcp.dev?next=a/b@c&api_key=••••",
            1,
        ),
        // Credentials and a query secret together, and a URL inside a pair.
        (
            "DATABASE_URL=postgres://u:p@db/app?password=x",
            "DATABASE_URL=postgres://••••@db/app?password=••••",
            2,
        ),
        // Authorization headers, quoted or bare, any case.
        (
            r#"curl -H "Authorization: Bearer sk-1""#,
            r#"curl -H "Authorization: Bearer ••••""#,
            1,
        ),
        (
            "mcp-remote --header AUTHORIZATION: bearer sk-1 --debug",
            "mcp-remote --header AUTHORIZATION: bearer •••• --debug",
            1,
        ),
        (
            r#"--header "X-Api-Key: k1""#,
            r#"--header "X-Api-Key: ••••""#,
            1,
        ),
        // Single-dash flags.
        (
            "server -token abc -api-key def -v",
            "server -token •••• -api-key •••• -v",
            2,
        ),
        // Quoted multi-word values, after a flag and in a pair.
        (
            r#"run --secret "two words" API_KEY="a b c" LOG="x y""#,
            r#"run --secret •••• API_KEY=•••• LOG="x y""#,
            2,
        ),
        // A dash-led secret value.
        (
            "server --token -abc123 --headless",
            "server --token •••• --headless",
            1,
        ),
        // `pass` and `pwd` keys.
        (
            "db --pass hunter2 PWD=x DB_PASSWORD=y",
            "db --pass •••• PWD=•••• DB_PASSWORD=••••",
            3,
        ),
        // Non-ASCII never splits a character.
        (
            "ñandú --tökén-secret=ü€ https://ü:é@hôst.dev/π?clé=✓&token=日本",
            "ñandú --tökén-secret=•••• https://••••@hôst.dev/π?clé=✓&token=••••",
            3,
        ),
        // Nothing secret stays as it was.
        (
            "uvx mcp-server-time --port 3000",
            "uvx mcp-server-time --port 3000",
            0,
        ),
    ];
    for (endpoint, shown, count) in cases {
        assert_eq!(
            mcp::redact(endpoint),
            (shown.to_owned(), count),
            "{endpoint}"
        );
    }
}

#[test]
fn mcp_search_shows_tool_less_servers_by_name_and_respects_a_collapse() {
    let mut model = mcp_fixture();
    model.servers.push(McpServer {
        id: "empty".to_owned(),
        name: "Sentry".to_owned(),
        transport: Transport::Http,
        endpoint: "https://mcp.sentry.dev".to_owned(),
        project_override: false,
        health: Health::Connected,
        tools: Vec::new(),
    });
    model.filter = TextEdit::new("sentry");
    let shown: Vec<&str> = model
        .visible_servers()
        .iter()
        .map(|server| server.id.as_str())
        .collect();
    assert_eq!(shown, ["empty"], "a name match with no tools still shows");

    model.filter = TextEdit::new("issue");
    let linear = model.servers[2].clone();
    assert!(model.is_expanded(&linear));
    assert!(!model.reduce(&McpAction::Toggle("linear".to_owned())));
    assert!(
        !model.is_expanded(&linear),
        "a search does not reopen a closed card"
    );
    model.reduce(&McpAction::Toggle("linear".to_owned()));
    assert!(model.is_expanded(&linear));

    let mut runtime = runtime(Scene::Mcp, true);
    runtime.update(|host, _| {
        host.mcp.servers[3].tools.truncate(1);
        host.mcp.filter = TextEdit::new("issue");
    });
    settle(&mut runtime);
    assert!(runtime.presented("mcp/server/linear/tools").is_some());
    click(&mut runtime, "mcp/server/linear/toggle");
    assert!(runtime.presented("mcp/server/linear/tools").is_none());
    runtime.update(|host, _| host.mcp.filter = TextEdit::default());
    settle(&mut runtime);
    assert!(presented_text(&runtime, "1 tool"), "one tool is singular");
    assert!(presented_text(&runtime, "4 tools"));
}

#[test]
fn keybinding_contexts_check_compound_clauses_exactly() {
    let overlap = |left: &str, right: &str| keys::contexts_overlap(Some(left), Some(right));
    assert!(overlap("!a || b", "a || b"), "b holds both");
    assert!(!overlap("a", "b && !a"));
    assert!(!overlap("a && b", "!a || !b"));
    assert!(overlap("a && (b || c)", "!b && c"));
    assert!(!overlap("(a || b) && !c", "c"));
    assert!(overlap("a", "b"), "unrelated keys can both hold");
    assert!(!overlap("!!a", "!a"));
    assert!(
        overlap("a &&", "!a"),
        "an unreadable clause is taken to overlap"
    );
    assert!(
        overlap("a == b", "!a"),
        "comparisons are not parsed, so they overlap"
    );
}

#[test]
fn keybinding_conflicts_normalize_chords_and_tell_duplicate_commands_apart() {
    let chord = |keys: &[&str]| {
        keys::normalize_chord(&keys.iter().map(|key| (*key).to_owned()).collect::<Vec<_>>())
    };
    assert_eq!(
        chord(&["⌘", "K"]),
        chord(&["cmd", "k"]),
        "case and spelling"
    );
    assert_eq!(
        chord(&["⇧", "⌘", "M"]),
        chord(&["⌘", "⇧", "m"]),
        "modifier order"
    );
    assert_eq!(
        chord(&["⌘", " ", "", "K"]),
        chord(&["⌘", "K"]),
        "blank keys"
    );
    assert!(chord(&["", "  "]).is_empty());

    let model = KeybindingsPanel {
        bindings: vec![
            binding(
                "palette.toggle",
                "Palette",
                Category::Navigation,
                &["⌘", "K"],
                &[],
                None,
            ),
            binding(
                "palette.toggle",
                "Palette",
                Category::Navigation,
                &["cmd", "k"],
                &[],
                None,
            ),
            binding(
                "thread.new",
                "New",
                Category::Threads,
                &["⇧", "⌘", "N"],
                &[],
                Some("a"),
            ),
            binding(
                "thread.fork",
                "Fork",
                Category::Threads,
                &["⌘", "⇧", "n"],
                &[],
                Some("b && !a"),
            ),
            binding("blank", "Blank", Category::Custom, &[" ", ""], &[], None),
            binding("blank.too", "Blank", Category::Custom, &[""], &[], None),
            binding("other", "Other", Category::Custom, &["⌘", "J"], &[], None),
        ],
        ..KeybindingsPanel::default()
    };
    assert_eq!(
        model.conflicts(),
        [keys::Conflict {
            chord: "⌘ K".to_owned(),
            commands: vec!["palette.toggle".to_owned()],
            bindings: vec![0, 1],
        }],
        "a duplicate command conflicts with itself; exclusive contexts and blank keys don't"
    );

    let mut runtime = runtime(Scene::Keys, true);
    runtime.update(move |host, _| {
        host.keys.recording = None;
        host.keys.bindings = model.bindings.clone();
    });
    settle(&mut runtime);
    let (_, problems) = audit(&runtime, SIZE);
    assert!(problems.is_empty(), "{problems:?}");
    assert!(
        runtime
            .presented("keys/row/0/palette.toggle/conflict")
            .is_some()
    );
    assert!(
        runtime
            .presented("keys/row/1/palette.toggle/conflict")
            .is_some()
    );
    assert!(
        runtime
            .presented("keys/row/2/thread.new/conflict")
            .is_none()
    );
    assert!(runtime.presented("keys/row/6/other/conflict").is_none());
}

#[test]
fn pairing_reads_every_t3_link_shape() {
    let target = |url: &str, token: &str| {
        Ok(PairingTarget {
            url: url.to_owned(),
            token: token.to_owned(),
        })
    };
    let cases = [
        (
            "",
            "http://boat.ts.net/pair#token=abc",
            target("http://boat.ts.net", "abc"),
        ),
        (
            "",
            "http://boat.ts.net/pair/#token=abc",
            target("http://boat.ts.net", "abc"),
        ),
        (
            "",
            "HTTP://Boat.TS.net:8443/pair#token=abc",
            target("http://boat.ts.net:8443", "abc"),
        ),
        (
            "",
            "http://boat.ts.net/pair#a=1&token=abc&b=2",
            target("http://boat.ts.net", "abc"),
        ),
        (
            "",
            "http://boat.ts.net/pair?token=abc",
            target("http://boat.ts.net", "abc"),
        ),
        (
            "",
            "http://app.t3.codes/pair?host=boat.ts.net%3A3773#token=abc",
            Err(PairingError::TlsUnsupported),
        ),
        (
            "http://lan.example/pair?host=http%3A%2F%2F10.0.0.2%3A3773#token=abc",
            "",
            target("http://10.0.0.2:3773", "abc"),
        ),
        (
            "ws://boat.ts.net/ws?x=1#y",
            "t3p_1",
            target("http://boat.ts.net", "t3p_1"),
        ),
        (
            "http://boat.ts.net/pair",
            "t3p_1",
            target("http://boat.ts.net", "t3p_1"),
        ),
        (
            "http://[::1]:3773",
            "t3p_1",
            target("http://[::1]:3773", "t3p_1"),
        ),
    ];
    for (url, token, expected) in cases {
        assert_eq!(
            env::parse_pairing(url, token),
            expected,
            "{url:?} {token:?}"
        );
    }
}

#[test]
fn pairing_rejects_malformed_and_injectable_input() {
    let cases = [
        (
            "https://boat.ts.net\r\nX-Evil: 1",
            "t3p_1",
            PairingError::InvalidUrl,
        ),
        (
            "https://boat.ts.net/\tpair",
            "t3p_1",
            PairingError::InvalidUrl,
        ),
        (
            "https://user:pass@boat.ts.net",
            "t3p_1",
            PairingError::InvalidUrl,
        ),
        (
            "https://user@boat.ts.net",
            "t3p_1",
            PairingError::InvalidUrl,
        ),
        (
            "https://boat.ts.net:99999",
            "t3p_1",
            PairingError::InvalidUrl,
        ),
        (
            "https://boat.ts.net:port",
            "t3p_1",
            PairingError::InvalidUrl,
        ),
        ("file:///etc/passwd", "t3p_1", PairingError::InvalidUrl),
        ("javascript:alert(1)", "t3p_1", PairingError::InvalidUrl),
        ("https://", "t3p_1", PairingError::InvalidUrl),
        ("https://boat.ts.net", "t3p 1", PairingError::InvalidToken),
        (
            "https://boat.ts.net",
            "t3p_1\r\nX: y",
            PairingError::InvalidToken,
        ),
        (
            "",
            "https://boat.ts.net/pair#token=a%0D%0Ab",
            PairingError::InvalidToken,
        ),
        (
            "",
            "https://boat.ts.net/pair#token=",
            PairingError::MissingToken,
        ),
        ("", "https://boat.ts.net/pair", PairingError::MissingToken),
        (
            "",
            "https://u:p@boat.ts.net/pair#token=abc",
            PairingError::InvalidUrl,
        ),
        (
            "",
            "https://app.t3.codes/pair?host=ftp%3A%2F%2Fx#token=abc",
            PairingError::InvalidUrl,
        ),
        (
            "",
            "https://boat.ts.net/pair\n#token=abc",
            PairingError::InvalidUrl,
        ),
    ];
    for (url, token, error) in cases {
        assert_eq!(
            env::parse_pairing(url, token),
            Err(error),
            "{url:?} {token:?}"
        );
    }
}

#[test]
fn the_pairing_token_is_masked() {
    let runtime = runtime(Scene::Environments, true);
    let shown = runtime
        .elements()
        .iter()
        .filter_map(|element| element.text.as_deref())
        .any(|text| text.contains("t3p_9f2c41d7e0"));
    assert!(
        !shown,
        "the token's characters are never laid out or exposed"
    );
}

// ---------------------------------------------------------------------------------------------
// Motion and polish: folds, pull request states, hover reveals, the sliding pill, captured keys

/// Whether another frame would still move something: every transition here ends on its own.
fn at_rest(runtime: &mut Runtime<Host>) -> bool {
    !runtime.frame(1.0 / 60.0)
}

fn centre(runtime: &Runtime<Host>, key: &str) -> (f32, f32) {
    let ([x, y, w, h], _) = runtime
        .presented(key)
        .unwrap_or_else(|| panic!("{key} is on screen"));
    (x + w / 2.0, y + h / 2.0)
}

#[test]
fn git_sections_fold_smoothly_and_their_rows_reveal_quick_actions_on_hover() {
    let mut runtime = runtime(Scene::Git, true);
    assert!(at_rest(&mut runtime), "nothing moves at rest");
    runtime.click("git/staged/toggle");
    for _ in 0..4 {
        runtime.frame(1.0 / 60.0);
    }
    let (_, fading) = runtime
        .presented("git/staged/files")
        .expect("the rows fold out, not vanish");
    assert!(fading > 0.0 && fading < 1.0, "mid-fold opacity {fading}");
    settle(&mut runtime);
    assert!(at_rest(&mut runtime), "the fold ends on its own");
    assert!(runtime.presented("git/staged/files").is_none());
    assert!(runtime.presented("git/staged/src/links.ts").is_none());
    assert!(!runtime.state.git.is_open(git::STAGED));
    click(&mut runtime, "git/staged/toggle");
    assert!(runtime.presented("git/staged/src/links.ts").is_some());

    click(&mut runtime, "git/pr-section/toggle");
    assert!(runtime.presented("git/pr").is_none());
    click(&mut runtime, "git/pr-section/toggle");
    assert!(runtime.presented("git/pr").is_some());
    assert!(sent(&mut runtime).is_empty(), "folding is the panel's own");

    let quick = "git/unstaged/README.md/toggle";
    assert_eq!(
        runtime.presented(quick).map(|(_, opacity)| opacity),
        Some(0.0),
        "hidden until the row is hovered"
    );
    let (x, y) = centre(&runtime, "git/unstaged/README.md");
    runtime.pointer_move(x, y);
    settle(&mut runtime);
    assert_eq!(
        runtime.presented(quick).map(|(_, opacity)| opacity),
        Some(1.0),
        "shown while the row is hovered"
    );
    click(&mut runtime, quick);
    assert_eq!(
        sent(&mut runtime),
        [Sent::Git(GitAction::Stage("README.md".to_owned()))]
    );
}

#[test]
fn pull_request_states_badge_and_tint_as_the_web_does() {
    let mut runtime = runtime(Scene::Git, false);
    for state in [
        PullRequestState::Draft,
        PullRequestState::Merged,
        PullRequestState::Closed,
        PullRequestState::Open,
    ] {
        runtime.update(move |host, _| {
            host.git
                .repo
                .as_mut()
                .and_then(|repo| repo.pull_request.as_mut())
                .expect("a pull request")
                .state = state;
        });
        settle(&mut runtime);
        assert!(presented_text(&runtime, state.label()), "{state:?} badge");
        let live = matches!(state, PullRequestState::Open | PullRequestState::Draft);
        assert_eq!(
            runtime.presented("git/pr/checks").is_some(),
            live,
            "{state:?}: checks only while it can still merge"
        );
        assert_eq!(runtime.presented("git/pr/mergeable").is_some(), live);
    }
    let (light, dark) = (Palette::new(false), Palette::new(true));
    let inks: HashSet<String> = [
        PullRequestState::Open,
        PullRequestState::Draft,
        PullRequestState::Merged,
        PullRequestState::Closed,
    ]
    .iter()
    .flat_map(|state| [state.ink(&light).hex(), state.ink(&dark).hex()])
    .collect();
    assert_eq!(
        inks.len(),
        8,
        "each state has its own tone in each appearance"
    );
}

#[test]
fn the_category_pill_slides_to_the_segment_picked() {
    let mut runtime = runtime(Scene::Keys, true);
    let start = runtime.presented("keys/category/pill").expect("the pill").0;
    let all = runtime.presented("keys/category/All").expect("All").0;
    assert!((start[0] - all[0]).abs() < 0.5, "the pill starts on All");
    runtime.click("keys/category/Terminal");
    for _ in 0..3 {
        runtime.frame(1.0 / 60.0);
    }
    let target = runtime
        .presented("keys/category/Terminal")
        .expect("Terminal")
        .0;
    let flying = runtime.presented("keys/category/pill").expect("the pill").0;
    assert!(
        flying[0] > start[0] + 0.5 && flying[0] < target[0] - 0.5,
        "mid-flight: {start:?} → {flying:?} → {target:?}"
    );
    settle(&mut runtime);
    assert!(at_rest(&mut runtime));
    let landed = runtime.presented("keys/category/pill").expect("the pill").0;
    assert!((landed[0] - target[0]).abs() < 0.5, "it lands on Terminal");
    assert_eq!(runtime.state.keys.category, Category::Terminal);
}

#[test]
fn captured_keys_pop_into_the_capture_banner_as_physical_keys() {
    let mut runtime = runtime(Scene::Keys, false);
    assert!(presented_text(&runtime, "⌥") && presented_text(&runtime, "⌘"));
    // The app captures from a key press; `animated` gives this update the motion such an input
    // commit has (an unprompted commit mounts at once).
    runtime.update(|host, tx| {
        host.keys
            .recording
            .as_mut()
            .expect("recording")
            .captured
            .push("K".to_owned());
        tx.animated();
    });
    runtime.frame(1.0 / 60.0);
    let size = runtime.presented("keys/recording/key/1").expect("⌘").0;
    let (popping, opacity) = runtime
        .presented("keys/recording/key/2")
        .expect("the new key");
    assert!(
        opacity < 1.0 && popping[3] < size[3] - 0.5,
        "it pops in: opacity {opacity}, {popping:?} beside {size:?}"
    );
    settle(&mut runtime);
    let (landed, opacity) = runtime
        .presented("keys/recording/key/2")
        .expect("the new key");
    assert!((opacity - 1.0).abs() < f32::EPSILON && (landed[3] - size[3]).abs() < 0.5);
    assert!(at_rest(&mut runtime));
}

#[test]
fn reloads_turn_once_and_settle_and_the_add_card_folds_away() {
    let mut runtime = runtime(Scene::Mcp, false);
    click(&mut runtime, "mcp/server/github/reload");
    assert!(at_rest(&mut runtime), "a reload's turn ends on its own");
    click(&mut runtime, "mcp/add");
    let card = runtime.presented("mcp/add-form").expect("the card").0;
    let summary = runtime.presented("mcp/summary").expect("the summary").0;
    assert!(
        summary[1] >= card[1] + card[3],
        "the card opens above the summary"
    );
    let (_, rest) = audit(&runtime, SIZE);
    assert!(rest.is_empty(), "{rest:?}");
    click(&mut runtime, "mcp/add");
    assert!(runtime.presented("mcp/add-form").is_none());
    assert!(at_rest(&mut runtime));
}
