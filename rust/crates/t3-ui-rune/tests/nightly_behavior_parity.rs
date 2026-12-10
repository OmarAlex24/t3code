//! Behaviour parity with Nightly (`apps/web`) on the workflows dogfooding caught drifting: each
//! test drives the real shell headless (clicks, typing, `⌘V`, pointer moves) over the Horizon
//! fixture the UI parity export renders (`headless::parity::dogfood_store`), and checks what the
//! web client does in the same place.

use std::sync::Arc;

use rune::{ClipboardContent, ClipboardImage, Env, Key, KeyEvent, Mods, Runtime};
use t3_client_runtime::view_model::RowStatus;
use t3_ui_rune::app::{App, Link, Surface, UiCommand};
use t3_ui_rune::headless::parity::{
    HORIZON, HORIZON_BRANCH, HORIZON_CURRENT_PR, HORIZON_PR_COUNT, NOW, dogfood_pastes,
    dogfood_store,
};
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
