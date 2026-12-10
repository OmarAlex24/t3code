//! Behaviour parity with Nightly (`apps/web`) on the workflows dogfooding caught drifting: each
//! test drives the real shell headless (clicks, typing, `⌘V`, pointer moves) over the Horizon
//! fixture the UI parity export renders (`headless::parity::dogfood_store`), and checks what the
//! web client does in the same place.

use std::sync::Arc;

use rune::{ClipboardContent, ClipboardImage, Env, Key, KeyEvent, Mods, Runtime};
use serde_json::{Value, json};
use t3_client_runtime::commands::DispatchMode;
use t3_client_runtime::project_files::FilePreview;
use t3_client_runtime::utility_rpc::{Fetched, UtilityRequest};
use t3_client_runtime::view_model::RowStatus;
use t3_ui_rune::app::{App, Link, Overlay, Surface, UiCommand};
use t3_ui_rune::headless::parity::{
    HORIZON, HORIZON_BRANCH, HORIZON_CURRENT_PR, HORIZON_FILE, HORIZON_PR_COUNT, HORIZON_WORKTREE,
    NOW, dogfood_pastes, dogfood_store, horizon_file, horizon_listing, land_side_chat,
};
use t3_ui_rune::view::settings::SettingsSection;
use tokio::sync::mpsc;

type Commands = mpsc::UnboundedReceiver<UiCommand>;

fn shell(size: (f32, f32)) -> (Runtime<App>, Commands) {
    let (commands, received) = mpsc::unbounded_channel();
    let link = Link {
        commands,
        waker: Arc::default(),
        favicons: None,
        attachment_images: None,
    };
    let store = dogfood_store().expect("the dogfood fixture loads");
    let mut runtime = t3_ui_rune::app()
        .init(move || App::new(store, Some(link), NOW))
        .headless_runtime(size, Env::new(true, 2.0));
    runtime.frame(0.0);
    (runtime, received)
}

fn frames(runtime: &mut Runtime<App>, count: usize) {
    for _ in 0..count {
        runtime.frame(1.0 / 60.0);
    }
}

fn settle(runtime: &mut Runtime<App>) {
    frames(runtime, 60);
}

fn rect(runtime: &Runtime<App>, key: &str) -> [f32; 4] {
    runtime
        .presented(key)
        .unwrap_or_else(|| panic!("{key} is on screen"))
        .0
}

fn shown_texts(runtime: &Runtime<App>) -> Vec<String> {
    runtime
        .elements()
        .into_iter()
        .filter(|element| element.opacity > 0.01 && !element.exiting)
        .filter_map(|element| element.text)
        .collect()
}

fn shows(runtime: &Runtime<App>, wanted: &str) -> bool {
    shown_texts(runtime).iter().any(|text| text == wanted)
}

fn drain(commands: &mut Commands) -> Vec<UiCommand> {
    std::iter::from_fn(|| commands.try_recv().ok()).collect()
}

fn press(runtime: &mut Runtime<App>, key: Key, mods: Mods) {
    runtime.key(KeyEvent { key, mods });
    runtime.frame(1.0 / 60.0);
}

fn type_text(runtime: &mut Runtime<App>, text: &str) {
    for glyph in text.chars() {
        press(runtime, Key::Text(glyph.to_string()), Mods::default());
    }
}

/// The primary modifier as each platform reports it: ⌘ alone on macOS, Ctrl sets both elsewhere.
fn primary(mac: bool) -> Mods {
    Mods {
        cmd: true,
        ctrl: !mac,
        ..Mods::default()
    }
}

/// `⌘V` into the focused composer with `png` on the clipboard: the real paste path.
fn paste(
    runtime: &mut Runtime<App>,
    clipboard: &rune::clipboard::MemoryClipboard,
    png: &Arc<[u8]>,
) {
    let image = ClipboardImage::from_png(Arc::clone(png)).expect("a PNG");
    clipboard.set_content(ClipboardContent::new("").with_image(image));
    let mods = primary(runtime.state.mac);
    press(runtime, Key::Command('v'), mods);
}

fn open_horizon(runtime: &mut Runtime<App>) {
    runtime.click(&format!("thread/{HORIZON}"));
    settle(runtime);
}

// ── Per-thread composer drafts (`composerDraftStore.ts`: `draftsByThreadKey`) ─────────────────

#[test]
fn each_thread_keeps_its_own_draft_and_sending_clears_only_that_one() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    let clipboard = rune::clipboard::memory();
    runtime.use_clipboard(&clipboard);
    let pngs = dogfood_pastes().expect("the fixture images");
    open_horizon(&mut runtime);
    runtime.click("composer/editor");
    type_text(&mut runtime, "Pendiente A ");
    paste(&mut runtime, &clipboard, &pngs[0]);
    settle(&mut runtime);
    let state = &runtime.state;
    assert_eq!(state.attachments.images.len(), 1, "the paste attached");
    assert_eq!(
        state.draft.pills().count(),
        1,
        "and named it inline after the words"
    );
    assert!(runtime.presented("composer/attachments").is_some());

    runtime.click("thread/h2");
    settle(&mut runtime);
    assert!(
        runtime.state.draft.text.is_empty() && runtime.state.attachments.is_empty(),
        "Thread B opens on its own empty composer, not Thread A's text and image"
    );
    assert!(runtime.presented("composer/attachments").is_none());
    runtime.click("composer/editor");
    type_text(&mut runtime, "Pendiente B");

    open_horizon(&mut runtime);
    let state = &runtime.state;
    assert!(
        state.draft.text.starts_with("Pendiente A "),
        "Thread A's words come back: {:?}",
        state.draft.text
    );
    assert_eq!(state.draft.pills().count(), 1, "with its inline image chip");
    assert_eq!(state.attachments.images.len(), 1, "and its attachment");
    assert!(runtime.presented("composer/attachments").is_some());

    runtime.update(|app, _| app.navigate_history(true));
    settle(&mut runtime);
    assert_eq!(runtime.state.ui.selected_thread.as_deref(), Some("h2"));
    assert_eq!(
        runtime.state.draft.text, "Pendiente B",
        "Back restores B's draft too"
    );
    runtime.update(|app, _| app.navigate_history(false));
    settle(&mut runtime);
    assert_eq!(runtime.state.ui.selected_thread.as_deref(), Some(HORIZON));

    drain(&mut commands);
    runtime.click("composer/send");
    settle(&mut runtime);
    let sent = drain(&mut commands);
    assert!(
        sent.iter().any(|sent| matches!(
            sent,
            UiCommand::Send { thread_id, text, images, .. }
                if thread_id == HORIZON && text.starts_with("Pendiente A") && images.len() == 1
        )),
        "the send carries A's text and image: {sent:?}"
    );
    assert!(runtime.state.draft.text.is_empty() && runtime.state.attachments.is_empty());
    assert!(!runtime.state.composer_drafts.contains_key(HORIZON));
    assert_eq!(
        runtime.state.composer_drafts["h2"].draft.text, "Pendiente B",
        "sending A leaves B's draft alone"
    );
    runtime.click("thread/h2");
    settle(&mut runtime);
    assert_eq!(runtime.state.draft.text, "Pendiente B");
}

// ── Sidebar hover card (`SidebarThreadTooltip` in `ThreadHoverCard`) ──────────────────────────

fn hover(runtime: &mut Runtime<App>, key: &str) {
    let [x, y, width, height] = rect(runtime, key);
    runtime.pointer_move(x + width / 2.0, y + height / 2.0);
}

#[test]
fn a_rested_row_opens_its_hover_card_beside_the_sidebar_and_it_glides_between_rows() {
    let (mut runtime, _) = shell((1440.0, 900.0));
    settle(&mut runtime);
    hover(&mut runtime, &format!("thread/{HORIZON}"));
    frames(&mut runtime, 18);
    assert!(
        runtime.presented("sidebar/hover-card").is_none(),
        "a pass shorter than the 600 ms delay opens nothing"
    );
    frames(&mut runtime, 42);
    let card = rect(&runtime, "sidebar/hover-card");
    let sidebar = rect(&runtime, "sidebar");
    let row = rect(&runtime, &format!("thread/{HORIZON}"));
    assert!(
        (card[0] - (row[0] + row[2] + 4.0)).abs() < 0.5
            && card[0] + card[2] > sidebar[0] + sidebar[2] + 200.0,
        "`side=right sideOffset=4` off the row, out over the workspace: {card:?} {row:?}"
    );
    assert!((card[1] - row[1]).abs() < 0.5, "aligned with the row's top");
    assert!(card[2] <= 320.5, "at most max-w-80");
    for wanted in [
        "OmarAlex24/horizon-stack",
        "Omar's MacBook Pro",
        HORIZON_BRANCH,
        "t3-fb741968-estacion-pendientes",
        "4 Neon",
        "stack · 3",
        "+20 more",
    ] {
        assert!(shows(&runtime, wanted), "the card shows {wanted}");
    }
    assert!(shows(&runtime, &format!("#{HORIZON_CURRENT_PR}")));
    let lines = runtime
        .elements()
        .into_iter()
        .filter(|element| {
            element.key.as_deref().is_some_and(|key| {
                key.strip_prefix("sidebar/hover-card/pr/")
                    .is_some_and(|rest| !rest.contains('/'))
            })
        })
        .count();
    assert_eq!(lines, 8, "LINKED_ITEMS_PREVIEW_LIMIT lines, then +20 more");

    // Moving down to the next row while the card shows glides it there instead of reopening.
    hover(&mut runtime, "thread/h3");
    runtime.frame(1.0 / 60.0);
    let target = rect(&runtime, "thread/h3")[1];
    let mut ys = Vec::new();
    for _ in 0..30 {
        runtime.frame(1.0 / 60.0);
        ys.push(rect(&runtime, "sidebar/hover-card")[1]);
    }
    assert!(
        ys.windows(2).all(|pair| pair[1] >= pair[0] - 0.01),
        "it slides one way, never back: {ys:?}"
    );
    assert!(
        ys[0] < target - 1.0,
        "the first frames are on the way, not a snap: {ys:?}"
    );
    assert!(
        (ys[ys.len() - 1] - target).abs() < 0.5,
        "and it lands on the row: {ys:?} → {target}"
    );
    assert!(shows(&runtime, "Migrar los tableros de métricas a Grafana"));

    // Leaving the list closes it.
    runtime.pointer_move(900.0, 450.0);
    frames(&mut runtime, 20);
    assert!(runtime.presented("sidebar/hover-card").is_none());
}

#[test]
fn the_hover_card_stays_inside_a_short_window() {
    let (mut runtime, _) = shell((1440.0, 560.0));
    settle(&mut runtime);
    hover(&mut runtime, &format!("thread/{HORIZON}"));
    frames(&mut runtime, 60);
    let card = rect(&runtime, "sidebar/hover-card");
    assert!(
        card[1] >= 7.5 && card[1] + card[3] <= 560.0 - 7.5,
        "clamped 8 points inside the window: {card:?}"
    );
}

#[test]
fn opening_a_row_closes_its_hover_card() {
    let (mut runtime, _) = shell((1440.0, 900.0));
    settle(&mut runtime);
    hover(&mut runtime, "thread/h3");
    frames(&mut runtime, 60);
    assert!(runtime.presented("sidebar/hover-card").is_some());
    runtime.click("thread/h3");
    frames(&mut runtime, 20);
    assert!(runtime.presented("sidebar/hover-card").is_none());
}

// ── The right split pane (`RightPanelTabs`, `RightPanelEmptyState`) ───────────────────────────

const LAUNCHER: [(&str, &str); 9] = [
    ("Browser", "B"),
    ("Terminal", "T"),
    ("Files", "F"),
    ("Diff", "D"),
    ("Pull request", "P"),
    ("Linked items", "L"),
    ("Device", "M"),
    ("Subagents", "A"),
    ("Side chat", "S"),
];

#[test]
fn the_third_topbar_control_opens_the_split_pane_beside_the_chat() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    open_horizon(&mut runtime);
    let chat_before = rect(&runtime, "composer");
    runtime.click("header/git");
    settle(&mut runtime);
    assert_eq!(runtime.state.panel, None, "no full-screen Source control");
    let pane = rect(&runtime, "surfaces");
    let chat = rect(&runtime, "workspace");
    assert!(
        (pane[2] - 540.0).abs() < 0.5 && (chat[0] + chat[2] - pane[0]).abs() < 0.5,
        "540 points beside the chat: {chat:?} {pane:?}"
    );
    assert!(
        runtime.presented("composer").is_some() && rect(&runtime, "composer")[2] <= chat_before[2],
        "the chat stays, narrower"
    );
    assert!(shows(&runtime, "Open a surface"));
    let mut last_y = 0.0;
    for (label, letter) in LAUNCHER {
        let surface = Surface::ALL
            .into_iter()
            .find(|surface| surface.label() == label)
            .expect("a surface");
        assert_eq!(surface.shortcut().to_string(), letter);
        let row = rect(&runtime, &format!("surfaces/launch/{}", surface.id()));
        assert!(row[1] > last_y, "{label} in Nightly's order");
        last_y = row[1];
        assert!(
            shows(&runtime, label) && shows(&runtime, letter),
            "{label} ({letter})"
        );
    }

    drain(&mut commands);
    runtime.click("surfaces/launch/diff");
    settle(&mut runtime);
    assert_eq!(runtime.state.right_panel.active, Some(Surface::Diff));
    assert!(runtime.presented("surfaces/content/diff").is_some());
    assert!(runtime.presented("surfaces/tab/diff").is_some());
    assert!(
        drain(&mut commands)
            .iter()
            .any(|sent| matches!(sent, UiCommand::LoadGit { .. })),
        "the Diff surface loads the checkout's git"
    );

    runtime.click("surfaces/add");
    settle(&mut runtime);
    assert!(
        shows(&runtime, "Open a surface"),
        "`+` offers another surface"
    );
    runtime.click("surfaces/launch/pull-request");
    settle(&mut runtime);
    assert!(runtime.presented("surfaces/pull-request").is_some());
    assert!(shows(&runtime, &format!("#{HORIZON_CURRENT_PR}")));

    runtime.click("surfaces/add");
    settle(&mut runtime);
    runtime.click("surfaces/launch/subagents");
    settle(&mut runtime);
    let agents = runtime
        .elements()
        .into_iter()
        .filter(|element| {
            element.key.as_deref().is_some_and(|key| {
                key.starts_with("thread-details/agent/") && key.matches('/').count() == 2
            })
        })
        .count();
    assert_eq!(agents, 3, "the three previous agents");

    runtime.click("surfaces/tab/subagents/close");
    settle(&mut runtime);
    assert_eq!(
        runtime.state.right_panel.active,
        Some(Surface::PullRequest),
        "closing a tab shows the one before it"
    );
    runtime.click("surfaces/tab/pull-request/close");
    runtime.click("surfaces/tab/diff/close");
    settle(&mut runtime);
    assert!(
        shows(&runtime, "Open a surface"),
        "no tabs left: the launcher"
    );

    runtime.click("header/git");
    settle(&mut runtime);
    assert!(!runtime.state.right_panel.open);
    assert!(runtime.presented("surfaces").is_none());
    assert_eq!(
        rect(&runtime, "composer")[2],
        chat_before[2],
        "the chat takes its room back"
    );
}

#[test]
fn the_launcher_opens_a_surface_by_its_key_when_no_field_has_focus() {
    let (mut runtime, _) = shell((1440.0, 900.0));
    open_horizon(&mut runtime);
    runtime.update(|app, _| app.toggle_right_panel());
    settle(&mut runtime);
    runtime.click("composer/editor");
    type_text(&mut runtime, "p");
    assert_eq!(
        runtime.state.right_panel.active, None,
        "a letter typed in the composer stays text"
    );
    assert_eq!(runtime.state.draft.text, "p");
    runtime.update(|app, tx| {
        app.draft = rune::TextEdit::default();
        tx.blur();
    });
    press(&mut runtime, Key::Text("l".into()), Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.right_panel.active, Some(Surface::LinkedItems));
    let lines = runtime
        .elements()
        .into_iter()
        .filter(|element| {
            element
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("surfaces/pr/"))
        })
        .count();
    assert_eq!(u64::try_from(lines).ok(), Some(HORIZON_PR_COUNT));
}

// ── The details card (`ThreadDetailsPanel`) ───────────────────────────────────────────────────

#[test]
fn the_details_card_lists_linked_prs_lineage_and_the_script_empty_state() {
    let (mut runtime, _) = shell((1440.0, 900.0));
    open_horizon(&mut runtime);
    assert!(runtime.presented("thread-details/inline").is_some());
    assert!(
        shows(&runtime, "Add project script"),
        "no scripts: `+ Add project script`"
    );
    assert!(!shows(&runtime, "Actions"));
    let branch = rect(&runtime, "thread-details/branch");
    let current = rect(&runtime, &format!("thread-details/pr/{HORIZON_CURRENT_PR}"));
    assert!(
        current[1] >= branch[1] + branch[3] - 0.5,
        "the PR sits under the branch"
    );
    assert!(shows(&runtime, &format!("#{HORIZON_CURRENT_PR}")));
    assert!(shows(&runtime, "Show 27 more"));
    assert!(
        shows(&runtime, "Lineage"),
        "the heading shows with no agent running"
    );
    assert!(shows(&runtime, "Previous agents") && shows(&runtime, "3"));

    runtime.click("thread-details/pr-more");
    settle(&mut runtime);
    assert!(shows(&runtime, "Show less"));
    let rows = runtime
        .elements()
        .into_iter()
        .filter(|element| {
            element.key.as_deref().is_some_and(|key| {
                key.strip_prefix("thread-details/pr/")
                    .is_some_and(|rest| !rest.contains('/'))
            })
        })
        .count();
    assert_eq!(u64::try_from(rows).ok(), Some(HORIZON_PR_COUNT));
    runtime.update(|_, tx| tx.scroll_into_view("thread-details/pr-more"));
    settle(&mut runtime);
    runtime.click("thread-details/pr-more");
    settle(&mut runtime);
    assert!(shows(&runtime, "Show 27 more"));

    runtime.click(&format!("thread-details/pr/{HORIZON_CURRENT_PR}"));
    assert_eq!(
        runtime.take_url_requests(),
        [format!(
            "https://github.com/OmarAlex24/horizon-stack/pull/{HORIZON_CURRENT_PR}"
        )],
        "a PR row opens the pull request"
    );

    runtime.click("thread-details/changes");
    settle(&mut runtime);
    assert_eq!(
        runtime.state.right_panel.active,
        Some(Surface::Diff),
        "Changes opens the Diff surface beside the chat"
    );
    assert_eq!(runtime.state.panel, None);
    runtime.click("header/git");
    settle(&mut runtime);
    runtime.update(|_, tx| tx.scroll_into_view("thread-details/lineage-panel"));
    settle(&mut runtime);
    runtime.click("thread-details/lineage-panel");
    settle(&mut runtime);
    assert_eq!(
        runtime.state.right_panel.active,
        Some(Surface::Subagents),
        "the Lineage heading's panel button opens the Subagents surface"
    );
}

// ── Composer image strip (`ComposerAttachmentMediaRow`) ───────────────────────────────────────

fn thumbnails(runtime: &Runtime<App>) -> Vec<[f32; 4]> {
    let mut thumbnails: Vec<[f32; 4]> = runtime
        .elements()
        .into_iter()
        .filter(|element| {
            element
                .key
                .as_deref()
                .and_then(|key| key.strip_prefix("composer/attachment/"))
                .is_some_and(|rest| !rest.contains('/'))
        })
        .map(|element| element.rect)
        .collect();
    thumbnails.sort_by(|a, b| a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0])));
    thumbnails
}

#[test]
fn a_first_paste_lands_at_once_and_six_images_never_clip_the_first() {
    let (mut runtime, _) = shell((1440.0, 900.0));
    let clipboard = rune::clipboard::memory();
    runtime.use_clipboard(&clipboard);
    let pngs = dogfood_pastes().expect("the fixture images");
    open_horizon(&mut runtime);
    runtime.click("composer/editor");
    paste(&mut runtime, &clipboard, &pngs[0]);
    // The image lands with the clipboard read, a frame after the keystroke.
    runtime.frame(1.0 / 60.0);
    // Every frame from the paste on: the strip sits whole above the draft, never over it.
    for frame in 0..12 {
        let strip = rect(&runtime, "composer/attachments");
        let editor = rect(&runtime, "composer/editor");
        let card = rect(&runtime, "composer");
        assert!(
            strip[1] + strip[3] <= editor[1] + 0.5 && strip[1] >= card[1] - 0.5,
            "frame {frame}: the strip {strip:?} stays inside the card {card:?} above the draft {editor:?}"
        );
        runtime.frame(1.0 / 60.0);
    }
    let strip = rect(&runtime, "composer/attachments");
    let first = thumbnails(&runtime)[0];
    assert!(
        (first[0] - (strip[0] + 16.0)).abs() < 0.5 && first.iter().all(|value| *value >= 0.0),
        "px-4 into the strip: {first:?} in {strip:?}"
    );

    for png in &pngs[1..] {
        paste(&mut runtime, &clipboard, png);
    }
    settle(&mut runtime);
    let strip = rect(&runtime, "composer/attachments");
    let tiles = thumbnails(&runtime);
    assert_eq!(tiles.len(), 6);
    assert!(
        tiles[0][0] >= strip[0] && (tiles[0][0] - (strip[0] + 16.0)).abs() < 0.5,
        "the first thumbnail is never clipped: {:?} in {strip:?}",
        tiles[0]
    );
    for pair in tiles.windows(2) {
        assert!(
            (pair[1][0] - pair[0][0] - 72.0).abs() < 0.5,
            "64-point tiles 8 points apart: {pair:?}"
        );
    }
    for tile in &tiles {
        assert!(
            tile[0] >= strip[0] && tile[0] + tile[2] <= strip[0] + strip[2] + 0.5,
            "{tile:?} inside {strip:?}"
        );
        assert!((tile[2] - 64.0).abs() < 0.5 && (tile[3] - 64.0).abs() < 0.5);
    }
    let first_key = runtime.state.attachments.images[0].key;
    let remove = rect(&runtime, &format!("composer/attachment/{first_key}/remove"));
    assert!(
        remove[0] >= tiles[0][0] && remove[0] + remove[2] <= tiles[0][0] + tiles[0][2],
        "its × sits on the tile"
    );
    runtime.click(&format!("composer/attachment/{first_key}/remove"));
    runtime.frame(1.0 / 60.0);
    let tiles = thumbnails(&runtime);
    assert_eq!(tiles.len(), 5);
    assert!(
        (tiles[0][0] - (strip[0] + 16.0)).abs() < 0.5,
        "the next one takes the first place at once: {:?}",
        tiles[0]
    );
}

#[test]
fn the_dogfood_fixture_reads_as_nightly_counts_it() {
    let (mut runtime, _) = shell((1440.0, 900.0));
    open_horizon(&mut runtime);
    let sidebar = &runtime.state.vm.sidebar;
    let row = sidebar
        .rows
        .iter()
        .find(|row| row.thread_id == HORIZON)
        .expect("the Horizon row");
    assert_eq!(row.status, RowStatus::Idle);
    assert!(
        sidebar
            .rows
            .iter()
            .all(|row| !row.thread_id.starts_with("hc")),
        "its subagents never list"
    );
}

// ── Files (`FilePreviewPanel` over `FileBrowserPanel`) ────────────────────────────────────────

/// `⌘⌥B` / `Ctrl+Alt+B`: `rightPanel.toggle`.
fn toggle_pane(runtime: &mut Runtime<App>) {
    let mods = Mods {
        alt: true,
        ..primary(runtime.state.mac)
    };
    press(runtime, Key::Command('b'), mods);
    settle(runtime);
}

/// Answers the Files surface's reads as the server would: each listing from the Horizon tree,
/// each file read (`binary` reads as `binary_file`), each search with `matches`; what was asked.
fn answer_files(
    runtime: &mut Runtime<App>,
    commands: &mut Commands,
    binary: Option<&str>,
    matches: &[&str],
) -> Vec<String> {
    let mut asked = Vec::new();
    for command in drain(commands) {
        let UiCommand::Utility(request) = command else {
            continue;
        };
        match request {
            UtilityRequest::ProjectEntries {
                cwd,
                directory_path,
                ticket,
            } => {
                assert_eq!(cwd, HORIZON_WORKTREE, "the thread's worktree is listed");
                asked.push(format!("list:{directory_path}"));
                ticket.answer(Fetched::Ready(horizon_listing(&directory_path)));
            }
            UtilityRequest::ReadProjectFile {
                relative_path,
                ticket,
                ..
            } => {
                asked.push(format!("read:{relative_path}"));
                let preview = if binary == Some(relative_path.as_str()) {
                    FilePreview::Binary
                } else {
                    horizon_file(&relative_path)
                };
                ticket.answer(Fetched::Ready(preview));
            }
            UtilityRequest::SearchProjectFiles { query, ticket, .. } => {
                asked.push(format!("search:{query}"));
                let entries: Vec<Value> = matches
                    .iter()
                    .map(|path| json!({ "path": path, "kind": "file" }))
                    .collect();
                ticket.answer(Fetched::Ready(
                    t3_client_runtime::project_files::decode_project_entries(
                        &json!({ "entries": entries, "truncated": false }),
                    )
                    .expect("entries"),
                ));
            }
            _ => {}
        }
    }
    runtime.update(|app, _| {
        t3_ui_rune::view::workspace::take_utility_answers(app);
    });
    settle(runtime);
    asked
}

#[test]
fn the_files_surface_lists_the_worktree_and_shows_a_highlighted_file_with_line_numbers() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    open_horizon(&mut runtime);
    toggle_pane(&mut runtime);
    assert!(
        runtime.state.right_panel.open,
        "the primary chord opens the pane"
    );
    runtime.update(|_, tx| tx.blur());
    drain(&mut commands);
    press(&mut runtime, Key::Text("f".into()), Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.right_panel.active, Some(Surface::Files));
    assert!(
        shows(&runtime, "Loading files…"),
        "the root listing is on its way"
    );
    assert_eq!(
        answer_files(&mut runtime, &mut commands, None, &[]),
        ["list:"]
    );
    assert!(
        runtime.presented("surfaces/files/explorer").is_some()
            && runtime.presented("surfaces/files/code").is_none(),
        "with no file picked the explorer fills the surface"
    );
    let crates = rect(&runtime, "surfaces/files/row/crates");
    let readme = rect(&runtime, "surfaces/files/row/README.md");
    assert!(crates[1] < readme[1], "folders list first");
    assert!((crates[3] - 24.0).abs() < 0.5, "24-point tree rows");

    for folder in ["crates", "crates/horizon-core", "crates/horizon-core/src"] {
        runtime.click(&format!("surfaces/files/row/{folder}"));
        assert_eq!(
            answer_files(&mut runtime, &mut commands, None, &[]),
            [format!("list:{folder}")],
            "{folder} is listed as it opens"
        );
    }
    runtime.click("surfaces/files/row/crates/horizon-core");
    settle(&mut runtime);
    assert!(
        runtime
            .presented("surfaces/files/row/crates/horizon-core/src")
            .is_none(),
        "closing a folder hides what it holds"
    );
    runtime.click("surfaces/files/row/crates/horizon-core");
    assert!(
        answer_files(&mut runtime, &mut commands, None, &[]).is_empty(),
        "a listed folder opens without asking again"
    );

    runtime.click(&format!("surfaces/files/row/{HORIZON_FILE}"));
    assert_eq!(
        answer_files(&mut runtime, &mut commands, None, &[]),
        [format!("read:{HORIZON_FILE}")]
    );
    let bar = rect(&runtime, "surfaces/files/file-bar");
    let code = rect(&runtime, "surfaces/files/code");
    let explorer = rect(&runtime, "surfaces/files/explorer");
    assert!((bar[3] - 40.0).abs() < 0.5, "the h-10 breadcrumb bar");
    assert!(
        (explorer[2] - 256.0).abs() < 0.5 && (code[0] + code[2] - explorer[0]).abs() < 0.5,
        "the file beside the 256-point explorer: {code:?} {explorer:?}"
    );
    let first = rect(&runtime, "surfaces/files/line/1");
    let third = rect(&runtime, "surfaces/files/line/3");
    assert!((third[1] - first[1] - 40.0).abs() < 0.5, "20-point lines");
    assert!(shows(&runtime, "1") && shows(&runtime, "3"), "line numbers");
    assert!(shows(&runtime, "use std::collections::BTreeMap;"));
    assert!(shows(&runtime, "pending.rs") && shows(&runtime, "horizon-stack"));
    let spans = runtime.state.right_panel.files.spans(true);
    assert!(
        !spans[2].is_empty() && !spans[6].is_empty(),
        "`use` and `pub struct` lines are highlighted"
    );

    runtime.click("surfaces/files/search");
    type_text(&mut runtime, "pend");
    let asked = answer_files(&mut runtime, &mut commands, None, &[HORIZON_FILE]);
    assert_eq!(asked.last().map(String::as_str), Some("search:pend"));
    assert!(
        runtime
            .presented(&format!("surfaces/files/row/{HORIZON_FILE}"))
            .is_some()
            && runtime.presented("surfaces/files/row/README.md").is_none(),
        "the filter shows its matches under their folders"
    );
    runtime.update(|app, tx| {
        app.right_panel.files.filter = rune::TextEdit::default();
        tx.blur();
    });
    runtime.update(|app, _| t3_ui_rune::view::files_surface::filter_edited(app));
    settle(&mut runtime);
    assert!(runtime.presented("surfaces/files/row/README.md").is_some());

    runtime.click("surfaces/files/row/Cargo.lock");
    answer_files(&mut runtime, &mut commands, Some("Cargo.lock"), &[]);
    assert!(shows(
        &runtime,
        "The file is binary and cannot be displayed as text."
    ));
}

// ── Side chat (`SideThreadPane`, `useSideChat`) ───────────────────────────────────────────────

/// Picks Side chat in the launcher; the side chat it forks from the Horizon thread.
fn launch_side_chat(runtime: &mut Runtime<App>, commands: &mut Commands) -> String {
    drain(commands);
    runtime.click("surfaces/launch/side-chat");
    settle(runtime);
    let sent = drain(commands);
    let Some((source, target)) = sent.iter().find_map(|command| match command {
        UiCommand::ForkSideChat {
            source_thread_id,
            target_thread_id,
        } => Some((source_thread_id.clone(), target_thread_id.clone())),
        _ => None,
    }) else {
        panic!("the launcher forks a side chat: {sent:?}");
    };
    assert_eq!(source, HORIZON);
    assert!(
        sent.contains(&UiCommand::WatchSideChat {
            thread_id: Some(target.clone())
        }),
        "its projection is kept loaded"
    );
    target
}

#[test]
fn a_side_chat_forks_beside_the_thread_and_never_touches_its_draft() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    open_horizon(&mut runtime);
    runtime.click("composer/editor");
    type_text(&mut runtime, "Pendiente principal");
    toggle_pane(&mut runtime);
    let target = launch_side_chat(&mut runtime, &mut commands);
    assert!(shows(&runtime, "Starting side chat…"));

    land_side_chat(&runtime.state.store, &target).expect("the side chat lands");
    runtime.update(|app, _| app.refresh());
    settle(&mut runtime);
    assert!(shows(
        &runtime,
        "¿Quién es dueño de la migración de Linear?"
    ));
    assert!(runtime.presented("surfaces/side-chat/header").is_some());
    assert!(
        runtime
            .state
            .vm
            .sidebar
            .rows
            .iter()
            .all(|row| row.thread_id != target),
        "a side chat never lists in the sidebar"
    );

    runtime.click("surfaces/side-chat/editor");
    type_text(&mut runtime, "¿Y Grafana?");
    let side = runtime
        .state
        .right_panel
        .side_chat
        .as_ref()
        .expect("a side chat");
    assert_eq!(side.draft.text, "¿Y Grafana?");
    assert_eq!(
        runtime.state.draft.text, "Pendiente principal",
        "the thread's own draft is untouched"
    );
    drain(&mut commands);
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    let sent = drain(&mut commands);
    assert!(
        sent.iter().any(
            |command| matches!(command, UiCommand::Send { thread_id, text, mode, .. }
            if *thread_id == target && text == "¿Y Grafana?" && *mode == DispatchMode::Auto)
        ),
        "the side question goes to the side chat: {sent:?}"
    );
    assert!(
        !sent.iter().any(
            |command| matches!(command, UiCommand::Send { thread_id, .. } if thread_id == HORIZON)
        ),
        "nothing is sent on the thread"
    );
    assert!(
        runtime
            .state
            .right_panel
            .side_chat
            .as_ref()
            .is_some_and(|side| side.draft.text.is_empty())
    );
    assert_eq!(runtime.state.draft.text, "Pendiente principal");

    runtime.click("thread/h2");
    settle(&mut runtime);
    assert!(runtime.state.right_panel.side_chat.is_none());
    open_horizon(&mut runtime);
    assert_eq!(
        runtime
            .state
            .right_panel
            .side_chat
            .as_ref()
            .map(|side| side.thread_id.as_str()),
        Some(target.as_str()),
        "the thread's side chat comes back with it"
    );
    assert!(shows(
        &runtime,
        "¿Quién es dueño de la migración de Linear?"
    ));
}

// ── Per-thread split pane (`useRightPanelStore`'s `byThreadKey`) ──────────────────────────────

#[test]
fn each_thread_restores_its_own_split_pane() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    open_horizon(&mut runtime);
    toggle_pane(&mut runtime);
    runtime.click("surfaces/launch/diff");
    settle(&mut runtime);
    runtime.click("surfaces/add");
    settle(&mut runtime);
    drain(&mut commands);
    runtime.click("surfaces/launch/files");
    answer_files(&mut runtime, &mut commands, None, &[]);
    runtime.click("surfaces/files/row/crates");
    answer_files(&mut runtime, &mut commands, None, &[]);
    runtime.click("surfaces/files/row/README.md");
    answer_files(&mut runtime, &mut commands, None, &[]);
    assert_eq!(
        runtime.state.right_panel.tabs,
        [Surface::Diff, Surface::Files]
    );

    runtime.click("thread/h2");
    settle(&mut runtime);
    assert!(
        !runtime.state.right_panel.open && runtime.presented("surfaces").is_none(),
        "Thread B opens with its own closed pane"
    );
    toggle_pane(&mut runtime);
    runtime.click("surfaces/launch/pull-request");
    settle(&mut runtime);
    assert_eq!(runtime.state.right_panel.tabs, [Surface::PullRequest]);

    drain(&mut commands);
    open_horizon(&mut runtime);
    let panel = &runtime.state.right_panel;
    assert!(panel.open, "Thread A's pane is open again");
    assert_eq!(panel.tabs, [Surface::Diff, Surface::Files]);
    assert_eq!(panel.active, Some(Surface::Files));
    assert!(panel.files.tree.expanded.contains("crates"));
    assert_eq!(panel.files.selected.as_deref(), Some("README.md"));
    assert!(
        runtime
            .presented("surfaces/files/row/crates/horizon-core")
            .is_some(),
        "its tree is open where it was"
    );
    assert!(
        !drain(&mut commands).iter().any(|command| matches!(
            command,
            UiCommand::Utility(UtilityRequest::ProjectEntries { .. })
        )),
        "nothing is listed again"
    );

    runtime.click("thread/h2");
    settle(&mut runtime);
    assert_eq!(runtime.state.right_panel.tabs, [Surface::PullRequest]);
    assert_eq!(runtime.state.right_panel.active, Some(Surface::PullRequest));
    toggle_pane(&mut runtime);
    assert!(!runtime.state.right_panel.open);
    open_horizon(&mut runtime);
    assert!(
        runtime.state.right_panel.open,
        "closing B's pane leaves A's as it was"
    );
}

// ── Settings → Secrets (`SecretsSettingsPanel`) ───────────────────────────────────────────────

/// Turns the server's secret providers on with two 1Password accounts.
fn enable_secrets(runtime: &mut Runtime<App>) {
    runtime.update(|app, _| {
        app.store.update(|state| {
            let mut config = serde_json::to_value(state.config().expect("a config")).expect("json");
            config["featureFlags"] = json!({ "secretProviders": true });
            config["secretProviderSettings"] = json!(true);
            config["settings"]["secretProviders"] = json!({
                "personal": { "kind": "one_password", "label": "Personal",
                              "config": { "account": "my.1password.com" } },
            });
            state.set_config(serde_json::from_value(config).expect("a config"));
        });
        app.refresh();
    });
    settle(runtime);
}

#[test]
fn settings_secrets_shows_with_the_flag_hides_accounts_and_saves_providers() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    open_horizon(&mut runtime);
    let palette = primary(runtime.state.mac);
    press(&mut runtime, Key::Command('k'), palette);
    type_text(&mut runtime, "secrets");
    settle(&mut runtime);
    assert!(
        !runtime
            .state
            .palette_items
            .iter()
            .any(|item| item.key == "settings/secrets"),
        "no Secrets page while the server keeps secret providers off"
    );
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    runtime.update(|app, _| app.close_overlay());

    enable_secrets(&mut runtime);
    press(&mut runtime, Key::Command('k'), palette);
    type_text(&mut runtime, "secrets");
    settle(&mut runtime);
    assert!(
        runtime
            .state
            .palette_items
            .iter()
            .any(|item| item.key == "settings/secrets"),
        "⌘K routes to /settings/secrets"
    );
    runtime.click("palette/settings/secrets");
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::Settings);
    assert_eq!(runtime.state.settings_ui.section, SettingsSection::Secrets);
    assert!(runtime.presented("settings/nav/secrets").is_some());
    assert!(shows(&runtime, "Secret providers") && shows(&runtime, "Personal"));
    assert!(
        !shows(&runtime, "my.1password.com"),
        "the account stays blurred"
    );
    runtime.click("settings/secrets/personal/account");
    settle(&mut runtime);
    assert!(shows(&runtime, "my.1password.com"), "a press reveals it");

    runtime.click("settings/secrets/add");
    settle(&mut runtime);
    assert!(shows(&runtime, "Add a 1Password provider"));
    runtime.click("settings/secrets/dialog/save");
    settle(&mut runtime);
    assert!(shows(&runtime, "Enter a name.") && shows(&runtime, "Enter the 1Password account."));
    runtime.click("settings/secrets/dialog/name");
    type_text(&mut runtime, "Work Vault");
    runtime.click("settings/secrets/dialog/account");
    type_text(&mut runtime, "work.1password.com");
    drain(&mut commands);
    runtime.click("settings/secrets/dialog/save");
    settle(&mut runtime);
    let saved = drain(&mut commands);
    assert!(
        saved.iter().any(
            |command| matches!(command, UiCommand::SaveSettings { patch, .. }
            if patch.get("secretProviders") == Some(&json!({ "work-vault": {
                "kind": "one_password", "label": "Work Vault",
                "config": { "account": "work.1password.com" } } })))
        ),
        "server.updateSettings carries the provider: {saved:?}"
    );
    assert!(shows(&runtime, "Work Vault"), "it lists at once");

    runtime.click("settings/secrets/personal/remove");
    settle(&mut runtime);
    assert!(shows(&runtime, "Remove Personal?"));
    runtime.click("settings/secrets/remove/confirm");
    settle(&mut runtime);
    assert!(
        drain(&mut commands).iter().any(|command| matches!(command,
            UiCommand::SaveSettings { patch, .. }
                if patch.get("secretProviders") == Some(&json!({ "personal": null })))),
        "Remove writes `null` for the provider"
    );
    assert!(!shows(&runtime, "Personal"));
}

// ── `+ Add project script` (`ProjectScriptEditorDialog`) ──────────────────────────────────────

#[test]
fn add_project_script_opens_add_action_and_saves_through_update_settings() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    open_horizon(&mut runtime);
    runtime.click("thread-details/scripts/add");
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::ProjectScript);
    assert!(shows(&runtime, "Add Action") && shows(&runtime, "Save action"));
    drain(&mut commands);
    runtime.click("project-script/save");
    settle(&mut runtime);
    assert!(shows(&runtime, "Name is required."));
    assert!(
        drain(&mut commands).is_empty(),
        "nothing saves without a name"
    );

    runtime.click("project-script/name");
    type_text(&mut runtime, "Pruebas");
    runtime.click("project-script/command");
    type_text(&mut runtime, "cargo test -p horizon-core");
    runtime.click("project-script/icon");
    settle(&mut runtime);
    runtime.click("project-script/icon/test");
    settle(&mut runtime);
    runtime.click("project-script/keybinding");
    let chord = Mods {
        shift: true,
        ..primary(runtime.state.mac)
    };
    press(&mut runtime, Key::Command('t'), chord);
    settle(&mut runtime);
    assert_eq!(
        runtime.state.overlay,
        Overlay::ProjectScript,
        "the chord is captured"
    );
    runtime.click("project-script/run-on-worktree-create");
    settle(&mut runtime);
    runtime.click("project-script/save");
    settle(&mut runtime);

    let sent = drain(&mut commands);
    let overrides = runtime.state.store.read(|state| {
        state
            .config()
            .and_then(|config| config.environment.capabilities.project_settings_overrides)
            == Some(true)
    });
    let script = json!({ "id": "pruebas", "name": "Pruebas",
                         "command": "cargo test -p horizon-core", "icon": "test",
                         "runOnWorktreeCreate": true });
    let expected = if overrides {
        json!({ "projectSettingsOverrides": { "p1": { "defaultProjectScripts": [script] } } })
    } else {
        json!({ "projectScriptOverrides": { "p1": [script] } })
    };
    assert!(
        sent.iter().any(
            |command| matches!(command, UiCommand::SaveSettings { patch, .. }
            if Value::Object(patch.clone()) == expected)
        ),
        "server.updateSettings stores the project's scripts: {sent:?}"
    );
    assert!(
        sent.contains(&UiCommand::SaveKeybinding {
            command: "script.pruebas.run".into(),
            key: "mod+shift+t".into(),
            when: None,
            replace: None,
        }),
        "and its shortcut: {sent:?}"
    );
    assert_eq!(runtime.state.overlay, Overlay::None, "the dialog closes");
    assert!(
        runtime.presented("thread-details/scripts/run").is_some() && shows(&runtime, "Pruebas"),
        "the details card runs the new script at once"
    );
    assert!(!shows(&runtime, "Add project script"));

    runtime.click("thread-details/scripts/menu");
    settle(&mut runtime);
    assert!(
        runtime
            .presented("thread-details/menu/script-add")
            .is_some(),
        "the menu ends with + Add project script"
    );
    runtime.click("thread-details/menu/script/pruebas/edit");
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::ProjectScript);
    assert!(shows(&runtime, "Edit Action") && shows(&runtime, "Save changes"));
    let form = runtime.state.script_form.as_ref().expect("the form");
    assert_eq!(form.script_id.as_deref(), Some("pruebas"));
    assert_eq!(
        (form.name.text.as_str(), form.icon.as_str()),
        ("Pruebas", "test")
    );
    assert!(form.run_on_worktree_create);
}
