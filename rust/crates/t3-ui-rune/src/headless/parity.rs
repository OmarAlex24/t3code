//! `--ui-parity-export <out-dir>`: the UI parity scenarios rendered offline from fixed fixtures in
//! both appearances, each as `<scenario>.<appearance>.png` and a [`UiParitySnapshot`] beside it
//! that `rust/scripts/ui-parity/compare_parity.py` checks against the Nightly baselines.
//!
//! No server runs: the store is filled from the contract's golden samples, every utility read
//! a view asks for is answered in-process, the project icon and message images are painted here
//! and decode before the first frame, and the clock is pinned to [`NOW`]. Two runs lay out the
//! same scene down to its relative labels, which read the same instant every time.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rune::{
    ClipboardContent, ClipboardImage, ElementInfo, Env, Key, KeyEvent, Mods, Runtime, TextEdit,
};
use serde_json::{Value, json};
use t3_client_runtime::StoreHandle;
use t3_client_runtime::paired_session::SavedPairing;
use t3_client_runtime::peer_links::{PeerLinkList, decode_peer_links};
use t3_client_runtime::store::{ConnectionStatus, ServerLink, ServerLinkKind};
use t3_client_runtime::utility_rpc::{
    Fetched, IssueDetail, IssueEntry, IssueList, PullRequestDetail, PullRequestEntry,
    PullRequestList, UsageReport, UsageWindow, UtilityRequest, decode_issue_detail, decode_issues,
    decode_pull_request_detail, decode_pull_requests, decode_usage_summary, provider_limits,
};
use t3_client_runtime::wire::ShellStreamItem;
use t3_parity_harness::{
    TextRun, UiParityAppearance, UiParityMetrics, UiParityScenarioId, UiParitySnapshot,
    forbidden_leaks, right_overflow,
};
use tokio::sync::mpsc;

use super::ITEM_BASE_FIELDS;
use crate::app::{App, Link, Overlay, Panel, Surface, UiCommand};
use crate::error::UiError;
use crate::favicons::{FaviconCache, Source};
use crate::view::issues_panel::{self, IssueAction};
use crate::view::pull_requests_panel::{self, PullRequestAction};
use crate::view::settings::SettingsSection;
use crate::view::side_chat::SideChat;
use crate::view::usage_modal::{self, UsageAction, UsageMetric};

/// The clock every scenario reads: 2026-12-08T10:00:00Z.
pub const NOW: i64 = 1_796_724_000_000;
/// The Horizon thread every dogfooding scenario opens.
pub const HORIZON: &str = THREAD;
/// The window every scenario renders in, in points.
const SIZE: (u32, u32) = (1440, 900);
/// The chat scenarios' thread.
const THREAD: &str = "t1";
/// The project every scenario's threads belong to.
const WORKSPACE_ROOT: &str = "/w/t3code";
/// The screens the collage prompt carries, in the order the collage tiles them.
const SCREENS: [Screen; 4] = [
    Screen {
        id: "att_1",
        background: (244, 242, 255),
        sidebar: (232, 227, 252),
        chrome: (124, 58, 237),
        ink: (167, 139, 250),
        accent: (109, 40, 217),
    },
    Screen {
        id: "att_2",
        background: (13, 32, 34),
        sidebar: (8, 23, 25),
        chrome: (20, 184, 166),
        ink: (45, 212, 191),
        accent: (13, 148, 136),
    },
    Screen {
        id: "att_3",
        background: (255, 250, 235),
        sidebar: (252, 239, 203),
        chrome: (245, 158, 11),
        ink: (251, 191, 36),
        accent: (217, 119, 6),
    },
    Screen {
        id: "att_4",
        background: (40, 12, 22),
        sidebar: (30, 8, 16),
        chrome: (244, 63, 94),
        ink: (251, 113, 133),
        accent: (190, 18, 60),
    },
];
/// The scene that hovers the rich reply, which reveals its Copy, Fork and Reply footer
/// (`group-hover:opacity-100` on the web).
const HOVER_REPLY: &str = "parity-hover-reply";
/// The reply [`HOVER_REPLY`] hovers.
const REPLY: &str = "turn/a1";
/// The scene that hovers the collage prompt, which reveals its Copy and Copy prompt link footer.
const HOVER_PROMPT: &str = "parity-hover-prompt";
/// The prompt [`HOVER_PROMPT`] hovers.
const PROMPT: &str = "turn/u1";
/// The palette scenario's ↑ after ⌘K: the highlight wraps to the last row and scrolls the recent
/// threads into view, which sit under the actions as on the web.
const PALETTE_UP: &str = r#"[{"t": 0.1, "type": "key", "name": "ArrowUp"}]"#;
/// A named scene: what it sets up before the first frame.
type Scene = (&'static str, fn(&mut App));
const SCENES: &[Scene] = &[
    (HOVER_REPLY, |_: &mut App| rune::scene_hover(REPLY)),
    (HOVER_PROMPT, |_: &mut App| rune::scene_hover(PROMPT)),
];
/// The failed task's notice in the collage scenario, and the `Worked for` row of the run it woke.
const NOTICE: &str = "tool/n8a";
const WOKEN_RUN: &str = "worked/run-t1b/toggle";
/// How long the collage scenario's Wave 8B has run on Boat when it opens: `on Boat · 2m`.
const RUNNING_FOR_MS: i64 = 2 * 60_000 + 5_000;
/// The keys a duplicate counts for in the workspace's audit.
const WORKSPACE_KEYS: [&str; 8] = [
    "root",
    "shell",
    "sidebar",
    "workspace",
    "header",
    "panel",
    "prs",
    "issues",
];

const RICH_MARKDOWN: &str = "Here is where the native shell stands against Nightly.\n\n\
| Surface | Nightly reference | Rust shell today |\n\
| --- | --- | --- |\n\
| Settings navigation | A `w-60` rail of `h-8` rows in `gap-4` groups, Tools hidden until the MCP gateway is on | Same rail and rows; the footer avatar stays pinned under the scrolling rows |\n\
| Thread details card | A 280pt card inline beside the chat lane with Previous agents folded under the lineage | Same card; the lane narrows so nothing slides under it |\n\
| Markdown tables | Columns wrap inside the chat lane and never run under the details card | Wrapped to the lane's width at every window size |\n\n\
The rail lives in [mod.rs](/w/t3code/rust/crates/t3-ui-rune/src/view/settings/mod.rs) and \
the card in [inspector.rs](/w/t3code/rust/crates/t3-ui-rune/src/view/inspector.rs); every \
view sits under [view/](/w/t3code/rust/crates/t3-ui-rune/src/view/).";

/// The golden samples the fixtures start from, so every record decodes through the contract,
/// the utility reads' answers, and the project icon and message images, already decoded.
struct Fixtures {
    thread: Value,
    project: Value,
    projection: Value,
    config: Value,
    answers: Arc<Answers>,
    /// The project badge's PNG, which the composer's draft also pastes.
    badge: Arc<[u8]>,
    favicons: Arc<FaviconCache>,
    attachment_images: Arc<FaviconCache>,
}

/// What the views' utility reads are answered with.
struct Answers {
    issues: IssueList,
    issue_detail: IssueDetail,
    pull_requests: PullRequestList,
    pull_request_detail: PullRequestDetail,
    peer_links: PeerLinkList,
}

/// One collage screen's paint: the four hues, alternating light and dark backgrounds, so the 2x2
/// collage reads as four different apps.
struct Screen {
    /// Its attachment id.
    id: &'static str,
    /// The window body behind the chrome and the sidebar.
    background: (u8, u8, u8),
    /// The sidebar column.
    sidebar: (u8, u8, u8),
    /// The 14pt title bar.
    chrome: (u8, u8, u8),
    /// The content bars and the traffic lights.
    ink: (u8, u8, u8),
    /// The one accent block.
    accent: (u8, u8, u8),
}

fn seed_error(what: &str) -> impl Fn(serde_json::Error) -> UiError + '_ {
    move |error| UiError::Seed(format!("{what}: {error}"))
}

/// The sample `name` of `schema` in the golden fixture `file` (under `rust/golden/`).
fn sample(golden: &Value, file: &str, schema: &str, name: &str) -> Result<Value, UiError> {
    golden["schemas"][schema]["samples"]
        .as_array()
        .and_then(|samples| samples.iter().find(|sample| sample["name"] == name))
        .map(|sample| sample["output"].clone())
        .ok_or_else(|| UiError::Seed(format!("no {schema} sample {name:?} in {file}")))
}

fn golden(file: &str) -> Result<Value, UiError> {
    let path = t3_parity_harness::golden_path(file);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| UiError::Seed(format!("read {}: {error}", path.display())))?;
    serde_json::from_str(&text).map_err(|error| UiError::Seed(format!("{file}: {error}")))
}

/// A cache over `source` once each of `keys` has decoded, woken by the cache itself.
fn warmed(
    source: Arc<Source>,
    (side, max_bytes): (f32, usize),
    keys: &[&str],
) -> Result<Arc<FaviconCache>, UiError> {
    let (landed, arrivals) = std::sync::mpsc::channel();
    let waker: rune::Waker = Arc::new(move || {
        let _ = landed.send(());
    });
    let cache = FaviconCache::sized(source, waker, side, max_bytes);
    let deadline = Instant::now() + Duration::from_secs(20);
    while let Some(key) = keys.iter().find(|key| cache.image(key).is_none()) {
        if arrivals
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .is_err()
        {
            return Err(UiError::Seed(format!("the image {key} did not decode")));
        }
    }
    Ok(Arc::new(cache))
}

/// `width`x`height` straight-alpha RGBA8 pixels, rows top first, encoded as a PNG. Every fixture
/// image is painted here rather than read from the repository, so nothing outside this crate feeds
/// the export.
fn fixture_png(
    width: u32,
    height: u32,
    paint: impl Fn(u32, u32) -> [u8; 4],
) -> Result<Vec<u8>, UiError> {
    let side = usize::try_from(width).unwrap_or_default();
    let rows = usize::try_from(height).unwrap_or_default();
    let mut rgba = Vec::with_capacity(side * rows * 4);
    for y in 0..height {
        for x in 0..width {
            rgba.extend(paint(x, y));
        }
    }
    rune::FramePixels {
        width,
        height,
        scale: 1.0,
        rgba: Arc::from(rgba.as_slice()),
    }
    .to_png()
    .ok_or_else(|| UiError::Seed(format!("the {width}x{height} fixture did not encode")))
}

/// The project's icon: a rounded square in a T3 blue with a lighter "T" in it, the favicon and
/// the composer's pasted image alike.
fn badge_png() -> Result<Vec<u8>, UiError> {
    const BLUE: [u8; 4] = [43, 108, 246, 255];
    const MARK: [u8; 4] = [255, 255, 255, 255];
    fixture_png(32, 32, |x, y| {
        // A corner is transparent outside its 7px quarter's circle, which is the rounded radius.
        let outside = |cx: u32, cy: u32| {
            let dx = i64::from(x).abs_diff(i64::from(cx));
            let dy = i64::from(y).abs_diff(i64::from(cy));
            dx * dx + dy * dy > 49
        };
        let corner = !(7..=24).contains(&x) && !(7..=24).contains(&y);
        if corner && outside(if x < 7 { 7 } else { 24 }, if y < 7 { 7 } else { 24 }) {
            return [0, 0, 0, 0];
        }
        let stem = (14..18).contains(&x) && (12..24).contains(&y);
        let arm = (9..12).contains(&y) && (8..24).contains(&x);
        if stem || arm { MARK } else { BLUE }
    })
}

/// One collage screen: a mock window with a title bar, a sidebar column, content bars and one
/// accent block, in the screen's own hue.
fn screen_png(screen: &Screen) -> Result<Vec<u8>, UiError> {
    let Screen {
        background,
        sidebar,
        chrome,
        ink,
        accent,
        ..
    } = *screen;
    // 16:10, close to the collage's 159.5x96 tiles, so their cover crop keeps the title bar.
    fixture_png(192, 120, move |x, y| {
        let light = if y < 14 {
            // Three traffic lights in the title bar.
            if (5..9).contains(&y)
                && ((6..10).contains(&x) || (12..16).contains(&x) || (18..22).contains(&x))
            {
                ink
            } else {
                chrome
            }
        } else if x < 44 {
            sidebar
        } else if (56..176).contains(&x) && (24..82).contains(&y) && (y - 24) % 16 < 6 {
            ink
        } else if (56..112).contains(&x) && (90..108).contains(&y) {
            accent
        } else {
            background
        };
        [light.0, light.1, light.2, 255]
    })
}

/// The images a fixture decodes, by the key a view asks its source for: the project badge under the
/// workspace root, the collage screens under their attachment ids.
type Screens = HashMap<&'static str, Vec<u8>>;

fn fixture_images() -> Result<(Arc<[u8]>, Screens), UiError> {
    let badge = badge_png()?;
    let mut screens = HashMap::new();
    for screen in &SCREENS {
        screens.insert(screen.id, screen_png(screen)?);
    }
    Ok((Arc::from(badge), screens))
}

/// The project icon and the images messages carry (the collage's screens).
fn image_caches(
    badge: Arc<[u8]>,
    screens: HashMap<&'static str, Vec<u8>>,
) -> Result<(Arc<FaviconCache>, Arc<FaviconCache>), UiError> {
    let icon: Arc<Source> =
        Arc::new(move |root: &str| (root == WORKSPACE_ROOT).then(|| Arc::clone(&badge).to_vec()));
    let images: Arc<Source> = Arc::new(move |id: &str| screens.get(id).cloned());
    let ids: Vec<&'static str> = SCREENS.iter().map(|screen| screen.id).collect();
    let favicons = warmed(
        icon,
        (crate::favicons::TILE, crate::favicons::MAX_FAVICON_BYTES),
        &[WORKSPACE_ROOT],
    )?;
    let attachment_images = warmed(
        images,
        (
            crate::favicons::ATTACHMENT_SIDE,
            t3_client_runtime::commands::MAX_IMAGE_BYTES,
        ),
        &ids,
    )?;
    Ok((favicons, attachment_images))
}

/// The instant `ago_ms` before [`NOW`] (after it when negative), as the wire writes it.
fn iso_before(ago_ms: i64) -> Value {
    t3_contracts::DateTimeUtc::from_epoch_millis(NOW - ago_ms)
        .map_or(Value::Null, |at| json!(at.to_iso_string()))
}

/// `value` with each key of `fields` set.
fn with(mut value: Value, fields: &Value) -> Value {
    if let (Value::Object(target), Value::Object(fields)) = (&mut value, fields) {
        for (key, field) in fields {
            target.insert(key.clone(), field.clone());
        }
    }
    value
}

/// The scenarios Omar's dogfooding on Nightly caught: his Horizon thread, its 28 linked pull
/// requests (one native stack of three), three previous agents and a worktree.
fn is_dogfood(scenario: UiParityScenarioId) -> bool {
    matches!(
        scenario,
        UiParityScenarioId::SidebarHoverPreview
            | UiParityScenarioId::SurfacePickerSplit
            | UiParityScenarioId::ChatDetailsLinkedPrs
            | UiParityScenarioId::ComposerMultiAttachments
            | UiParityScenarioId::SurfaceFiles
            | UiParityScenarioId::SurfaceSideChat
            | UiParityScenarioId::ProjectScriptModal
    )
}

/// The side chat the Horizon thread asks beside in the side chat scenario.
pub const SIDE_CHAT: &str = "sc1";

/// The Horizon worktree's tree the Files surface walks, by folder.
const HORIZON_FILES: [(&str, &[(&str, bool)]); 4] = [
    (
        "",
        &[
            (".github", true),
            ("crates", true),
            ("docs", true),
            ("Cargo.lock", false),
            ("Cargo.toml", false),
            ("README.md", false),
            ("rust-toolchain.toml", false),
        ],
    ),
    (
        "crates",
        &[("crates/horizon-cli", true), ("crates/horizon-core", true)],
    ),
    (
        "crates/horizon-core",
        &[
            ("crates/horizon-core/src", true),
            ("crates/horizon-core/Cargo.toml", false),
        ],
    ),
    (
        "crates/horizon-core/src",
        &[
            ("crates/horizon-core/src/lib.rs", false),
            ("crates/horizon-core/src/meeting.rs", false),
            ("crates/horizon-core/src/pending.rs", false),
        ],
    ),
];

/// The file the Files scenario shows.
pub const HORIZON_FILE: &str = "crates/horizon-core/src/pending.rs";

/// Its text.
pub const HORIZON_FILE_TEXT: &str = "//! Pending items from the Horizon meeting, grouped by team.

use std::collections::BTreeMap;

/// One pending item and who owns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub title: String,
    pub owner: String,
    pub blocked: bool,
}

/// The items still open, by team, blocked ones first.
pub fn by_team(items: &[Pending]) -> BTreeMap<&str, Vec<&Pending>> {
    let mut teams: BTreeMap<&str, Vec<&Pending>> = BTreeMap::new();
    for item in items {
        teams.entry(item.owner.as_str()).or_default().push(item);
    }
    for list in teams.values_mut() {
        list.sort_by_key(|item| !item.blocked);
    }
    teams
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_items_come_first() {
        let items = vec![
            Pending { title: \"Grafana\".into(), owner: \"infra\".into(), blocked: false },
            Pending { title: \"Linear\".into(), owner: \"infra\".into(), blocked: true },
        ];
        let teams = by_team(&items);
        assert_eq!(teams[\"infra\"][0].title, \"Linear\");
    }
}
";

/// The listing `projects.listEntries` answers for `folder` of the Horizon worktree.
#[must_use]
pub fn horizon_listing(folder: &str) -> t3_client_runtime::client::ProjectEntries {
    let entries = HORIZON_FILES
        .iter()
        .find(|(listed, _)| *listed == folder)
        .map(|(_, entries)| {
            entries
                .iter()
                .map(|(path, directory)| {
                    json!({ "path": path, "kind": if *directory { "directory" } else { "file" } })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    t3_client_runtime::project_files::decode_project_entries(
        &json!({ "entries": entries, "truncated": false }),
    )
    .unwrap_or_default()
}

/// What `projects.readFile` answers for `path` of the Horizon worktree.
#[must_use]
pub fn horizon_file(path: &str) -> t3_client_runtime::project_files::FilePreview {
    use t3_client_runtime::project_files::{FilePreview, ProjectFile};
    let contents = if path == HORIZON_FILE {
        HORIZON_FILE_TEXT
    } else {
        "// Horizon\n"
    };
    FilePreview::Text(ProjectFile {
        relative_path: path.to_owned(),
        contents: contents.to_owned(),
        byte_length: u64::try_from(contents.len()).unwrap_or_default(),
        truncated: false,
        exists: None,
        read_only: None,
    })
}

/// The Horizon thread's title.
pub const HORIZON_TITLE: &str =
    "Estación pendientes reunión Horizon: acuerdos, PRs abiertos y bloqueos del equipo";
/// The Horizon thread's branch.
pub const HORIZON_BRANCH: &str = "t3/estacion-pendientes-reunion-horizon";
/// The Horizon thread's worktree.
pub const HORIZON_WORKTREE: &str =
    "/Users/omar/.t3/worktrees/horizon-stack/t3-fb741968-estacion-pendientes";
/// The pull request the Horizon thread's details card leads with: its native stack's top.
pub const HORIZON_CURRENT_PR: u64 = 3658;
/// How many pull requests the Horizon thread links.
pub const HORIZON_PR_COUNT: u64 = 28;

/// The Horizon thread's linked pull requests: a native stack (#3656 ← #3657 ← #3658, linked
/// last) and 25 single ones, older the further down.
fn horizon_pull_requests() -> Value {
    let link = |number: u64, title: &str, state: &str, head: &str, base: &str, at: &str| {
        json!({
            "host": "github.com", "repository": "OmarAlex24/horizon-stack", "number": number,
            "url": format!("https://github.com/OmarAlex24/horizon-stack/pull/{number}"),
            "source": "created", "linkedAt": at, "stack": null,
            "snapshot": { "state": state, "title": title, "isDraft": false,
                          "headBranch": head, "baseBranch": base, "updatedAt": at,
                          "syncedAt": at, "checksState": "passing" },
        })
    };
    let layers = json!({ "id": "horizon-stack", "layers": [
        { "number": 3656, "headBranch": "t3/horizon-pendientes-1", "state": "open" },
        { "number": 3657, "headBranch": "t3/horizon-pendientes-2", "state": "open" },
        { "number": 3658, "headBranch": "t3/horizon-pendientes-3", "state": "open" },
    ] });
    let mut links = Vec::new();
    for (number, title, head, base) in [
        (
            3656,
            "feat(horizon): modelo de pendientes por reunión",
            "t3/horizon-pendientes-1",
            "main",
        ),
        (
            3657,
            "feat(horizon): sincronizar acuerdos con Linear",
            "t3/horizon-pendientes-2",
            "t3/horizon-pendientes-1",
        ),
        (
            3658,
            "feat(horizon): tablero de bloqueos del equipo",
            "t3/horizon-pendientes-3",
            "t3/horizon-pendientes-2",
        ),
    ] {
        let mut stacked = link(
            number,
            title,
            "open",
            head,
            base,
            "2026-12-08T09:40:00.000Z",
        );
        stacked["stack"] = layers.clone();
        links.push(stacked);
    }
    for ((index, number), area) in (0_u64..25)
        .zip((3606_u64..=3630).rev())
        .zip(["api", "web", "infra", "datos", "docs"].into_iter().cycle())
    {
        let state = match index % 5 {
            0 | 3 => "merged",
            4 => "closed",
            _ => "open",
        };
        let at = format!(
            "2026-12-0{}T{:02}:00:00.000Z",
            7 - index / 24,
            23 - index % 24
        );
        links.push(link(
            number,
            &format!("fix({area}): pendiente {} de la reunión Horizon", index + 1),
            state,
            &format!("t3/horizon-fix-{number}"),
            "main",
            &at,
        ));
    }
    Value::Array(links)
}

/// Three finished subagents of the Horizon thread: `Previous agents  3`, nothing running.
fn horizon_agents() -> Value {
    Value::Array(
        [
            "Revisar PRs abiertos de la reunión",
            "Resumir bloqueos por equipo",
            "Cruzar acuerdos con Linear",
        ]
        .into_iter()
        .enumerate()
        .map(|(index, title)| {
            let at = format!("2026-12-08T09:{:02}:00.000Z", 20 + index * 5);
            json!({
                "id": format!("hs{index}"), "threadId": THREAD, "runId": null,
                "parentNodeId": "node-t1", "origin": "app_owned",
                "childThreadId": format!("hc{index}"), "title": title, "status": "completed",
                "startedAt": at, "completedAt": null, "updatedAt": at,
            })
        })
        .collect(),
    )
}

/// Thread `t1`'s title and shell fields as `scenario` leaves it.
fn t1_fields(scenario: UiParityScenarioId) -> (&'static str, Value) {
    match scenario {
        UiParityScenarioId::ChatActiveTurn => (
            "Wire the parity export",
            json!({
                "status": "running", "activeRunId": "run-t1", "latestRunId": "run-t1",
                "latestRunStartedAt": "2026-12-08T09:58:00.000Z",
                "activityRunStartedAt": "2026-12-08T09:58:00.000Z",
                "pendingBackgroundTasks": [
                    { "taskId": "task-1", "kind": "subagent",
                      "description": "Audit the settings rail", "childThreadId": "t2" },
                    { "taskId": "pull-request-watch:github.com/pingdotgg/t3code#51540",
                      "kind": "monitor", "description": "Watching pull request #51540",
                      "awaited": true },
                ],
            }),
        ),
        UiParityScenarioId::ChatComposerImageChips => (
            "Fix the screenshot crop",
            json!({ "latestRunId": "run-t1" }),
        ),
        UiParityScenarioId::ChatAttachmentsCollage => (
            "Match the Nightly screens 1:1",
            json!({ "latestRunId": "run-t1b" }),
        ),
        _ if is_dogfood(scenario) => (
            HORIZON_TITLE,
            json!({
                "latestRunId": "run-t1", "branch": HORIZON_BRANCH,
                "worktreePath": HORIZON_WORKTREE, "providerInstanceId": "antigravity",
                "modelSelection": { "instanceId": "antigravity", "model": "gemini-4-neon" },
                "pullRequests": horizon_pull_requests(),
            }),
        ),
        _ => (
            "Compare the Rust shell with Nightly",
            json!({ "latestRunId": "run-t1" }),
        ),
    }
}

/// The Horizon worktree's status: a GitHub repository on its branch, ahead of `origin/main`.
fn horizon_status() -> Result<t3_client_runtime::wire::VcsStatusSummary, UiError> {
    serde_json::from_value(json!({
        "isRepo": true, "refName": HORIZON_BRANCH, "hasWorkingTreeChanges": false,
        "hasPrimaryRemote": true, "hasUpstream": true, "aheadCount": 0, "behindCount": 0,
        "pr": null, "workingTree": { "files": [], "insertions": 0, "deletions": 0 },
        "branchChanges": { "baseRef": "origin/main", "insertions": 214, "deletions": 37 },
        "sourceControlProvider": { "kind": "github", "name": "GitHub" }
    }))
    .map_err(seed_error("the Horizon checkout's status"))
}

impl Fixtures {
    fn load() -> Result<Self, UiError> {
        const ORCHESTRATION: &str = "contracts/orchestration_v2.json";
        const AUTH: &str = "contracts/auth_server.json";
        let orchestration = golden(ORCHESTRATION)?;
        let auth = golden(AUTH)?;
        let (badge, screens) = fixture_images()?;
        let (favicons, attachment_images) = image_caches(Arc::clone(&badge), screens)?;
        Ok(Self {
            thread: sample(
                &orchestration,
                ORCHESTRATION,
                "OrchestrationV2ThreadShell",
                "composedA",
            )?,
            project: sample(
                &orchestration,
                ORCHESTRATION,
                "OrchestrationProjectShell",
                "sample0",
            )?,
            projection: sample(
                &orchestration,
                ORCHESTRATION,
                "OrchestrationV2ThreadProjection",
                "withTurnItems",
            )?,
            config: sample(&auth, AUTH, "ServerConfig", "minimal")?,
            answers: Arc::new(Answers::new()?),
            badge,
            favicons,
            attachment_images,
        })
    }

    fn thread(&self, id: &str, title: &str, fields: &Value) -> Value {
        let thread = with(
            self.thread.clone(),
            &json!({
                "id": id, "projectId": "p1", "title": title, "status": "idle",
                "providerInstanceId": "claudeAgent",
                "modelSelection": { "instanceId": "claudeAgent", "model": "claude-opus-5-5" },
                "interactionMode": "default",
                "lineage": { "parentThreadId": null, "rootThreadId": id },
                "branch": "t3/ui-parity", "worktreePath": null, "issues": null,
                "latestRunId": null, "latestRunStopRequested": false, "activeRunId": null,
                "blockedOnThreadWait": false, "pendingGuestMessageCount": 0,
                "pendingBackgroundTasks": [], "settledOverride": null, "settledAt": null,
                "archivedAt": null, "deletedAt": null,
                "latestUserMessageAt": "2026-12-08T09:40:00.000Z",
                "createdAt": "2026-12-08T09:00:00.000Z", "updatedAt": "2026-12-08T09:50:00.000Z",
            }),
        );
        with(thread, fields)
    }

    /// Project `p1`: Horizon for the dogfooding scenarios, else this repository.
    fn project(&self, scenario: UiParityScenarioId) -> Value {
        if is_dogfood(scenario) {
            with(
                self.project.clone(),
                &json!({
                    "id": "p1", "title": "horizon-stack",
                    "workspaceRoot": "/Users/omar/code/horizon-stack",
                    "createdAt": "2026-12-07T09:00:00.000Z",
                    "updatedAt": "2026-12-07T09:00:00.000Z",
                    "repositoryIdentity": {
                        "canonicalKey": "github.com/omaralex24/horizon-stack",
                        "locator": { "source": "git-remote", "remoteName": "origin",
                                     "remoteUrl": "git@github.com:OmarAlex24/horizon-stack.git" },
                        "displayName": "OmarAlex24/horizon-stack", "owner": "OmarAlex24",
                        "name": "horizon-stack",
                    },
                }),
            )
        } else {
            with(
                self.project.clone(),
                &json!({
                    "id": "p1", "title": "t3code", "workspaceRoot": WORKSPACE_ROOT,
                    "createdAt": "2026-12-07T09:00:00.000Z",
                    "updatedAt": "2026-12-07T09:00:00.000Z",
                }),
            )
        }
    }

    /// The shell, config and connection every scenario shares, and the chat thread `t1` as
    /// `scenario` leaves it.
    fn store(&self, scenario: UiParityScenarioId) -> Result<StoreHandle, UiError> {
        let (title, t1) = t1_fields(scenario);
        let project = self.project(scenario);
        let mut threads = vec![self.thread(THREAD, title, &t1)];
        if is_dogfood(scenario) {
            threads.extend(self.horizon_threads());
        } else {
            threads.push(self.thread("t2", "Tighten the settings rail", &json!({})));
            threads.push(self.thread(
                "t3",
                "Review the issues split view",
                &json!({ "status": "completed" }),
            ));
        }
        if scenario == UiParityScenarioId::SidebarPopulated {
            threads.extend(self.shelved_threads());
        }
        if scenario == UiParityScenarioId::SurfaceSideChat {
            threads.push(self.side_chat_thread(SIDE_CHAT));
        }
        let snapshot = ShellStreamItem::decode(&json!({
            "kind": "snapshot",
            "snapshot": {
                "schemaVersion": 1, "snapshotSequence": 3,
                "threads": threads,
                "archivedThreads": [],
                "projects": [project],
            }
        }))?;
        let mut config = self.config.clone();
        config["environment"]["label"] = json!("Omar's MacBook Pro");
        config["environment"]["platform"]["machine"] = json!("laptop");
        config["environment"]["capabilities"]["peerLinks"] = json!(true);
        config["environment"]["capabilities"]["sideChats"] = json!(true);
        if scenario == UiParityScenarioId::SettingsSecrets {
            config["featureFlags"] = json!({ "secretProviders": true });
            config["secretProviderSettings"] = json!(true);
            config["settings"]["secretProviders"] = json!({
                "personal": { "kind": "one_password", "label": "Personal",
                              "config": { "account": "my.1password.com" } },
                "horizon-team": { "kind": "one_password", "label": "Horizon team",
                                  "config": { "account": "horizon-team.1password.eu" } },
            });
        }
        config["settings"]["linkedEnvironmentsEnabled"] = json!(true);
        config["providers"] = json!([{
            "instanceId": "claudeAgent", "driver": "claudeAgent", "displayName": "Claude",
            "enabled": true, "installed": true, "status": "ready",
            "auth": { "status": "authenticated" },
            "models": [{ "slug": "claude-opus-5-5", "name": "Claude Opus 5.5" }]
        }, {
            "instanceId": "antigravity", "driver": "antigravity", "displayName": "Antigravity",
            "enabled": true, "installed": true, "status": "ready",
            "auth": { "status": "authenticated" },
            "models": [{ "slug": "gemini-4-neon", "name": "Gemini 4 Neon", "shortName": "4 Neon" }]
        }]);
        let config = serde_json::from_value(config).map_err(seed_error("the server config"))?;
        let projection = if shows_thread(scenario) {
            Some(
                serde_json::from_value(self.projection(scenario, title))
                    .map_err(seed_error("the projection"))?,
            )
        } else {
            None
        };
        let vcs = is_dogfood(scenario).then(horizon_status).transpose()?;
        let side_projection = if scenario == UiParityScenarioId::SurfaceSideChat {
            Some(
                serde_json::from_value(self.side_chat_projection(SIDE_CHAT))
                    .map_err(seed_error("the side chat's projection"))?,
            )
        } else {
            None
        };
        let store = StoreHandle::new();
        store.update(|state| {
            state.apply_shell_item(snapshot);
            state.set_config(config);
            state.set_server_link(ServerLink {
                origin: "http://127.0.0.1:3773".to_owned(),
                kind: ServerLinkKind::Started {
                    t3_home: "/home/omar/.t3".to_owned(),
                },
            });
            state.set_saved_session(Some(SavedPairing {
                origin: "https://boat.tail1234.ts.net".to_owned(),
                environment_id: "env-boat".to_owned(),
                label: "Boat".to_owned(),
            }));
            if let Some(projection) = projection {
                state.set_projection(projection);
            }
            if let Some(projection) = side_projection {
                state.set_projection(projection);
            }
            if let Some(status) = vcs.clone() {
                state.set_vcs_status(HORIZON_WORKTREE, status);
            }
            state.set_connection(ConnectionStatus::Live);
        });
        Ok(store)
    }

    /// The Horizon thread's side chat (`sideChat: true` under it), which no list shows.
    fn side_chat_thread(&self, id: &str) -> Value {
        self.thread(
            id,
            "Side chat",
            &json!({
                "status": "completed", "latestRunId": "run-sc1",
                "branch": HORIZON_BRANCH, "worktreePath": HORIZON_WORKTREE,
                "providerInstanceId": "antigravity",
                "modelSelection": { "instanceId": "antigravity", "model": "gemini-4-neon" },
                "lineage": { "parentThreadId": THREAD, "rootThreadId": THREAD,
                             "relationshipToParent": null, "sideChat": true },
            }),
        )
    }

    /// The side chat's projection: one question beside the meeting summary and its answer.
    fn side_chat_projection(&self, id: &str) -> Value {
        let mut projection = self.projection(UiParityScenarioId::SurfaceSideChat, "Side chat");
        projection["thread"] = with(
            projection["thread"].clone(),
            &json!({
                "id": id,
                "lineage": { "parentThreadId": THREAD, "rootThreadId": THREAD,
                             "relationshipToParent": null, "sideChat": true },
            }),
        );
        let on_side = json!({ "threadId": id, "runId": "run-sc1" });
        let template = self.projection["turnItems"]
            .as_array()
            .and_then(|items| items.last().cloned())
            .unwrap_or_default();
        projection["turnItems"] = json!([
            with(
                user_message(
                    &template,
                    "sc-u1",
                    1,
                    "¿Quién es dueño de la migración de Linear?",
                    &json!({}),
                ),
                &on_side,
            ),
            with(
                reply(
                    &template,
                    "sc-a1",
                    2,
                    "La lleva **infra**: está bloqueada hasta que Linear habilite la API de \
                     importación. `pending.rs` la ordena primero por estar bloqueada.",
                ),
                &on_side,
            ),
        ]);
        projection["runs"] = json!([with(
            projection["runs"][0].clone(),
            &json!({ "id": "run-sc1", "threadId": id }),
        )]);
        projection["subagents"] = json!([]);
        projection
    }

    /// The sidebar scenario's other threads, timed against the host clock its polls read: one
    /// working with two subagents and an open pull request, one waiting on a subagent with a
    /// merged one, one snoozed and one settled.
    fn shelved_threads(&self) -> Vec<Value> {
        let pull_request = |number: u64, head: &str, state: &str| {
            json!({
                "host": "github.com", "repository": "pingdotgg/t3code", "number": number,
                "url": format!("https://github.com/pingdotgg/t3code/pull/{number}"),
                "source": "created", "linkedAt": "2026-12-08T09:00:00.000Z", "stack": null,
                "snapshot": { "state": state, "isDraft": false, "headBranch": head,
                              "baseBranch": "main" },
            })
        };
        vec![
            self.thread(
                "w1",
                "Require login for uploads",
                &json!({
                    "status": "running", "latestRunId": "run-w1", "activeRunId": "run-w1",
                    "activityRunStartedAt": iso_before(4 * 60_000 + 30_000),
                    "runningSubagentCount": 2,
                    "pullRequests": [pull_request(49701, "feat/rust-prs", "open")],
                }),
            ),
            self.thread(
                "w2",
                "Audit the session store",
                &json!({
                    "status": "completed", "latestRunId": "run-w2",
                    "latestRunCompletedAt": iso_before(25 * 60_000 + 30_000),
                    "pendingBackgroundTasks": [{ "taskId": "task-w2", "kind": "subagent",
                                                 "description": "Trace the session store" }],
                    "pullRequests": [pull_request(49644, "fix/session-store", "merged")],
                }),
            ),
            self.thread(
                "z1",
                "Wait for the upstream fix",
                &json!({ "snoozedUntil": iso_before(-(3 * 86_400_000 + 2 * 3_600_000)),
                         "snoozedAt": "2026-12-08T08:00:00.000Z" }),
            ),
            self.thread(
                "s1",
                "Old upload flow",
                &json!({ "status": "completed", "settledOverride": "settled",
                         "settledAt": "2026-12-06T10:00:00.000Z" }),
            ),
        ]
    }

    /// The Horizon project's other threads, and the three finished subagents of the Horizon
    /// thread, which no list shows.
    fn horizon_threads(&self) -> Vec<Value> {
        let mut threads = vec![
            self.thread(
                "h2",
                "Revisar despliegue de Boat y alertas de CPU",
                &json!({ "status": "completed", "latestRunId": "run-h2",
                         "branch": "t3/boat-alertas-cpu" }),
            ),
            self.thread(
                "h3",
                "Migrar los tableros de métricas a Grafana",
                &json!({ "branch": "t3/grafana-tableros" }),
            ),
        ];
        for (index, title) in [
            "Revisar PRs abiertos de la reunión",
            "Resumir bloqueos por equipo",
            "Cruzar acuerdos con Linear",
        ]
        .into_iter()
        .enumerate()
        {
            threads.push(self.thread(
                &format!("hc{index}"),
                title,
                &json!({ "status": "completed",
                         "lineage": { "parentThreadId": THREAD, "relationshipToParent": "subagent",
                                      "rootThreadId": THREAD } }),
            ));
        }
        threads
    }

    /// Thread `t1`'s projection: the sample's records cleared, its runs, and the turn items and
    /// subagents `scenario` shows.
    fn projection(&self, scenario: UiParityScenarioId, title: &str) -> Value {
        let mut projection = self.projection.clone();
        projection["thread"] = with(
            projection["thread"].clone(),
            &json!({
                "id": THREAD, "projectId": "p1", "title": title,
                "providerInstanceId": "claudeAgent",
                "modelSelection": { "instanceId": "claudeAgent", "model": "claude-opus-5-5" },
                "interactionMode": "default", "branch": "t3/ui-parity", "worktreePath": null,
                "activeProviderThreadId": null, "forkedFrom": null,
                "lineage": { "parentThreadId": null, "rootThreadId": THREAD },
                "createdAt": "2026-12-08T09:00:00.000Z", "updatedAt": "2026-12-08T09:50:00.000Z",
                "archivedAt": null, "settledOverride": null, "settledAt": null,
                "lastVisitedAt": null, "deletedAt": null,
            }),
        );
        projection["runs"] = runs(scenario, &projection["runs"][0]);
        for key in [
            "attempts",
            "nodes",
            "messages",
            "plans",
            "providerSessions",
            "providerThreads",
            "providerTurns",
            "checkpointScopes",
            "checkpoints",
            "contextHandoffs",
            "contextTransfers",
            "runtimeRequests",
            "subagents",
            "visibleTurnItems",
        ] {
            projection[key] = json!([]);
        }
        let template = projection["turnItems"]
            .as_array()
            .and_then(|items| items.last().cloned())
            .unwrap_or_default();
        projection["turnItems"] = Value::Array(turn_items(scenario, &template));
        projection["subagents"] = subagents(scenario);
        if is_dogfood(scenario) {
            projection["thread"] = with(
                projection["thread"].clone(),
                &json!({
                    "branch": HORIZON_BRANCH, "worktreePath": HORIZON_WORKTREE,
                    "providerInstanceId": "antigravity",
                    "modelSelection": { "instanceId": "antigravity", "model": "gemini-4-neon" },
                }),
            );
        }
        projection["updatedAt"] = json!("2026-12-08T09:59:30.000Z");
        projection
    }
}

/// Thread `t1`'s runs from the sample's `template`: the collage's prompt run and the run its
/// failed task's notice woke (`Worked for 1m 58s`), else one run, still going in the active turn.
fn runs(scenario: UiParityScenarioId, template: &Value) -> Value {
    let run = |id: &str, ordinal: u64, started: &str, completed: Value| {
        with(
            template.clone(),
            &json!({
                "id": id, "threadId": THREAD, "ordinal": ordinal,
                "providerInstanceId": "claudeAgent",
                "modelSelection": { "instanceId": "claudeAgent", "model": "claude-opus-5-5" },
                "providerThreadId": null, "userMessageId": "u1", "rootNodeId": null,
                "activeAttemptId": null,
                "status": if completed.is_null() { "running" } else { "completed" },
                "requestedAt": started, "startedAt": started, "completedAt": completed,
                "checkpointId": null, "contextHandoffId": null,
            }),
        )
    };
    match scenario {
        UiParityScenarioId::ChatAttachmentsCollage => json!([
            run(
                "run-t1",
                1,
                "2026-12-08T09:49:00.000Z",
                json!("2026-12-08T09:49:30.000Z")
            ),
            run(
                "run-t1b",
                2,
                "2026-12-08T09:52:00.000Z",
                json!("2026-12-08T09:53:58.000Z")
            ),
        ]),
        UiParityScenarioId::ChatActiveTurn => {
            json!([run("run-t1", 1, "2026-12-08T09:58:00.000Z", Value::Null)])
        }
        _ => json!([run(
            "run-t1",
            1,
            "2026-12-08T09:58:00.000Z",
            json!("2026-12-08T09:59:30.000Z")
        )]),
    }
}

/// Thread `t1`'s subagents: the rich reply's previous agents, the collage's two Boat tasks.
fn subagents(scenario: UiParityScenarioId) -> Value {
    match scenario {
        UiParityScenarioId::ChatRichMarkdown => previous_agents(),
        _ if is_dogfood(scenario) => horizon_agents(),
        UiParityScenarioId::ChatAttachmentsCollage => json!([
            delegated_task(
                "8a",
                "failed",
                &json!({ "startedAt": "2026-12-08T09:49:10.000Z",
                         "completedAt": "2026-12-08T09:51:40.000Z" }),
            ),
            delegated_task(
                "8b",
                "running",
                &json!({ "runId": "run-t1b", "startedAt": iso_before(RUNNING_FOR_MS),
                         "completedAt": null }),
            ),
        ]),
        _ => json!([]),
    }
}

fn scenario_is_chat(scenario: UiParityScenarioId) -> bool {
    matches!(
        scenario,
        UiParityScenarioId::ChatRichMarkdown
            | UiParityScenarioId::ChatActiveTurn
            | UiParityScenarioId::ChatComposerImageChips
            | UiParityScenarioId::ChatAttachmentsCollage
            | UiParityScenarioId::ChatDetailsLinkedPrs
            | UiParityScenarioId::ComposerMultiAttachments
    )
}

/// Whether `scenario` opens the chat thread `t1`: the chat scenarios, and the sidebar and
/// palette over it.
fn shows_thread(scenario: UiParityScenarioId) -> bool {
    scenario_is_chat(scenario)
        || is_dogfood(scenario)
        || matches!(
            scenario,
            UiParityScenarioId::SidebarPopulated | UiParityScenarioId::CommandPalette
        )
}

fn scenario_is_settings(scenario: UiParityScenarioId) -> bool {
    matches!(
        scenario,
        UiParityScenarioId::SettingsSecrets
            | UiParityScenarioId::SettingsGeneral
            | UiParityScenarioId::SettingsProviders
            | UiParityScenarioId::SettingsEnvironmentsMap
    )
}

/// One turn item of `t1`'s run, from the sample item's shared fields.
fn turn_item(template: &Value, id: &str, ordinal: u64, fields: &Value) -> Value {
    let mut item = serde_json::Map::new();
    for key in ITEM_BASE_FIELDS {
        item.insert(key.to_owned(), template[key].clone());
    }
    let base = json!({
        "id": id, "threadId": THREAD, "runId": "run-t1", "nodeId": "node-t1",
        "providerThreadId": null, "providerTurnId": null, "nativeItemRef": null,
        "parentItemId": null, "ordinal": ordinal, "status": "completed", "title": null,
        "startedAt": "2026-12-08T09:58:00.000Z", "completedAt": "2026-12-08T09:59:30.000Z",
        "updatedAt": "2026-12-08T09:59:30.000Z",
    });
    with(with(Value::Object(item), &base), fields)
}

fn user_message(template: &Value, id: &str, ordinal: u64, text: &str, extra: &Value) -> Value {
    let fields = with(
        json!({
            "type": "user_message", "messageId": id, "createdBy": "system",
            "creationSource": "web", "inputIntent": "queued_turn", "text": text,
            "attachments": [],
        }),
        extra,
    );
    turn_item(template, id, ordinal, &fields)
}

fn reply(template: &Value, id: &str, ordinal: u64, text: &str) -> Value {
    turn_item(
        template,
        id,
        ordinal,
        &json!({ "type": "assistant_message", "messageId": id, "text": text, "streaming": false }),
    )
}

fn turn_items(scenario: UiParityScenarioId, template: &Value) -> Vec<Value> {
    match scenario {
        UiParityScenarioId::ChatActiveTurn => vec![
            user_message(
                template,
                "u1",
                1,
                "Wire the parity export and run the harness.",
                &json!({}),
            ),
            turn_item(
                template,
                "c1",
                2,
                &json!({ "type": "command_execution",
                         "input": "cargo test -p t3-parity-harness" }),
            ),
            turn_item(
                template,
                "c2",
                3,
                &json!({ "type": "command_execution", "status": "running", "completedAt": null,
                         "input": "cargo clippy -p t3-ui-rune --all-targets -- -D warnings" }),
            ),
        ],
        UiParityScenarioId::ChatComposerImageChips => vec![
            user_message(
                template,
                "u1",
                1,
                "The crop is off in ![shot.png](t3-context://v1/image/image_l1), why?",
                &json!({
                    "context": { "version": 1, "records": [
                        { "version": 1, "contextId": "image_l1", "label": "shot.png",
                          "attachmentId": "att_1", "name": "shot.png", "mimeType": "image/png",
                          "sizeBytes": 2048, "kind": "image" },
                    ] },
                    "attachments": [{ "type": "image", "id": "att_1", "name": "shot.png",
                                      "mimeType": "image/png", "sizeBytes": 2048 }],
                }),
            ),
            reply(
                template,
                "a1",
                2,
                "The crop box starts 4pt left of the image: it measures from the canvas, not \
                 the image's own frame. Anchoring it to the frame fixes both edges.",
            ),
        ],
        UiParityScenarioId::ChatAttachmentsCollage => collage_turn_items(template),
        _ if is_dogfood(scenario) => vec![
            user_message(
                template,
                "u1",
                1,
                "Consolida los pendientes de la reunión de Horizon y dime qué PRs siguen abiertos.",
                &json!({}),
            ),
            reply(
                template,
                "a1",
                2,
                "Quedan **tres** PRs abiertos en el stack de pendientes (#3656, #3657 y #3658) y \
                 dos bloqueos: la migración de Linear y el acceso a Grafana. Los detalles del hilo \
                 listan los 28 PRs vinculados.",
            ),
        ],
        _ => vec![
            user_message(
                template,
                "u1",
                1,
                "Compare the Rust shell with Nightly and list what still differs.",
                &json!({}),
            ),
            reply(template, "a1", 2, RICH_MARKDOWN),
        ],
    }
}

/// The collage scenario's turns: a prompt carrying four screenshots that the agent hands to Boat
/// as Wave 8A; the run its failure woke, which reads the log and starts Wave 8B there.
fn collage_turn_items(template: &Value) -> Vec<Value> {
    let attachments: Vec<Value> = SCREENS
        .iter()
        .zip(1..)
        .map(|(screen, index)| {
            json!({ "type": "image", "id": screen.id, "name": format!("screen-{index}.png"),
                    "mimeType": "image/png", "sizeBytes": 238_680 })
        })
        .collect();
    let woken = |fields: Value| with(fields, &json!({ "runId": "run-t1b" }));
    vec![
        user_message(
            template,
            "u1",
            1,
            "Match these four screens 1:1 with Nightly.",
            &json!({ "attachments": attachments,
                     "startedAt": "2026-12-08T09:49:00.000Z" }),
        ),
        turn_item(
            template,
            "s8a",
            2,
            &delegated_item(
                "8a",
                "failed",
                &json!("2026-12-08T09:49:10.000Z"),
                &json!("2026-12-08T09:51:40.000Z"),
            ),
        ),
        reply(
            template,
            "a1",
            3,
            "Handed the four screens to Boat as Wave 8A.",
        ),
        turn_item(
            template,
            "n8a",
            4,
            &woken(json!({
                "type": "notification", "status": "completed",
                "startedAt": "2026-12-08T09:52:00.000Z",
                "source": { "kind": "delegated_task", "taskIds": ["node-8a"] },
                "outcome": "failed", "summary": "Delegated task \"Wave 8A\" failed",
                "detail": "The harness timed out after 600s.",
            })),
        ),
        turn_item(
            template,
            "c2",
            5,
            &woken(json!({
                "type": "command_execution", "input": "cat /tmp/wave-8a.log", "exitCode": 0,
            })),
        ),
        turn_item(
            template,
            "a2",
            6,
            &woken(json!({
                "type": "assistant_message", "messageId": "a2", "streaming": false,
                "text": "Wave 8A timed out on Boat; Wave 8B runs it there again.",
            })),
        ),
        turn_item(
            template,
            "s8b",
            7,
            &woken(delegated_item(
                "8b",
                "running",
                &iso_before(RUNNING_FOR_MS),
                &Value::Null,
            )),
        ),
    ]
}

/// The `subagent` turn item of the task `wave` delegated to Boat, running on Pi there.
fn delegated_item(wave: &str, status: &str, started: &Value, completed: &Value) -> Value {
    let title = format!("Wave {}", wave.to_uppercase());
    json!({
        "type": "subagent", "status": status, "title": title,
        "startedAt": started, "completedAt": completed,
        "subagentId": format!("node-{wave}"), "origin": "app_owned",
        "driver": "remote", "providerInstanceId": "pi", "childThreadId": null,
        "remoteChild": { "environmentId": "env-boat", "threadId": format!("t-{wave}"),
                         "label": "Boat", "title": title },
        "prompt": "Run the UI parity harness and match the four screens.",
        "result": if status == "failed" { json!("The harness timed out after 600s.") }
                  else { Value::Null },
    })
}

/// The `OrchestrationV2Subagent` record of the same task, which the lineage lists.
fn delegated_task(wave: &str, status: &str, fields: &Value) -> Value {
    let title = format!("Wave {}", wave.to_uppercase());
    with(
        json!({
            "id": format!("node-{wave}"), "threadId": THREAD, "runId": "run-t1",
            "parentNodeId": "node-t1", "origin": "app_owned", "driver": "remote",
            "providerInstanceId": "pi", "childThreadId": null,
            "remoteChild": { "environmentId": "env-boat", "threadId": format!("t-{wave}"),
                             "label": "Boat", "title": title },
            "title": title, "status": status, "updatedAt": "2026-12-08T09:53:58.000Z",
        }),
        fields,
    )
}

/// Twenty finished subagents of `t1`, two of them failed: `Previous agents  2 failed  20`.
fn previous_agents() -> Value {
    const TITLES: [&str; 5] = [
        "Audit the settings rail",
        "Measure the details card",
        "Check the table lane",
        "Diff the issue split",
        "Trace the image chips",
    ];
    Value::Array(
        (0..20_usize)
            .map(|index| {
                let at = format!("2026-12-08T09:{:02}:00.000Z", 10 + index);
                json!({
                    "id": format!("s{index:02}"), "threadId": THREAD, "runId": null,
                    "parentNodeId": "node-t1", "origin": "app_owned",
                    "childThreadId": format!("c{index:02}"),
                    "title": TITLES[index % TITLES.len()],
                    "status": if index < 2 { "failed" } else { "completed" },
                    "startedAt": at, "completedAt": null, "updatedAt": at,
                })
            })
            .collect(),
    )
}

/// The issue the issues scenario opens.
const STARTER: &str =
    "Start a thread straight from an issue, with its context already in the composer";

fn pull_requests() -> Result<(PullRequestList, PullRequestDetail), UiError> {
    let pull_request = json!({
        "provider": "github", "host": "github.com", "projectId": "p1",
        "projectTitle": "t3code", "repository": "pingdotgg/t3code",
        "author": { "login": "juliusmarminge", "name": "Julius", "avatarUrl": null },
        "baseBranch": "main", "state": "open", "isDraft": false,
        "mergeability": "mergeable", "createdAt": "2026-12-01T10:00:00.000Z",
        "viewerReviewRequested": false,
    });
    let pull_requests = decode_pull_requests(&json!({
        "viewers": { "github.com": "t3dotgg" },
        "providers": [{ "host": "github.com", "kind": "github", "searchesOnHost": true,
                        "projectCount": 1, "configured": true, "detail": null }],
        "entries": [
            with(pull_request.clone(), &json!({
                "number": 49701, "headBranch": "feat/rust-prs",
                "title": "feat(rust): a native pull requests view that matches the web list",
                "url": "https://github.com/pingdotgg/t3code/pull/49701",
                "isDraft": true, "checksState": "pending", "additions": 1204,
                "deletions": 87, "updatedAt": "2026-12-08T09:45:00.000Z",
                "labels": [{ "name": "rust", "color": "dea584" }],
            })),
            with(pull_request, &json!({
                "number": 49644, "headBranch": "fix/scheduled-task",
                "title": "fix(server): a scheduled task whose project is gone says so",
                "url": "https://github.com/pingdotgg/t3code/pull/49644",
                "checksState": "failing", "additions": 42, "deletions": 9,
                "updatedAt": "2026-12-08T08:00:00.000Z",
                "labels": [{ "name": "bug", "color": "d73a4a" }],
            })),
        ],
        "errors": [], "truncated": false, "nextCursors": {}
    }))?;
    let pull_request_detail = decode_pull_request_detail(&json!({
        "provider": "github", "capabilities": { "comment": true },
        "viewerPermissions": { "comment": true },
        "projectId": "p1", "projectTitle": "t3code", "workspaceRoot": "/w/t3code",
        "repository": "pingdotgg/t3code", "number": 49701,
        "title": "feat(rust): a native pull requests view that matches the web list",
        "body": "## Summary\n\nClicking a row opens the pull request **beside the list**.",
        "url": "https://github.com/pingdotgg/t3code/pull/49701",
        "author": { "login": "juliusmarminge", "name": "Julius", "avatarUrl": null },
        "state": "open", "isDraft": true, "mergeability": "mergeable",
        "additions": 1204, "deletions": 87, "changedFiles": 14,
        "headBranch": "feat/rust-prs", "baseBranch": "main",
        "createdAt": "2026-12-06T10:00:00.000Z", "updatedAt": "2026-12-08T09:45:00.000Z",
        "mergedAt": null, "closedAt": null,
        "reviewers": [{ "login": "t3dotgg", "name": "Theo", "avatarUrl": null }],
        "labels": [{ "name": "rust", "color": "dea584" }],
        "checks": [{ "name": "check", "status": "pending", "description": null, "url": null }],
        "mergeCapabilities": {}
    }))?
    .with_activity(Some(&json!({
        "comments": [{ "id": "pc1", "kind": "issue-comment", "author": { "login": "t3dotgg" },
                       "body": "The split view reads great.",
                       "createdAt": "2026-12-07T12:00:00.000Z", "url": null, "path": null,
                       "reviewState": null }],
        "commentCount": 1, "commentsTruncated": false, "reviewThreads": []
    })));
    Ok((pull_requests, pull_request_detail))
}

fn issues() -> Result<(IssueList, IssueDetail), UiError> {
    let issue = |key: &str, title: &str, extra: &Value| {
        with(
            json!({
                "tracker": "github", "host": "github.com", "scope": "pingdotgg/t3code",
                "key": key, "displayKey": format!("#{key}"), "title": title,
                "url": format!("https://github.com/pingdotgg/t3code/issues/{key}"),
                "author": { "login": "octocat", "name": null, "avatarUrl": null },
                "state": { "category": "open", "name": "Open" },
                "createdAt": "2026-12-01T10:00:00.000Z",
                "updatedAt": "2026-12-08T07:00:00.000Z", "closedAt": null,
                "assignees": [], "labels": [], "commentCount": 0,
                "projectId": "p1", "projectTitle": "t3code"
            }),
            extra,
        )
    };
    let issues = decode_issues(&json!({
        "viewers": {},
        "trackers": [{ "tracker": "github", "host": "github.com", "projectCount": 1,
                       "capabilities": null, "configured": true, "detail": null }],
        "entries": [
            issue("4120", "Usage view shows stale limits after a refresh", &json!({
                "labels": [{ "name": "bug", "color": "d73a4a" }], "commentCount": 4
            })),
            issue("4133", STARTER, &json!({
                "labels": [{ "name": "enhancement", "color": "a2eeef" }],
                "commentCount": 1, "updatedAt": "2026-12-08T09:30:00.000Z"
            })),
        ],
        "errors": [], "nextCursors": {}
    }))?;
    let issue_detail = decode_issue_detail(&with(
        issue(
            "4133",
            STARTER,
            &json!({ "labels": [{ "name": "enhancement", "color": "a2eeef" }],
                         "commentCount": 1, "updatedAt": "2026-12-08T09:30:00.000Z" }),
        ),
        &json!({
            "writable": true, "capabilities": { "comment": true },
            "viewerPermissions": { "setState": true, "comment": true, "edit": true,
                                   "labels": true, "assignees": true },
            "states": [], "viewer": "t3dotgg", "events": [], "linkedPullRequests": [],
            "body": "Picking an issue should open a thread **ready to work**.",
            "comments": [{ "id": "c1", "author": { "login": "juliusmarminge" },
                           "body": "The draft could carry the labels too.",
                           "createdAt": "2026-12-07T12:00:00.000Z", "url": null }],
            "commentsCursor": null
        }),
    ))?;
    Ok((issues, issue_detail))
}

/// The Usage view's report for the `days` window ending at `now_ms` (the host clock it asked at):
/// Claude and Codex spend over its last week, and both providers' limits.
fn usage(days: u16, now_ms: i64) -> UsageReport {
    let window = UsageWindow::new(days, now_ms);
    let bucket = |day: &String, provider: &str, model: &str, scale: u32| {
        let tokens = |base: u64| base * u64::from(scale);
        let cost = f64::from(scale) * if provider == "claude" { 4.83 } else { 1.6 };
        json!({
            "day": day, "provider": provider, "model": model,
            "totals": { "uncachedInputTokens": tokens(120_000),
                        "cachedInputTokens": tokens(1_840_000),
                        "cacheCreationTokens": tokens(30_000), "outputTokens": tokens(64_000),
                        "reasoningTokens": 0 },
            "costUsd": cost,
            "categoryCostUsd": { "input": cost * 0.3, "cacheRead": cost * 0.2,
                                 "cacheWrite": cost * 0.1, "output": cost * 0.4 },
            "cacheSavingsUsd": f64::from(scale) * 1.2, "costSource": "modelPriced",
            "records": 10, "unpricedRecords": 0, "sessions": 2,
        })
    };
    let week = window.days.iter().rev().take(7).rev();
    let buckets: Vec<Value> = week
        .zip([3, 5, 2, 6, 4, 7, 5])
        .flat_map(|(day, scale)| {
            [
                bucket(day, "claude", "claude-opus-5-5", scale),
                bucket(day, "codex", "gpt-6", scale.div_ceil(2)),
            ]
        })
        .collect();
    let totals = decode_usage_summary(&json!({
        "buckets": buckets,
        "sources": [
            { "fingerprint": { "provider": "claude" }, "status": "ok", "distinctSessions": 41 },
            { "fingerprint": { "provider": "codex" }, "status": "ok", "distinctSessions": 12 },
        ],
    }));
    let providers = json!([
        { "instanceId": "claudeAgent", "driver": "claudeAgent", "displayName": "Claude",
          "enabled": true, "installed": true, "status": "ready",
          "usageLimits": { "checkedAt": "2026-12-08T09:58:00.000Z", "windows": [
              { "id": "session", "kind": "session", "label": "5h limit", "usedPercent": 63.4,
                "resetsAt": "2026-12-08T12:05:00.000Z" },
              { "id": "weekly", "kind": "weekly", "label": "Weekly", "usedPercent": 41,
                "resetsAt": "2026-12-11T10:00:00.000Z" } ] } },
        { "instanceId": "codex", "driver": "codex", "displayName": "Codex", "enabled": true,
          "usageLimits": { "checkedAt": "2026-12-08T09:00:00.000Z", "windows": [
              { "id": "primary", "kind": "session", "label": "5h limit", "usedPercent": 22,
                "resetsAt": "2026-12-08T11:00:00.000Z" } ] } },
    ]);
    UsageReport {
        limits: provider_limits(providers.as_array().map(Vec::as_slice).unwrap_or_default()),
        totals: Fetched::from_result(totals),
        window,
    }
}

impl Answers {
    fn new() -> Result<Self, UiError> {
        let (pull_requests, pull_request_detail) = pull_requests()?;
        let (issues, issue_detail) = issues()?;
        let peer_links = decode_peer_links(&json!({ "links": [
            {
                "environmentId": "env-boat", "label": "Boat",
                "urls": ["https://boat.tail1234.ts.net"], "access": "full-access",
                "linkedAt": "2026-11-20T10:00:00.000Z", "expiresAt": "2027-02-18T10:00:00.000Z",
                "lastReachedAt": "2026-12-08T09:00:00.000Z", "lastError": null,
                "status": "reachable",
            },
            {
                "environmentId": "env-instabox", "label": "InstaBox",
                "urls": ["https://instabox.example.com"], "access": "read-only",
                "linkedAt": "2026-11-28T09:00:00.000Z", "expiresAt": "2027-02-26T09:00:00.000Z",
                "lastReachedAt": "2026-12-07T22:00:00.000Z",
                "lastError": "Session revoked on InstaBox", "status": "reachable",
            },
        ]}))?;
        Ok(Self {
            issues,
            issue_detail,
            pull_requests,
            pull_request_detail,
            peer_links,
        })
    }

    /// Answers every utility read in `asked`, as the bridge would.
    fn answer(&self, asked: &mut mpsc::UnboundedReceiver<UiCommand>) {
        while let Ok(command) = asked.try_recv() {
            let UiCommand::Utility(request) = command else {
                continue;
            };
            match request {
                UtilityRequest::Issues { ticket, .. } => {
                    ticket.answer(Fetched::Ready(self.issues.clone()));
                }
                UtilityRequest::IssueDetail { ticket, .. } => {
                    ticket.answer(Fetched::Ready(self.issue_detail.clone()));
                }
                UtilityRequest::PullRequests { ticket, .. } => {
                    ticket.answer(Fetched::Ready(self.pull_requests.clone()));
                }
                UtilityRequest::PullRequestDetail { ticket, .. } => {
                    ticket.answer(Fetched::Ready(self.pull_request_detail.clone()));
                }
                UtilityRequest::PeerLinks { ticket } => {
                    ticket.answer(Fetched::Ready(self.peer_links.clone()));
                }
                UtilityRequest::Usage {
                    days,
                    now_ms,
                    ticket,
                    ..
                } => ticket.answer(Fetched::Ready(usage(days, now_ms))),
                UtilityRequest::ProjectEntries {
                    directory_path,
                    ticket,
                    ..
                } => ticket.answer(Fetched::Ready(horizon_listing(&directory_path))),
                UtilityRequest::ReadProjectFile {
                    relative_path,
                    ticket,
                    ..
                } => ticket.answer(Fetched::Ready(horizon_file(&relative_path))),
                _ => {}
            }
        }
    }
}

/// The window `scenario` shows: built, opened where the scenario looks, and every read answered.
fn window(
    scenario: UiParityScenarioId,
    store: StoreHandle,
    fixtures: &Fixtures,
) -> Result<impl FnOnce() -> App + 'static, UiError> {
    let answers = Arc::clone(&fixtures.answers);
    let favicons = Arc::clone(&fixtures.favicons);
    // Only the collage scenario decodes its screens: the other chat scenarios measure the bubble
    // image's own frame, which an undecoded image still lays out.
    let attachment_images = (scenario == UiParityScenarioId::ChatAttachmentsCollage)
        .then(|| Arc::clone(&fixtures.attachment_images));
    let clipboard = |png: Arc<[u8]>| {
        ClipboardImage::from_png(png)
            .map(|image| ClipboardContent::new("").with_image(image))
            .ok_or_else(|| UiError::Seed("the composer's image is no PNG".into()))
    };
    let clipboards = match scenario {
        UiParityScenarioId::ChatComposerImageChips => vec![clipboard(Arc::clone(&fixtures.badge))?],
        UiParityScenarioId::ComposerMultiAttachments => dogfood_pastes()?
            .into_iter()
            .map(clipboard)
            .collect::<Result<_, _>>()?,
        _ => Vec::new(),
    };
    Ok(move || {
        let (commands, mut asked) = mpsc::unbounded_channel();
        let link = Link {
            commands,
            waker: Arc::default(),
            favicons: Some(favicons),
            attachment_images,
        };
        let mut app = App::new(store, Some(link), NOW);
        app.refresh();
        open(&mut app, scenario, &clipboards);
        answers.answer(&mut asked);
        crate::view::workspace::take_utility_answers(&mut app);
        select_row(&mut app, scenario);
        answers.answer(&mut asked);
        crate::view::workspace::take_utility_answers(&mut app);
        if scenario == UiParityScenarioId::SurfaceFiles {
            walk_files(&mut app, &answers, &mut asked);
        }
        app
    })
}

fn open(app: &mut App, scenario: UiParityScenarioId, clipboards: &[ClipboardContent]) {
    let section = match scenario {
        UiParityScenarioId::SettingsSecrets => Some(SettingsSection::Secrets),
        UiParityScenarioId::SettingsGeneral => Some(SettingsSection::General),
        UiParityScenarioId::SettingsProviders => Some(SettingsSection::Providers),
        UiParityScenarioId::SettingsEnvironmentsMap => Some(SettingsSection::Environments),
        _ => None,
    };
    if let Some(section) = section {
        app.open_overlay(Overlay::Settings);
        app.open_settings_section(section);
        return;
    }
    match scenario {
        UiParityScenarioId::IssuesSplit => app.open_panel(Panel::Issues),
        UiParityScenarioId::PullRequestsSplit => app.open_panel(Panel::PullRequests),
        UiParityScenarioId::UsageModal => {
            app.open_overlay(Overlay::Usage);
            usage_modal::dispatch(app, UsageAction::Metric(UsageMetric::Cost));
        }
        UiParityScenarioId::SidebarPopulated => {
            app.select_thread(THREAD);
            app.toggle_snoozed();
            app.toggle_settled();
        }
        UiParityScenarioId::CommandPalette => {
            app.select_thread(THREAD);
            app.open_overlay(Overlay::Palette);
        }
        UiParityScenarioId::SidebarHoverPreview => {
            app.select_thread(THREAD);
            app.sidebar_ui.preview = Some(THREAD.to_owned());
        }
        UiParityScenarioId::SurfacePickerSplit => {
            app.select_thread(THREAD);
            app.toggle_right_panel();
        }
        UiParityScenarioId::SurfaceFiles => {
            app.select_thread(THREAD);
            app.open_surface(Surface::Files);
        }
        UiParityScenarioId::SurfaceSideChat => {
            app.select_thread(THREAD);
            let mut draft = TextEdit::new("¿Y el acceso a Grafana?");
            draft.set_caret(draft.text.len());
            app.right_panel.side_chat = Some(SideChat {
                thread_id: SIDE_CHAT.to_owned(),
                draft,
                model: None,
            });
            app.open_surface(Surface::SideChat);
        }
        UiParityScenarioId::ProjectScriptModal => {
            app.select_thread(THREAD);
            app.add_project_script();
            if let Some(form) = app.script_form.as_mut() {
                form.name = TextEdit::new("Pruebas");
                form.command = TextEdit::new("cargo test -p horizon-core");
                "test".clone_into(&mut form.icon);
                form.run_on_worktree_create = true;
            }
        }
        UiParityScenarioId::ComposerMultiAttachments => {
            app.select_thread(THREAD);
            app.draft = TextEdit::new("Compara estas capturas con Nightly ");
            app.draft.set_caret(app.draft.text.len());
            for clipboard in clipboards {
                app.paste_images(clipboard);
            }
        }
        _ => {
            app.select_thread(THREAD);
            if let Some(clipboard) = clipboards.first() {
                app.draft = TextEdit::new("Crop it like the design");
                app.draft.set_caret("Crop it ".len());
                app.paste_images(clipboard);
            }
        }
    }
}

/// Opens the Files scenario's folders down to [`HORIZON_FILE`], then the file, each step
/// answered as the bridge would.
fn walk_files(app: &mut App, answers: &Answers, asked: &mut mpsc::UnboundedReceiver<UiCommand>) {
    for folder in ["crates", "crates/horizon-core", "crates/horizon-core/src"] {
        crate::view::files_surface::toggle_folder(app, folder);
        answers.answer(asked);
        crate::view::workspace::take_utility_answers(app);
    }
    crate::view::files_surface::open_file(app, HORIZON_FILE);
    answers.answer(asked);
    crate::view::workspace::take_utility_answers(app);
}

/// Opens the split views' row once their list has landed.
fn select_row(app: &mut App, scenario: UiParityScenarioId) {
    match scenario {
        UiParityScenarioId::IssuesSplit => {
            let link = app.issues.list.as_ref().and_then(|list| {
                list.entries
                    .iter()
                    .find(|entry| entry.key == "4133")
                    .map(IssueEntry::link_key)
            });
            if let Some(link) = link {
                issues_panel::dispatch(app, IssueAction::Select(link));
            }
        }
        UiParityScenarioId::PullRequestsSplit => {
            let link = app.pull_requests.list.as_ref().and_then(|list| {
                list.entries
                    .iter()
                    .find(|entry| entry.number == 49701)
                    .map(PullRequestEntry::link_key)
            });
            if let Some(link) = link {
                pull_requests_panel::dispatch(app, PullRequestAction::Select(link));
            }
        }
        _ => {}
    }
}

fn round(rect: [f32; 4]) -> [f32; 4] {
    rect.map(|value| (value * 100.0).round() / 100.0)
}

fn has_area(rect: [f32; 4]) -> bool {
    rect[2] > 0.01 && rect[3] > 0.01
}

/// Whether `element` is drawn: not leaving, not faded out, and with some of it on screen.
fn shown(element: &ElementInfo) -> bool {
    !element.exiting && element.opacity > 0.01 && has_area(element.visible)
}

fn within(
    elements: &[ElementInfo],
    mut index: usize,
    ancestor: impl Fn(&ElementInfo) -> bool,
) -> Option<usize> {
    loop {
        if ancestor(&elements[index]) {
            return Some(index);
        }
        index = elements[index].parent?;
    }
}

/// The scene and the key `scenario` hovers to reveal a footer: the rich reply's, the prompt's.
fn hovered(scenario: UiParityScenarioId) -> Option<(&'static str, &'static str)> {
    match scenario {
        UiParityScenarioId::ChatRichMarkdown => Some((HOVER_REPLY, REPLY)),
        UiParityScenarioId::ChatAttachmentsCollage => Some((HOVER_PROMPT, PROMPT)),
        _ => None,
    }
}

/// The app with [`SCENES`].
fn parity_app() -> rune::App<App> {
    rune::App::new(rune::AppSpec {
        scenes: SCENES,
        ..crate::spec()
    })
    .on_key_capture(crate::app::on_key_capture)
}

/// The geometry audit of `scenario`'s surface: the whole of it for the utility views, as their
/// own tests audit them; spills and boxes off the window only for the settings modal (whose
/// theme previews and sliders layer their parts on purpose) and for the chat, whose details
/// card floats over the canvas by design. A modal is audited within its own layer.
fn audit(runtime: &Runtime<App>, scenario: UiParityScenarioId) -> Vec<String> {
    let size = points(SIZE);
    let (_, mut problems) = match scenario {
        _ if scenario_is_settings(scenario) => {
            crate::audit::audit_within(runtime, size, &["settings"], Some("settings/layer"))
        }
        UiParityScenarioId::CommandPalette => {
            crate::audit::audit_within(runtime, size, &["palette"], Some("palette/layer"))
        }
        UiParityScenarioId::UsageModal => {
            crate::audit::audit_within(runtime, size, &["usage/modal"], Some("usage/modal/layer"))
        }
        _ => crate::audit::audit_within(runtime, size, &WORKSPACE_KEYS, None),
    };
    if scenario_is_settings(scenario) || shows_thread(scenario) {
        problems.retain(|problem| {
            problem.contains(" spills out of ") || problem.contains(" leaves the window")
        });
    }
    // A status dot straddles its avatar's corner by design (`-right-1 -bottom-1`, `-right-px
    // -bottom-px` on the web).
    problems.retain(|problem| {
        !problem
            .split_once(" spills out of ")
            .is_some_and(|(key, _)| key.ends_with("/dot"))
    });
    problems
}

fn points((width, height): (u32, u32)) -> (f32, f32) {
    let point = |value: u32| f32::from(u16::try_from(value).unwrap_or(u16::MAX));
    (point(width), point(height))
}

/// How far a Markdown table's cells reach past the message lane they sit in.
fn table_overflow(elements: &[ElementInfo]) -> f32 {
    let lane_of = |index: usize| {
        within(elements, index, |element| {
            element
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("turn/") || key == "timeline")
        })
        .map(|lane| elements[lane].visible)
    };
    elements
        .iter()
        .enumerate()
        .filter(|(_, element)| element.role == "table" && !element.exiting)
        .filter_map(|(table, _)| {
            let lane = lane_of(table)?;
            let cells = elements.iter().enumerate().filter_map(|(index, element)| {
                (element.role == "cell"
                    && has_area(element.visible)
                    && is_under(elements, index, table))
                .then_some(element.visible)
            });
            Some(right_overflow(lane, cells))
        })
        .fold(0.0, f32::max)
}

fn is_under(elements: &[ElementInfo], mut index: usize, ancestor: usize) -> bool {
    while let Some(parent) = elements[index].parent {
        if parent == ancestor {
            return true;
        }
        index = parent;
    }
    false
}

/// The space from the bottom of `above` down to the top of `below`; negative where they overlap
/// or `below` sits higher.
fn gap_between(above: [f32; 4], below: [f32; 4]) -> f32 {
    ((below[1] - (above[1] + above[3])) * 100.0).round() / 100.0
}

fn metrics(
    runtime: &Runtime<App>,
    scenario: UiParityScenarioId,
    elements: &[ElementInfo],
    leaks: Vec<String>,
) -> UiParityMetrics {
    let rect = |key: &str| runtime.presented(key).map(|(rect, _)| round(rect));
    let media = rect(&format!("{PROMPT}/images"));
    let images = format!("{PROMPT}/image/");
    let leftmost_image = elements
        .iter()
        .filter(|element| shown(element))
        .filter(|element| {
            element
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with(&images))
        })
        .map(|element| element.rect[0])
        .reduce(f32::min);

    let settings = scenario_is_settings(scenario);
    let mut sections = Vec::new();
    let mut seen = HashSet::new();
    if settings {
        for element in elements.iter().filter(|element| !element.exiting) {
            if let Some(slug) = element
                .key
                .as_deref()
                .and_then(|key| key.strip_prefix("settings/nav/"))
                .filter(|slug| !slug.contains('/') && !matches!(*slug, "scroll" | "footer"))
                && seen.insert(slug.to_owned())
            {
                sections.push(slug.to_owned());
            }
        }
    }
    UiParityMetrics {
        modal_rect: settings.then(|| rect("settings")).flatten(),
        nav_width: settings
            .then(|| rect("settings/nav/scroll").map(|rect| rect[2]))
            .flatten(),
        nav_row_height: settings
            .then(|| rect("settings/nav/general").map(|rect| rect[3]))
            .flatten(),
        nav_group_gap: settings.then(|| nav_group_gap(runtime, elements)).flatten(),
        nav_visible_sections: sections,
        header_height: rect(if settings {
            "settings/header"
        } else {
            "header"
        })
        .map(|rect| rect[3]),
        details_card_width: scenario_is_chat(scenario)
            .then(|| rect("thread-details").map(|rect| rect[2]))
            .flatten(),
        max_table_right_overflow_pt: (table_overflow(elements) * 100.0).round() / 100.0,
        forbidden_leaks: leaks,
        media_bubble_gap: media
            .zip(rect(&format!("{PROMPT}/bubble")))
            .map(|(media, bubble)| gap_between(media, bubble)),
        media_left_gap: media
            .zip(leftmost_image)
            .map(|(media, left)| ((left - media[0]) * 100.0).round() / 100.0),
        notice_past_worked_for: rect(NOTICE)
            .zip(rect(WOKEN_RUN))
            .map(|(notice, worked)| -gap_between(notice, worked)),
        palette_rows: if runtime.state.overlay == Overlay::Palette {
            runtime
                .state
                .palette_items
                .iter()
                .map(|item| item.key.clone())
                .collect()
        } else {
            Vec::new()
        },
        palette_favicons: (runtime.state.overlay == Overlay::Palette).then(|| {
            let drawn = elements
                .iter()
                .filter(|element| {
                    shown(element)
                        && element.key.as_deref().is_some_and(|key| {
                            key.starts_with("palette/") && key.ends_with("/favicon")
                        })
                })
                .count();
            u32::try_from(drawn).unwrap_or_default()
        }),
        palette_submenus: Vec::new(),
        ..dogfood_metrics(runtime, elements)
    }
}

/// The dogfooding scenarios' measures: the composer strip's left gap and thumbnails, and the
/// hover card's overflow past the window and its place beside the sidebar.
fn dogfood_metrics(runtime: &Runtime<App>, elements: &[ElementInfo]) -> UiParityMetrics {
    let rect = |key: &str| runtime.presented(key).map(|(rect, _)| round(rect));
    let strip = rect("composer/attachments");
    let card = rect("sidebar/hover-card");
    let lefts = thumbnails(elements);
    let (width, height) = points(SIZE);
    UiParityMetrics {
        attachment_strip_left_gap: strip
            .zip(lefts.iter().copied().reduce(f32::min))
            .map(|(strip, left)| ((left - strip[0]) * 100.0).round() / 100.0),
        attachment_thumbnails: strip.map(|_| u32::try_from(lefts.len()).unwrap_or_default()),
        hover_card_overflow: card.map(|card| {
            let past = [
                -card[0],
                -card[1],
                card[0] + card[2] - width,
                card[1] + card[3] - height,
            ];
            (past.into_iter().fold(0.0, f32::max) * 100.0).round() / 100.0
        }),
        hover_card_gap: card
            .zip(rect("sidebar"))
            .map(|(card, sidebar)| ((card[0] - (sidebar[0] + sidebar[2])) * 100.0).round() / 100.0),
        ..UiParityMetrics::default()
    }
}

/// The left edges of the composer's drawn thumbnails (`composer/attachment/<key>`).
fn thumbnails(elements: &[ElementInfo]) -> Vec<f32> {
    elements
        .iter()
        .filter(|element| shown(element))
        .filter(|element| {
            element
                .key
                .as_deref()
                .and_then(|key| key.strip_prefix("composer/attachment/"))
                .is_some_and(|rest| !rest.contains('/'))
        })
        .map(|element| element.rect[0])
        .collect()
}

/// The space between the first group's last row (SnapShots) and the next group's heading.
fn nav_group_gap(runtime: &Runtime<App>, elements: &[ElementInfo]) -> Option<f32> {
    let above = runtime.presented("settings/nav/snap-shot")?.0;
    let below = runtime.presented("settings/nav/providers")?.0;
    let bottom = above[1] + above[3];
    let heading = elements.iter().find(|element| {
        element.text.is_some()
            && !element.exiting
            && element.rect[1] >= bottom - 0.5
            && element.rect[1] + element.rect[3] <= below[1] + 0.5
            && element.rect[0] >= above[0] - 0.5
            && element.rect[0] < above[0] + above[2]
    })?;
    Some(((heading.rect[1] - bottom) * 100.0).round() / 100.0)
}

/// Steps into every palette row that opens a submenu and names each option it draws, as
/// `<row>><option>`; empty while the palette is closed or a submenu never opened.
fn palette_submenus(runtime: &mut Runtime<App>, scenario: UiParityScenarioId) -> Vec<String> {
    if scenario != UiParityScenarioId::CommandPalette || runtime.state.overlay != Overlay::Palette {
        return Vec::new();
    }
    let mut found = Vec::new();
    for item in runtime.state.palette_items.clone() {
        if !item.opens_submenu() {
            continue;
        }
        let row = item.key.clone();
        runtime.update(move |app, tx| app.run_palette_action(&item.action, tx));
        for _ in 0..20 {
            runtime.frame(1.0 / 60.0);
        }
        // Only a submenu whose Back arrow is up really opened.
        if runtime.presented("palette/back").is_none() {
            continue;
        }
        for option in &runtime.state.palette_items {
            if runtime
                .presented(&format!("palette/{}", option.key))
                .is_some()
            {
                found.push(format!("{row}>{}", option.key));
            }
        }
        runtime.update(|app, _| {
            app.palette_back();
        });
        for _ in 0..20 {
            runtime.frame(1.0 / 60.0);
        }
    }
    found
}

/// Lays `scenario` out headless in `appearance` and measures it.
fn snapshot(
    scenario: UiParityScenarioId,
    appearance: UiParityAppearance,
    fixtures: &Fixtures,
) -> Result<UiParitySnapshot, UiError> {
    let store = fixtures.store(scenario)?;
    let mut runtime = parity_app()
        .init(window(scenario, store, fixtures)?)
        .headless_runtime(points(SIZE), Env::new(appearance.is_dark(), 2.0));
    for _ in 0..90 {
        runtime.frame(1.0 / 60.0);
    }
    if scenario == UiParityScenarioId::CommandPalette {
        runtime.key(KeyEvent {
            key: Key::Up,
            mods: Mods::default(),
        });
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
    }
    if let Some((_, key)) = hovered(scenario)
        && let Some(([x, y, width, height], _)) = runtime.presented(key)
    {
        runtime.pointer_move(x + width / 2.0, y + height / 2.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
    }
    let elements = runtime.elements();
    let mut rects = BTreeMap::new();
    let mut visible_texts = Vec::new();
    let mut texts_seen = HashSet::new();
    let mut runs = Vec::new();
    for (index, element) in elements
        .iter()
        .enumerate()
        .filter(|(_, element)| shown(element))
    {
        if let Some(key) = &element.key {
            rects
                .entry(key.clone())
                .or_insert_with(|| round(element.rect));
        }
        let Some(text) = element
            .text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        else {
            continue;
        };
        let code = within(&elements, index, |element| element.role == "code").is_some();
        runs.push((text.to_owned(), code));
        if texts_seen.insert(text.to_owned()) {
            visible_texts.push(text.to_owned());
        }
    }
    let leaks = forbidden_leaks(
        runs.iter()
            .map(|(text, code)| TextRun { text, code: *code }),
    );
    let mut metrics = metrics(&runtime, scenario, &elements, leaks);
    let audit_problems = audit(&runtime, scenario);
    // Last: stepping through the submenus moves the scene every other measure reads.
    metrics.palette_submenus = palette_submenus(&mut runtime, scenario);
    Ok(UiParitySnapshot {
        scenario,
        appearance,
        viewport: [SIZE.0, SIZE.1],
        rects,
        visible_texts,
        audit_problems,
        metrics,
    })
}

/// Renders `scenario` in `appearance` to `png` with Rune's real renderer.
fn render(
    scenario: UiParityScenarioId,
    appearance: UiParityAppearance,
    fixtures: &Fixtures,
    png: &Path,
) -> Result<(), UiError> {
    let state = window(scenario, fixtures.store(scenario)?, fixtures)?;
    let mut argv = vec![
        "--snap".to_owned(),
        png.display().to_string(),
        "--size".to_owned(),
        format!("{}x{}", SIZE.0, SIZE.1),
        "--scale".to_owned(),
        "2".to_owned(),
        "--theme".to_owned(),
        appearance.slug().to_owned(),
        "--settle".to_owned(),
    ];
    if let Some((scene, _)) = hovered(scenario) {
        argv.extend(["--scene".to_owned(), scene.to_owned()]);
    }
    let script = if scenario == UiParityScenarioId::CommandPalette {
        let script = tempfile::NamedTempFile::new()
            .and_then(|mut file| {
                std::io::Write::write_all(&mut file, PALETTE_UP.as_bytes())?;
                Ok(file)
            })
            .map_err(|error| UiError::Render(format!("the palette script: {error}")))?;
        argv.extend([
            "--script".to_owned(),
            script.path().display().to_string(),
            "--at".to_owned(),
            "0.6".to_owned(),
        ]);
        Some(script)
    } else {
        None
    };
    let rendered = parity_app()
        .init(state)
        .args(argv)
        .try_run()
        .map_err(UiError::Render);
    drop(script);
    rendered
}

/// The dogfooding scenarios' store (the Horizon thread [`HORIZON`] with its 28 linked pull
/// requests and three previous agents, `h2`, `h3`), for the behaviour parity tests.
///
/// # Errors
/// When a golden sample is missing or no longer decodes.
pub fn dogfood_store() -> Result<StoreHandle, UiError> {
    Fixtures::load()?.store(UiParityScenarioId::ChatDetailsLinkedPrs)
}

/// Lands the Horizon thread's side chat `thread_id` in `store` as the server delivers a fork:
/// its shell (hidden from every list) and its projection, for the behaviour parity tests.
///
/// # Errors
/// When a golden sample is missing or no longer decodes.
pub fn land_side_chat(store: &StoreHandle, thread_id: &str) -> Result<(), UiError> {
    let fixtures = Fixtures::load()?;
    let update = ShellStreamItem::decode(&json!({
        "kind": "thread.updated", "sequence": 4, "location": "active",
        "thread": fixtures.side_chat_thread(thread_id),
    }))?;
    let projection = serde_json::from_value(fixtures.side_chat_projection(thread_id))
        .map_err(seed_error("the side chat's projection"))?;
    store.update(|state| {
        state.apply_shell_item(update);
        state.set_projection(projection);
    });
    Ok(())
}

/// The PNGs the dogfooding composer scenario pastes: the four collage screens, the project
/// badge, then the first screen again.
///
/// # Errors
/// When a fixture image fails to encode.
pub fn dogfood_pastes() -> Result<Vec<Arc<[u8]>>, UiError> {
    let mut pngs: Vec<Arc<[u8]>> = SCREENS
        .iter()
        .map(|screen| screen_png(screen).map(Arc::from))
        .collect::<Result<_, _>>()?;
    pngs.push(badge_png().map(Arc::from)?);
    pngs.push(Arc::clone(&pngs[0]));
    Ok(pngs)
}

/// Renders every scenario in both appearances into `out_dir`; the files written, in order.
pub fn export_ui_parity(out_dir: &Path) -> Result<Vec<PathBuf>, UiError> {
    std::fs::create_dir_all(out_dir).map_err(|error| UiError::Render(error.to_string()))?;
    crate::app::pin_clock(NOW);
    let fixtures = Fixtures::load()?;
    let mut written = Vec::new();
    for scenario in UiParityScenarioId::ALL {
        for appearance in UiParityAppearance::ALL {
            let snapshot = snapshot(scenario, appearance, &fixtures)?;
            let png = out_dir.join(snapshot.png_file_name());
            render(scenario, appearance, &fixtures, &png)?;
            let json = out_dir.join(snapshot.snapshot_file_name());
            let text = snapshot
                .to_json_pretty()
                .map_err(|error| UiError::Render(error.to_string()))?;
            std::fs::write(&json, text + "\n")
                .map_err(|error| UiError::Render(format!("{}: {error}", json.display())))?;
            written.push(png);
            written.push(json);
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One generated fixture, checked: a PNG, decodable as a clipboard image, byte-identical on a
    /// second call, small, and of the size its name gives.
    fn check(
        make: impl Fn() -> Result<Vec<u8>, UiError>,
        size: (u32, u32),
        label: &str,
    ) -> Vec<u8> {
        let bytes = make().expect("the fixture encodes");
        assert!(
            bytes.starts_with(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']),
            "{label} is no PNG"
        );
        assert!(
            rune::ClipboardImage::from_png(bytes.clone()).is_some(),
            "{label} does not decode"
        );
        assert!(bytes.len() < 64 * 1024, "{label} is {} bytes", bytes.len());
        let header =
            |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
        assert_eq!((header(16), header(20)), size, "{label} has the wrong size");
        assert_eq!(
            bytes,
            make().expect("the fixture encodes again"),
            "{label} moved"
        );
        bytes
    }

    #[test]
    fn fixtures_are_stable_distinct_pngs() {
        check(badge_png, (32, 32), "the project badge");
        let screens: Vec<Vec<u8>> = SCREENS
            .iter()
            .map(|screen| check(|| screen_png(screen), (192, 120), screen.id))
            .collect();
        for (index, screen) in screens.iter().enumerate() {
            for other in &screens[index + 1..] {
                assert_ne!(screen, other, "two screens drew the same bytes");
            }
        }
    }
}
