//! The thread details card (`ThreadDetailsCard`, `ThreadDetailsPanel`): a floating glass card
//! pinned 12 points inside the chat canvas's top right corner where the chat lane still fits
//! beside it (`resolveThreadDetailsCardLayout`), else the same card as a popover under the
//! topbar. Its sections are parted by hairlines: where the thread runs (the machine, Open in
//! and the project's scripts), its git (branch, `Commit, push & PR`, `Changes`), and the
//! subagents it started.

use rune::tok::TextStyle;
use rune::{Align, Color, El, HasPopup, Icon, ScrollSpec, Side, col, el, row, text};
use t3_client_runtime::editors::EditorId;
use t3_client_runtime::view_model::details::{GitActionIcon, GitActionKind};
use t3_client_runtime::view_model::pull_requests::{ChecksState, PullRequestLine};
use t3_client_runtime::view_model::{InspectorAgent, InspectorModel, RowStatus, SubagentState};

use crate::app::{App, DetailsMenu};
use crate::editor_icons;
use crate::icons;
use crate::motion;
use crate::theme::{Palette, metrics, type_};
use crate::view::glyph;
use crate::view::sidebar::{machine_icon, pull_request_tone, visible_rows};

/// `--thread-details-panel-width` (17.5rem).
pub const CARD_WIDTH: f32 = 280.0;
/// `THREAD_DETAILS_CARD_GAP`: the card's inset from the canvas's top and right edges.
pub const CARD_GAP: f32 = 12.0;
/// `DETAILS_CARD_CLEARANCE`: the room the chat lane keeps left of the card.
pub const CLEARANCE: f32 = 32.0;
/// The chat lane's padding the fit is measured with (`sm:ps-12`).
const LANE_PADDING: f32 = 48.0;
/// The narrowest chat lane beside the card (`min-w-[40rem]`).
const MIN_CHAT_WIDTH: f32 = 640.0;
/// A card shorter than this goes to the popover.
const MIN_CARD_HEIGHT: f32 = 160.0;
/// The popover's width (`calc(var(--thread-details-panel-width) + --spacing(4))`).
const POPOVER_WIDTH: f32 = CARD_WIDTH + 16.0;
/// The window height the popover leaves free (`calc(100dvh - 6.5rem)`).
const POPOVER_CLEARANCE: f32 = 104.0;
/// The disclosure that lists the thread's previous agents, in the timeline's open set.
pub const LINEAGE: &str = "thread-details/lineage";

/// `text-[13px] font-medium`: every row's label.
const ROW: TextStyle = TextStyle::new(13.0, 500.0).lh(18.0);
/// The `Changes` counts: the row's 13 points in the mono face, tabular.
const COUNTS: TextStyle = TextStyle::new(13.0, 500.0).lh(18.0).mono();
/// `text-2xs font-medium`: a section heading.
const HEADING: TextStyle = TextStyle::new(11.0, 500.0).lh(16.0);
/// `SectionHeaderStatus`: `text-3xs leading-none` in the row's medium weight.
const SECTION_STATUS: TextStyle = TextStyle::new(10.0, 500.0).lh(10.0);

/// Where the inline card sits on the canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardPlacement {
    /// Its inset from the canvas's right edge.
    pub right: f32,
    /// Its inset from the canvas's top.
    pub top: f32,
    /// Its width.
    pub width: f32,
    /// The tallest it grows before its content scrolls.
    pub max_height: f32,
}

/// `resolveThreadDetailsCardLayout` for a chat canvas `canvas` points large: the card inline in
/// its top right corner, or `None` when the chat lane would no longer fit beside it (or the
/// card would be shorter than 160 points), so the card opens as a popover instead.
#[must_use]
pub fn card_placement((width, height): (f32, f32)) -> Option<CardPlacement> {
    if width - CARD_WIDTH - CARD_GAP - CLEARANCE - LANE_PADDING < MIN_CHAT_WIDTH {
        return None;
    }
    let max_height = height - 2.0 * CARD_GAP;
    (max_height >= MIN_CARD_HEIGHT).then_some(CardPlacement {
        right: CARD_GAP,
        top: CARD_GAP,
        width: CARD_WIDTH,
        max_height,
    })
}

/// `resolveChatCanvasLayout`'s lane beside an inline card on a canvas `width` points wide, for
/// a lane of `max_chat` points with `gutter` on each side: how far from the right edge the lane
/// must end, or 0 while the centred lane already clears the card.
#[must_use]
pub fn lane_end_inset(width: f32, max_chat: f32, gutter: f32) -> f32 {
    let lane_right = width - CARD_GAP - CARD_WIDTH - CLEARANCE;
    let centred = max_chat.min(width - 2.0 * gutter).max(0.0);
    if f32::midpoint(width, centred) <= lane_right {
        0.0
    } else {
        width - lane_right
    }
}

/// `THREAD_DETAILS_PANEL_HOVER_SURFACE_CLASS`: black at 3.5%, white at 8% in the dark.
fn hover_surface(palette: &Palette) -> Color {
    if palette.dark {
        Color::WHITE.alpha(0.08)
    } else {
        Color::BLACK.alpha(0.035)
    }
}

/// `THREAD_DETAILS_PANEL_SPLIT_SEPARATOR_CLASS`'s ink: `--border` at 65%.
fn split_rule(palette: &Palette) -> Color {
    palette.hairline(0.65)
}

fn row_label(words: &str, palette: &Palette) -> El {
    text(words.to_owned())
        .font(palette.ui(ROW))
        .color(palette.foreground.alpha(0.8))
        .truncate()
        .grow(1.0)
        .min_w(0.0)
}

/// `THREAD_DETAILS_PANEL_ICON_CLASS`: a 16-point muted glyph.
fn row_icon(glyph_icon: &'static Icon, palette: &Palette) -> El {
    glyph(glyph_icon, 16.0, palette.muted)
}

/// `THREAD_DETAILS_PANEL_ROW_CLASS`'s frame: 32 points, `rounded-lg`, `gap-2.5 px-2.5`.
fn row_frame(key: &str) -> El {
    row()
        .key(key.to_owned())
        .w_full()
        .h(32.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
}

/// A pressable row (`ThreadDetailsControl part="row"`): its fill shows under the pointer and it
/// presses to 97%.
fn button_row(key: &str, words: &str, palette: &Palette) -> El {
    crate::view::workspace::pointer(
        row_frame(key)
            .role("button")
            .label(words.to_owned())
            .hover_fill(hover_surface(palette))
            .press_fill(hover_surface(palette))
            .press_scale(0.97),
    )
}

/// A pressable half of a split control, its own fill stacking on the pair's.
fn half(key: &str, label: &str, palette: &Palette) -> El {
    crate::view::workspace::pointer(
        row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .h_full()
            .center_y()
            .hover_fill(hover_surface(palette))
            .press_fill(hover_surface(palette)),
    )
}

/// A split control (`THREAD_DETAILS_PANEL_SPLIT_GROUP_CLASS`, or the select row of a branch):
/// `primary` beside a 32-point chevron that opens `menu`. The pair fills under the pointer, each
/// half stacks its own fill, and the 16-point hairline between them shows only while the pair is
/// hovered or its menu is open.
fn split(
    key: &str,
    primary: El,
    menu: DetailsMenu,
    menu_label: &str,
    open: bool,
    palette: &Palette,
) -> El {
    let rule = el().w(1.0).h(16.0).a11y_hidden();
    let rule = if open {
        rule.fill(split_rule(palette))
    } else {
        rule.group_fill(split_rule(palette))
    };
    let mut chevron = half(&format!("{key}/menu"), menu_label, palette)
        .w(32.0)
        .justify_center()
        .radius(metrics::CONTROL_RADIUS)
        .has_popup(HasPopup::Menu)
        .expanded(open)
        .on_press(move |app: &mut App| app.toggle_details_menu(menu))
        .child(row_icon(&icons::CHEVRON_DOWN, palette));
    if open {
        chevron = chevron.fill(hover_surface(palette));
    }
    let mut group = row()
        .key(key.to_owned())
        .role("group")
        .w_full()
        .h(32.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
        .hover_group()
        .hover_fill(hover_surface(palette))
        .child(primary.grow(1.0).min_w(0.0))
        .child(rule)
        .child(chevron);
    if open {
        group = group.fill(hover_surface(palette));
    }
    group
}

/// A split's primary half: its glyph and words, `gap-2.5 px-2.5`.
fn primary(key: &str, label: &str, glyph_el: El, words: &str, palette: &Palette) -> El {
    half(key, label, palette)
        .px(10.0)
        .gap(10.0)
        .radius(metrics::CONTROL_RADIUS)
        .press_scale(0.97)
        .child(glyph_el)
        .child(row_label(words, palette))
}

/// A section of the card (`ThreadDetailsSection`: `px-2 pt-2 pb-2.5`), parted from the one above
/// by a full-width `border-border/65` hairline.
fn section(key: &str, first: bool, palette: &Palette) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .px(8.0)
        .pt(8.0)
        .pb(10.0)
        .border_sides(
            [if first { 0.0 } else { 1.0 }, 0.0, 0.0, 0.0],
            palette.hairline(0.65),
        )
}

/// The machine the thread runs on, then its checkout's folder (`RunContextSelector` locked in the
/// panel): the machine glyph a little wider than the square row icons, the environment's name,
/// and the folder glyph trailing so every label starts on one edge; its tooltip is the path.
fn environment(app: &App, model: &InspectorModel, palette: &Palette) -> El {
    let row_of_thread = visible_rows(&app.vm.sidebar).find(|(item, _)| item.selected);
    let (label, machine) = row_of_thread.map_or_else(
        || (app.vm.environment_label.clone(), None),
        |(item, _)| (item.environment_label.clone(), item.environment_machine),
    );
    let folder = if model.worktree {
        &icons::FOLDER_GIT_2
    } else {
        &icons::FOLDER
    };
    let path = model
        .cwd
        .clone()
        .unwrap_or_else(|| "No working directory".to_owned());
    row_frame("thread-details/environment")
        .role("group")
        .label(format!("Run context: {label}"))
        .child(glyph(machine_icon(machine), 18.0, palette.muted).mx(-1.0))
        .child(row_label(&label, palette))
        .child(
            el().key("thread-details/workspace")
                .help(path)
                .child(row_icon(folder, palette)),
        )
}

/// `OpenInPicker` in the panel: `Open in <editor>` with its mark beside the chevron that lists
/// every editor the server can open; picking one makes it the default.
fn open_in(app: &App, model: &InspectorModel, palette: &Palette) -> El {
    let preferred = app.preferred_editor();
    let (mark, words) = match preferred {
        Some(editor) => (
            editor_icons::editor_icon(editor, 16.0, palette),
            format!("Open in {}", editor_icons::label(editor)),
        ),
        None => (
            row_icon(&icons::SQUARE_ARROW_OUT_UP_RIGHT, palette),
            "Open in editor".to_owned(),
        ),
    };
    let mut first = primary("thread-details/open-in/open", &words, mark, &words, palette);
    first = if preferred.is_some() && model.cwd.is_some() {
        first.on_press(|app: &mut App| app.open_in_editor(None))
    } else {
        first.disabled(true).opacity(0.64)
    };
    split(
        "thread-details/open-in",
        first,
        DetailsMenu::OpenIn,
        "Choose editor",
        app.details_menu == Some(DetailsMenu::OpenIn),
        palette,
    )
}

/// `ScriptIcon`.
fn script_icon(icon: &str) -> &'static Icon {
    match icon {
        "test" => &icons::FLASK,
        "lint" => &icons::LIST_CHECKS,
        "configure" => &icons::WRENCH,
        "build" => &icons::HAMMER,
        "debug" => &icons::BUG,
        _ => &icons::PLAY,
    }
}

/// `ProjectScriptsControl` in the panel: the first script beside the chevron that lists them
/// all, or `Add project script` while the project has none.
fn scripts(app: &App, model: &InspectorModel, palette: &Palette) -> El {
    let open = app.details_menu == Some(DetailsMenu::Scripts);
    let first = match model.scripts.first() {
        Some(script) => {
            let command = script.command.clone();
            primary(
                "thread-details/scripts/run",
                &format!("Run {}", script.name),
                row_icon(script_icon(&script.icon), palette),
                &script.name,
                palette,
            )
            .on_press(move |app: &mut App| app.run_project_script(&command))
        }
        // `ProjectScriptsControl` without scripts: one `+ Add project script` row.
        None => {
            return button_row("thread-details/scripts/add", "Add project script", palette)
                .on_press(App::add_project_script)
                .child(glyph(&icons::PLUS, 14.0, palette.muted))
                .child(row_label("Add project script", palette));
        }
    };
    split(
        "thread-details/scripts",
        first,
        DetailsMenu::Scripts,
        "Script actions",
        open,
        palette,
    )
}

/// The Workspace section: the machine, Open in and the scripts.
fn workspace_section(app: &App, model: &InspectorModel, palette: &Palette) -> El {
    section("thread-details/workspace-section", true, palette)
        .child(environment(app, model, palette))
        .child(open_in(app, model, palette))
        .child(scripts(app, model, palette))
}

/// The forge mark the split draws for a change request (`SourceControlIcon`).
fn source_control_icon(model: &InspectorModel) -> &'static Icon {
    match model.source_control.as_deref() {
        Some("github") => &editor_icons::GITHUB,
        _ => &icons::GIT_PULL_REQUEST,
    }
}

fn git_icon(icon: GitActionIcon, model: &InspectorModel) -> &'static Icon {
    match icon {
        GitActionIcon::Commit => &icons::GIT_COMMIT,
        GitActionIcon::Push => &icons::CLOUD_UPLOAD,
        GitActionIcon::Pull => &icons::CLOUD_DOWNLOAD,
        GitActionIcon::SourceControl => source_control_icon(model),
        GitActionIcon::Info => &icons::INFO,
    }
}

/// `Changes  vs origin/main  +4 -0`: the label, the muted base it counts against, and the
/// counts at the end, green and red while they are not zero.
fn changes(model: &InspectorModel, palette: &Palette) -> El {
    let totals = &model.changes;
    let count = |words: String, n: u64, ink: Color| {
        text(words)
            .font(palette.ui(COUNTS))
            .color(if n > 0 { ink } else { palette.muted })
    };
    button_row("thread-details/changes", "Changes", palette)
        .on_press(App::open_changes)
        .child(row_icon(&icons::FILE_DIFF, palette))
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(
                    text("Changes")
                        .font(palette.ui(ROW))
                        .color(palette.foreground.alpha(0.8)),
                )
                .child(
                    text(totals.base_label())
                        .font(palette.ui(TextStyle::new(13.0, 400.0).lh(18.0)))
                        .color(palette.muted)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .child(el().grow(1.0))
                .child(
                    row()
                        .pl(2.0)
                        .gap(8.0)
                        .child(count(
                            format!("+{}", totals.insertions),
                            totals.insertions,
                            palette.addition,
                        ))
                        .child(count(
                            format!("-{}", totals.deletions),
                            totals.deletions,
                            palette.deletion,
                        )),
                ),
        )
}

/// The Version Control section: the branch select, `Commit, push & PR`, then `Changes`; a folder
/// that is no repository offers `Initialize Git` instead.
fn git_section(app: &App, model: &InspectorModel, palette: &Palette) -> El {
    let section = section("thread-details/git-section", false, palette);
    if model.loaded && !model.is_repo {
        return section.child(
            button_row("thread-details/init", "Initialize Git", palette)
                .on_press(App::init_details_repo)
                .child(row_icon(&icons::GIT_BRANCH, palette))
                .child(row_label("Initialize Git", palette)),
        );
    }
    let branch = match (&model.branch, model.loaded) {
        (Some(branch), _) => branch.clone(),
        (None, true) => "No branch".to_owned(),
        (None, false) => "Loading…".to_owned(),
    };
    let branch_open = app.details_menu == Some(DetailsMenu::Branch);
    let select = primary(
        "thread-details/branch/select",
        &format!("Branch: {branch}"),
        row_icon(&icons::GIT_BRANCH, palette),
        &branch,
        palette,
    )
    .press_scale(1.0)
    .has_popup(HasPopup::Menu)
    .on_press(|app: &mut App| app.toggle_details_menu(DetailsMenu::Branch));
    let action = &model.quick_action;
    let git_open = app.details_menu == Some(DetailsMenu::Git);
    let mut quick = primary(
        "thread-details/git/run",
        &action.label,
        row_icon(git_icon(action.icon, model), palette),
        &action.label,
        palette,
    );
    quick = if action.disabled {
        quick
            .disabled(true)
            .opacity(0.64)
            .help(action.hint.clone().unwrap_or_default())
    } else {
        quick.on_press(App::run_git_quick_action)
    };
    section
        .child(split(
            "thread-details/branch",
            select,
            DetailsMenu::Branch,
            "Choose branch",
            branch_open,
            palette,
        ))
        .children(pull_request_rows(app, model, palette))
        .child(split(
            "thread-details/git",
            quick,
            DetailsMenu::Git,
            "Git action options",
            git_open,
            palette,
        ))
        .child(changes(model, palette))
}

/// `CHECKS_STATE_PRESENTATION`: the rollup's glyph and tone.
fn checks_glyph(checks: ChecksState, palette: &Palette) -> El {
    let (glyph_icon, ink) = match checks {
        ChecksState::Passing => (&icons::CIRCLE_CHECK, palette.success),
        ChecksState::Failing => (&icons::CIRCLE_X, palette.error),
        ChecksState::Pending => (&icons::CIRCLE_DOT, palette.warning),
    };
    glyph(glyph_icon, 14.0, ink)
}

/// One linked pull request (`ThreadDetailsPrRow`): its state glyph and title, then `#N` and its
/// checks on a second line once a snapshot reports them (a draft's checks stay hidden); without
/// them, one `#N: title` row. A press opens it.
fn pull_request_row(line: &PullRequestLine, palette: &Palette) -> El {
    let key = format!("thread-details/pr/{}", line.number);
    let (state_icon, tone) = pull_request_tone(line.state, palette);
    let label = format!("#{}: {}", line.number, line.title);
    let open = button_row(&key, &label, palette)
        .help(label.clone())
        .on_press_tx(crate::view::pull_requests_panel::open_link::<App>(
            line.url.clone(),
        ))
        .child(glyph(state_icon, 16.0, tone));
    let checks = line
        .checks
        .filter(|_| line.state != Some(t3_client_runtime::view_model::PullRequestState::Draft));
    let Some(checks) = checks else {
        return open.child(row_label(&label, palette));
    };
    col()
        .key(format!("{key}/block"))
        .w_full()
        .pb(6.0)
        .child(
            open.h_fit().min_h(32.0).py(7.0).child(
                text(line.title.clone())
                    .font(palette.ui(ROW))
                    .color(palette.foreground.alpha(0.8))
                    .wrap()
                    .max_lines(2)
                    .grow(1.0)
                    .min_w(0.0),
            ),
        )
        .child(
            row()
                .key(format!("{key}/meta"))
                .w_full()
                .h(20.0)
                .pl(36.0)
                .pr(10.0)
                .gap(6.0)
                .center_y()
                .child(
                    text(format!("#{}", line.number))
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted)
                        .font_features([(*b"tnum", 1)]),
                )
                .child(checks_glyph(checks, palette)),
        )
}

/// `ThreadDetailsThreadPrRows`: the current pull request under the branch, the rest of the
/// thread's linked pull requests behind `Show N more` / `Show less`, open per thread.
fn pull_request_rows(app: &App, model: &InspectorModel, palette: &Palette) -> Vec<El> {
    let Some((current, rest)) = model.pull_requests.split_first() else {
        return Vec::new();
    };
    let mut rows = vec![pull_request_row(current, palette)];
    if rest.is_empty() {
        return rows;
    }
    let toggle_key = pull_requests_key(app);
    let open = app.timeline_ui.is_expanded(&toggle_key);
    if open {
        rows.push(motion::fold(
            col()
                .key("thread-details/pr-list")
                .role("list")
                .w_full()
                .children(rest.iter().map(|line| pull_request_row(line, palette))),
        ));
    }
    let words = if open {
        "Show less".to_owned()
    } else {
        format!("Show {} more", rest.len())
    };
    rows.push(
        button_row("thread-details/pr-more", &words, palette)
            .press_scale(1.0)
            .expanded(open)
            .on_press_tx(move |app: &mut App, tx: &mut rune::Tx| {
                tx.motion_curve(crate::view::timeline::FOLD);
                app.timeline_ui.toggle(&toggle_key);
            })
            .child(row_icon(
                if open {
                    &icons::CHEVRON_UP
                } else {
                    &icons::CHEVRON_DOWN
                },
                palette,
            ))
            .child(
                text(words)
                    .font(palette.ui(ROW))
                    .color(palette.muted)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            ),
    );
    rows
}

/// The open set's key for the open thread's pull request list (`useThreadDetailsExpanded`).
fn pull_requests_key(app: &App) -> String {
    format!(
        "thread-details/pull-requests/{}",
        app.ui.selected_thread.as_deref().unwrap_or_default()
    )
}

/// `formatCompactElapsedSeconds`: `42s`, `3m`, `1.5h`, then whole hours from ten.
#[must_use]
fn compact_elapsed(elapsed_ms: i64) -> String {
    let seconds = elapsed_ms.max(0) / 1_000;
    let minutes = seconds / 60;
    if minutes == 0 {
        format!("{seconds}s")
    } else if minutes < 60 {
        format!("{minutes}m")
    } else if minutes >= 600 {
        format!("{}h", minutes / 60)
    } else {
        let tenths = minutes / 6;
        if tenths % 10 == 0 {
            format!("{}h", tenths / 10)
        } else {
            format!("{}.{}h", tenths / 10, tenths % 10)
        }
    }
}

/// `threadRelationshipStatusLabel` and `ThreadRelationshipIcon`'s dot for an agent: the row's
/// status, the record's own where the row only says it is idle.
fn lineage_status(agent: &InspectorAgent) -> (&'static str, SubagentState) {
    match (agent.status, agent.state) {
        (RowStatus::Working, Some(SubagentState::Queued)) => ("Queued", SubagentState::Queued),
        (RowStatus::Working, _) => ("Running", SubagentState::Running),
        (RowStatus::Waiting | RowStatus::Approval, _) => ("Waiting", SubagentState::Waiting),
        (RowStatus::Failed, _) => ("Failed", SubagentState::Failed),
        (RowStatus::Done, _) | (RowStatus::Idle, Some(SubagentState::Completed)) => {
            ("Done", SubagentState::Completed)
        }
        (RowStatus::Idle, Some(SubagentState::Stopped)) => ("Stopped", SubagentState::Stopped),
        (RowStatus::Idle, _) => ("Idle", SubagentState::Idle),
    }
}

/// `ThreadRelationshipIcon`: the agent's provider mark in a 16-point slot (Lucide `bot` without
/// one), its status dot in the slot's bottom right corner, ringed in the card's surface.
fn relationship_icon(
    app: &App,
    agent: &InspectorAgent,
    state: SubagentState,
    palette: &Palette,
) -> El {
    let mark = crate::provider_icons::agent_mark(
        &app.vm.settings.providers,
        (
            agent.driver.as_deref().unwrap_or_default(),
            agent.provider_instance_id.as_deref().unwrap_or_default(),
        ),
        16.0,
        palette,
    )
    .unwrap_or_else(|| row_icon(&icons::BOT, palette))
    .key(format!("thread-details/agent/{}/mark", agent.thread_id));
    let dot = crate::view::timeline::subagent_status_dot(
        format!("thread-details/agent/{}/dot", agent.thread_id),
        state,
        8.0,
        palette.popover,
        palette,
    );
    // `bg-muted-foreground/45` for an idle or stopped agent.
    let dot = if matches!(state, SubagentState::Idle | SubagentState::Stopped) {
        dot.fill(palette.muted.alpha(palette.muted.a * 0.45))
    } else {
        dot
    };
    el().size(16.0, 16.0)
        .center()
        .child(mark)
        .child(dot.pin(None, None, Some(-4.0), Some(-4.0)))
}

/// One agent of the lineage (`renderRelationshipRow`, `RemoteSubagentRow`): its provider's mark
/// with its status dot, its title, and on the right how long it has run (`AgentElapsed
/// compact`) or where it stands; a task in a linked environment says where (`on Boat · 2m`).
/// A press opens its thread.
pub(crate) fn agent_row(app: &App, agent: &InspectorAgent, palette: &Palette) -> El {
    let target = crate::view::links::ThreadLink {
        environment_id: agent.environment_id.clone(),
        thread_id: agent.thread_id.clone(),
    };
    let (label, state) = lineage_status(agent);
    let failed = state == SubagentState::Failed;
    let elapsed = agent
        .elapsed_ms(app.now_ms)
        .filter(|_| !failed)
        .map(compact_elapsed);
    let trailing = elapsed.unwrap_or_else(|| label.to_owned());
    let trailing = match &agent.environment_label {
        Some(environment) => format!("on {environment} · {trailing}"),
        None => trailing,
    };
    let key = format!("thread-details/agent/{}", agent.thread_id);
    button_row(&key, &agent.title, palette)
        .help(format!("Open {}", agent.title))
        .on_press(move |app: &mut App| app.open_thread_link(&target))
        .child(relationship_icon(app, agent, state, palette))
        .child(
            text(agent.title.clone())
                .font(palette.ui(TextStyle::new(14.0, 500.0).lh(16.0)))
                .color(palette.foreground.alpha(0.85))
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            text(trailing)
                .key(format!("{key}/meta"))
                .font(palette.ui(TextStyle::new(11.0, 400.0).lh(16.0)))
                .color(if failed { palette.error } else { palette.muted })
                .font_features([(*b"tnum", 1)])
                .truncate()
                .max_w((row_width(true) - 40.0) / 2.0)
                .shrink(),
        )
}

/// The Lineage heading (`showHeading`: any subagent, running or previous, brings it), `· N
/// running` while agents run, with the button that opens the Subagents surface.
fn lineage_heading(running: usize, palette: &Palette) -> El {
    let title = if running > 0 {
        format!("Lineage · {running} running")
    } else {
        "Lineage".to_owned()
    };
    row()
        .key("thread-details/lineage-heading")
        .min_h(32.0)
        .mb(4.0)
        .pl(10.0)
        .gap(4.0)
        .center_y()
        .child(
            text(title)
                .font(palette.ui(HEADING))
                .color(palette.muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(crate::view::workspace::pointer(
            el().key("thread-details/lineage-panel")
                .role("button")
                .label("Open subagents in panel")
                .help("Open subagents in panel")
                .size(24.0, 24.0)
                .center()
                .radius(metrics::CONTROL_RADIUS)
                .hover_fill(hover_surface(palette))
                .on_press(|app: &mut App| {
                    app.open_surface(crate::app::Surface::Subagents);
                })
                .child(glyph(&icons::PANEL_RIGHT, 14.0, palette.muted)),
        ))
}

/// `ThreadRelationshipsPanel`'s Lineage: its heading (`Lineage · N running` while agents run)
/// with the button that opens the subagents surface, the agents that have not finished, then
/// `Previous agents  N failed  M  ›` (the failed count in destructive ink, only when one failed),
/// which unfolds onto the rest.
fn lineage(app: &App, agents: &[InspectorAgent], palette: &Palette) -> Option<El> {
    if agents.is_empty() {
        return None;
    }
    let open = app.timeline_ui.is_expanded(LINEAGE);
    let (active, previous): (Vec<&InspectorAgent>, Vec<&InspectorAgent>) =
        agents.iter().partition(|agent| agent.is_active());
    let running = active
        .iter()
        .filter(|agent| agent.status == RowStatus::Working)
        .count();
    let mut unit = section("thread-details/lineage-section", false, palette)
        .child(lineage_heading(running, palette));
    unit = unit.children(
        active
            .into_iter()
            .map(|agent| agent_row(app, agent, palette)),
    );
    if !previous.is_empty() {
        let mut toggle = button_row(LINEAGE, "Previous agents", palette)
            .press_scale(1.0)
            .expanded(open)
            .on_press_tx(|app: &mut App, tx: &mut rune::Tx| {
                tx.motion_curve(crate::view::timeline::FOLD);
                app.timeline_ui.toggle(LINEAGE);
            })
            .child(row_icon(&icons::BOT, palette))
            .child(row_label("Previous agents", palette));
        let failed = previous
            .iter()
            .filter(|agent| agent.status == RowStatus::Failed)
            .count();
        if failed > 0 {
            toggle = toggle.child(
                text(format!("{failed} failed"))
                    .key("thread-details/lineage-failed")
                    .font(palette.ui(SECTION_STATUS))
                    .color(palette.error),
            );
        }
        if !open {
            toggle = toggle.child(
                text(previous.len().to_string())
                    .font(palette.ui(type_::SMALL))
                    .color(palette.muted),
            );
        }
        unit = unit.child(
            toggle.child(
                row_icon(&icons::CHEVRON_DOWN, palette)
                    .rotate(if open {
                        0.0
                    } else {
                        -std::f32::consts::FRAC_PI_2
                    })
                    .rotate_motion(crate::view::timeline::FOLD),
            ),
        );
        if open {
            unit = unit.child(motion::fold(
                col()
                    .key("thread-details/lineage-list")
                    .role("list")
                    .label("Related threads")
                    .w_full()
                    .children(
                        previous
                            .into_iter()
                            .map(|agent| agent_row(app, agent, palette)),
                    ),
            ));
        }
    }
    Some(unit)
}

/// The card's sections.
fn content(app: &App, model: &InspectorModel, palette: &Palette) -> El {
    col()
        .key("thread-details/content")
        .w_full()
        .child(workspace_section(app, model, palette))
        .child(git_section(app, model, palette))
        .children(lineage(app, &model.agents, palette))
}

/// `dropdown-glass rounded-2xl`: the popover colour over a blurred canvas, a hairline in the
/// foreground's 10%, 16-point corners, no shadow; the content scrolls past `max_height`.
fn card(app: &App, model: &InspectorModel, palette: &Palette, width: f32, max_height: f32) -> El {
    col()
        .key("thread-details")
        .role("complementary")
        .label("Thread details")
        .w(width)
        .max_h(max_height.max(0.0))
        .fill(palette.popover.alpha(0.836))
        .backdrop_blur(12.0)
        // The hairline sits inside the card's width, as CSS's border box draws it.
        .padding(1.0)
        .border(1.0, palette.wash(0.1))
        .radius(metrics::RADIUS_DIALOG)
        .clip_rounded(metrics::RADIUS_DIALOG)
        .child(
            col()
                .key("thread-details/scroll")
                .w_full()
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(16.0)
                .child(content(app, model, palette)),
        )
}

/// The card inline in the canvas's top right corner, `placement` inside it.
pub fn inline(
    app: &App,
    model: &InspectorModel,
    palette: &Palette,
    placement: CardPlacement,
) -> El {
    motion::cut(
        col()
            .key("thread-details/inline")
            .pin(None, Some(placement.top), Some(placement.right), None)
            .child(card(
                app,
                model,
                palette,
                placement.width,
                placement.max_height,
            )),
    )
}

/// The card as a popover under the topbar's end (`PopoverPopup variant="panel"`), as tall as
/// the window leaves room for; Escape or a press outside closes it.
pub fn popover(app: &App, model: &InspectorModel, palette: &Palette, window_height: f32) -> El {
    motion::popover_surface(
        col()
            .key("thread-details/popover")
            .role("dialog")
            .label("Thread details")
            .pr(CARD_GAP - 8.0)
            .modal(true, App::close_details_popover)
            .raise()
            .anchored_fit("header", Side::Bottom, Align::End, 0.0)
            .child(card(
                app,
                model,
                palette,
                POPOVER_WIDTH,
                window_height - POPOVER_CLEARANCE,
            )),
        Side::Bottom,
        Align::End,
    )
}

/// A menu row (`MenuItem`): 28 points, `px-2`, `rounded-sm`, its glyph at 80%, the accent under
/// the pointer.
fn menu_item(key: &str, glyph_el: Option<El>, words: &str, palette: &Palette) -> El {
    let mut item = row()
        .key(key.to_owned())
        .role("menuitem")
        .label(words.to_owned())
        .w_full()
        .min_h(28.0)
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::RADIUS_SM)
        .cursor(rune::Cursor::Pointer)
        .hover_fill(palette.accent);
    if let Some(glyph_el) = glyph_el {
        item = item.child(glyph_el.opacity(0.8));
    }
    item.child(
        text(words.to_owned())
            .font(palette.ui(type_::BODY))
            .color(palette.foreground)
            .truncate()
            .grow(1.0)
            .min_w(0.0),
    )
}

fn disabled_item(key: &str, words: &str, palette: &Palette) -> El {
    menu_item(key, None, words, palette)
        .disabled(true)
        .opacity(0.64)
        .cursor(rune::Cursor::NotAllowed)
}

/// `MenuSeparator`.
fn menu_rule(palette: &Palette) -> El {
    el().h(1.0)
        .mx(8.0)
        .my(4.0)
        .fill(palette.border)
        .a11y_hidden()
}

fn editor_items(model: &InspectorModel, preferred: Option<EditorId>, palette: &Palette) -> Vec<El> {
    let options = t3_client_runtime::editors::picker_options(&model.editors);
    if options.is_empty() {
        return vec![disabled_item(
            "thread-details/menu/no-editors",
            "No installed editors found",
            palette,
        )];
    }
    options
        .into_iter()
        .map(|editor| {
            let mut item = menu_item(
                &format!(
                    "thread-details/menu/editor/{}",
                    t3_client_runtime::editors::wire_id(editor)
                ),
                Some(editor_icons::editor_icon(editor, 16.0, palette)),
                editor_icons::label(editor),
                palette,
            )
            .on_press(move |app: &mut App| app.choose_editor(editor));
            if preferred == Some(editor) {
                item = item.child(glyph(&icons::CHECK, 14.0, palette.muted));
            }
            item
        })
        .collect()
}

/// `ProjectScriptsControl`'s menu: each script with its Edit gear (shown under the pointer), then
/// `+ Add project script`.
fn script_items(model: &InspectorModel, palette: &Palette) -> Vec<El> {
    let mut items: Vec<El> = model
        .scripts
        .iter()
        .map(|script| {
            let command = script.command.clone();
            let id = script.id.clone();
            let edit = el()
                .key(format!("thread-details/menu/script/{}/edit", script.id))
                .role("button")
                .label(format!("Edit {}", script.name))
                .help(format!("Edit {}", script.name))
                .size(24.0, 24.0)
                .center()
                .radius(metrics::RADIUS_SM)
                .cursor(rune::Cursor::Pointer)
                .group_opacity(0.0, 1.0)
                .hover_fill(palette.accent)
                .on_press(move |app: &mut App| {
                    app.details_menu = None;
                    crate::view::project_script::open(app, Some(&id));
                })
                .child(glyph(&icons::SETTINGS, 14.0, palette.muted));
            menu_item(
                &format!("thread-details/menu/script/{}", script.id),
                Some(glyph(script_icon(&script.icon), 16.0, palette.muted)),
                &script.name,
                palette,
            )
            .hover_group()
            .on_press(move |app: &mut App| app.run_project_script(&command))
            .child(edit)
        })
        .collect();
    items.push(
        menu_item(
            "thread-details/menu/script-add",
            Some(glyph(&icons::PLUS, 16.0, palette.muted)),
            "Add project script",
            palette,
        )
        .on_press(App::add_project_script),
    );
    items
}

fn branch_items(model: &InspectorModel, palette: &Palette) -> Vec<El> {
    if model.branches.is_empty() {
        return vec![disabled_item(
            "thread-details/menu/no-branches",
            "Loading branches…",
            palette,
        )];
    }
    model
        .branches
        .iter()
        .map(|branch| {
            let name = branch.name.clone();
            let mut item = menu_item(
                &format!("thread-details/menu/branch/{}", branch.name),
                Some(glyph(&icons::GIT_BRANCH, 16.0, palette.muted)),
                &branch.name,
                palette,
            );
            if branch.current {
                item = item
                    .checked(true)
                    .child(glyph(&icons::CHECK, 14.0, palette.muted));
            } else {
                item = item.on_press(move |app: &mut App| app.checkout_branch(&name));
            }
            item
        })
        .collect()
}

fn git_items(model: &InspectorModel, palette: &Palette) -> Vec<El> {
    let mut items: Vec<El> = model
        .git_menu
        .iter()
        .map(|entry| {
            let key = format!("thread-details/menu/git/{}", entry.id);
            let icon = glyph(git_icon(entry.icon, model), 16.0, palette.muted);
            let item = menu_item(&key, Some(icon), &entry.label, palette);
            if entry.disabled {
                item.disabled(true)
                    .opacity(0.64)
                    .cursor(rune::Cursor::NotAllowed)
            } else {
                item.on_press(|app: &mut App| app.open_panel(crate::app::Panel::Git))
            }
        })
        .collect();
    if model.quick_action.kind == GitActionKind::Pull {
        items.push(
            menu_item(
                "thread-details/menu/git/pull",
                Some(glyph(&icons::CLOUD_DOWNLOAD, 16.0, palette.muted)),
                "Pull",
                palette,
            )
            .on_press(App::run_git_quick_action),
        );
    }
    if !items.is_empty() {
        items.push(menu_rule(palette));
    }
    items.push(
        menu_item(
            "thread-details/menu/git/panel",
            Some(glyph(&icons::PANEL_RIGHT, 16.0, palette.muted)),
            "Open Git panel",
            palette,
        )
        .on_press(|app: &mut App| app.open_panel(crate::app::Panel::Git)),
    );
    items
}

/// The open menu of a split (`MenuPopup` anchored to the whole row, `w-(--anchor-width)`,
/// aligned to its end): the glass popover, `rounded-lg`, `p-1`, its soft drop.
pub fn menu(app: &App, model: &InspectorModel, palette: &Palette, row_width: f32) -> Option<El> {
    let open = app.details_menu?;
    let (anchor, items) = match open {
        DetailsMenu::OpenIn => (
            "thread-details/open-in",
            editor_items(model, app.preferred_editor(), palette),
        ),
        DetailsMenu::Scripts => ("thread-details/scripts", script_items(model, palette)),
        DetailsMenu::Branch => ("thread-details/branch", branch_items(model, palette)),
        DetailsMenu::Git => ("thread-details/git", git_items(model, palette)),
    };
    Some(motion::cut(
        palette
            .popover(
                col()
                    .key("thread-details/menu")
                    .role("menu")
                    .w(row_width)
                    .max_h(360.0)
                    .padding(4.0)
                    .scroll(ScrollSpec::default()),
            )
            .radius(metrics::CONTROL_RADIUS)
            .modal(true, App::close_details_menu)
            .raise()
            .anchored_fit(anchor, Side::Bottom, Align::End, 4.0)
            .children(items),
    ))
}

/// How wide a row of the card is: the card less its hairline and its section's `px-2`.
#[must_use]
pub fn row_width(inline: bool) -> f32 {
    (if inline { CARD_WIDTH } else { POPOVER_WIDTH }) - 2.0 - 16.0
}

#[cfg(test)]
mod tests {
    use super::{CARD_GAP, CARD_WIDTH, card_placement, lane_end_inset};

    #[test]
    fn the_card_sits_inline_only_where_the_chat_lane_still_fits() {
        let wide = card_placement((1184.0, 800.0)).expect("inline at 1440 with the sidebar");
        assert_eq!(
            (wide.right, wide.top, wide.width, wide.max_height),
            (CARD_GAP, CARD_GAP, CARD_WIDTH, 776.0)
        );
        assert!(
            card_placement((1012.0, 800.0)).is_some(),
            "the narrowest canvas that fits"
        );
        assert!(card_placement((1011.0, 800.0)).is_none(), "a popover below");
        assert!(
            card_placement((1400.0, 180.0)).is_none(),
            "a card shorter than 160 points goes to the popover"
        );
    }

    #[test]
    fn the_chat_lane_moves_clear_of_the_card_only_when_it_has_to() {
        assert_eq!(
            lane_end_inset(1184.0, 736.0, 24.0),
            CARD_GAP + CARD_WIDTH + 32.0,
            "a centred 736-point lane would run under the card"
        );
        assert_eq!(
            lane_end_inset(2000.0, 736.0, 24.0),
            0.0,
            "a wide canvas keeps the lane centred"
        );
    }
}
