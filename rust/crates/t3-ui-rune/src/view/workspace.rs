//! The workspace column: header breadcrumb, connection banner, conversation timeline, composer
//! dock and the collapsible terminal drawer.

use rune::tok::{TextStyle, motion};
use rune::{
    Anim, Color, Cursor, Curve, Easing, Edge, El, ScrollSpec, Transition, Tx, col, el, row, text,
};
use rune_kit::Kit;
use t3_client_runtime::store::ConnectionStatus;
use t3_client_runtime::view_model::ConversationModel;

use crate::app::{self, App, Panel};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{Bind, empty_state};
use crate::view::{
    MAC, composer, git_panel, glyph, keybindings_panel, mcp_panel, mod_key, monogram, onboarding,
    shortcut_label, terminal, timeline,
};

/// `--workspace-controls-left`: where the topbar's content starts when the sidebar is folded
/// away and no traffic lights are drawn; [`super::titlebar_lead`] clears them when they are.
const CONTROLS_LEFT: f32 = 12.0;

/// The `sm` workspace gutter (1.25rem).
const GUTTER: f32 = 20.0;

/// How far above its end the timeline sits before "Scroll to end" shows.
const SCROLL_TO_END_GAP: f32 = 48.0;

/// What every control in the workspace does under the pointer: the pointing hand, and a hover
/// that lands at once and lets go over the web's `transition-colors` exit.
pub fn pointer(control: El) -> El {
    control
        .cursor(Cursor::Pointer)
        .hover_motion(Anim::INSTANT, motion::CSS_EXIT)
}

/// A titlebar control: the web's ghost `Toggle size="sm"`, 28 points, an 80% foreground glyph
/// that turns solid on the accent under the pointer and stays there while `on`, with `tip` as
/// its tooltip.
fn titlebar_control(
    key: &str,
    label: &str,
    tip: &str,
    glyph_icon: &'static rune::Icon,
    on: bool,
    palette: &Palette,
) -> El {
    let control = el()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(tip.to_owned())
        .size(28.0, 28.0)
        .radius(metrics::RADIUS_MD)
        .center()
        .hover_group()
        .hover_fill(palette.accent)
        .press_fill(palette.accent)
        .press_scale(0.97);
    let ink = if on {
        palette.foreground
    } else {
        palette.foreground.alpha(0.8)
    };
    let control = if on {
        control.fill(palette.accent)
    } else {
        control
    };
    pointer(control.child(glyph(glyph_icon, 16.0, ink).group_color(palette.foreground)))
}

fn titlebar_button(
    key: &str,
    label: &str,
    tip: &str,
    glyph_icon: &'static rune::Icon,
    palette: &Palette,
) -> El {
    titlebar_control(key, label, tip, glyph_icon, false, palette)
}

/// A panel toggle (`PanelLayoutControls`), on the accent while its panel is open. Without a
/// thread there is nothing to open, so it rests disabled and its tooltip says why.
fn toggle(
    key: &str,
    label: &str,
    tip: &str,
    glyph_icon: &'static rune::Icon,
    on: bool,
    enabled: bool,
    palette: &Palette,
) -> El {
    if !enabled && !on {
        return el()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .help(tip.to_owned())
            .size(28.0, 28.0)
            .center()
            .checked(false)
            .disabled(true)
            .child(glyph(glyph_icon, 16.0, palette.muted.alpha(0.6)));
    }
    titlebar_control(key, label, tip, glyph_icon, on, palette).checked(on)
}

/// `Source control` with its shortcut as this platform writes it.
fn git_tip() -> String {
    format!("Source control ({})", shortcut_label("Ctrl Shift G", MAC))
}

/// The branch and its line counts, as one quiet outlined pill after the breadcrumb; a press
/// opens the git panel.
fn vcs_pill(vcs: &t3_client_runtime::view_model::VcsLine, palette: &Palette) -> El {
    let mut pill = row()
        .key("header/vcs")
        .role("button")
        .label(format!("Branch {}", vcs.branch))
        .help(git_tip())
        .h(22.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(11.0)
        .border(1.0, palette.border)
        .hover_group()
        .hover_fill(palette.accent)
        .hover_border(palette.input)
        .press_scale(0.97)
        .shrink()
        .min_w(0.0)
        .on_press(|app: &mut App| app.open_panel(Panel::Git))
        .child(glyph(&icons::GIT_BRANCH, 12.0, palette.muted).group_color(palette.foreground))
        .child(
            text(vcs.branch.clone())
                .font(type_::SMALL)
                .color(palette.muted)
                .group_color(palette.foreground)
                .truncate()
                .shrink(),
        );
    if vcs.insertions > 0 || vcs.deletions > 0 {
        pill = pill
            .child(
                text(format!("+{}", vcs.insertions))
                    .font(type_::MONO_SMALL)
                    .color(palette.addition),
            )
            .child(
                text(format!("-{}", vcs.deletions))
                    .font(type_::MONO_SMALL)
                    .color(palette.deletion),
            );
    }
    pointer(pill)
}

/// A breadcrumb's `/` (`WorkspaceBreadcrumbSeparator`, in `--icon-muted`).
fn separator(palette: &Palette) -> El {
    text("/")
        .font(type_::BODY_MEDIUM)
        .color(palette.muted.alpha(0.55))
}

/// The bare topbar (`ChatView`'s `header`): 52 points, the `sm` gutter, a window drag region,
/// and the Show sidebar control parked clear of the window controls when the sidebar is away.
/// `hairline` draws `WorkspacePageHeader`'s `border-b` for pages without a scrolling timeline.
fn topbar(sidebar_visible: bool, titlebar_inset: f32, hairline: bool, palette: &Palette) -> El {
    let mut bar = row()
        .key("header")
        .h(metrics::TOPBAR_HEIGHT)
        .w_full()
        .pr(GUTTER)
        .gap(12.0)
        .center_y()
        .window_drag();
    if hairline {
        bar = bar.border_sides([0.0, 0.0, 1.0, 0.0], palette.border);
    }
    if sidebar_visible {
        bar.pl(GUTTER)
    } else {
        bar.pl(super::titlebar_lead(titlebar_inset, CONTROLS_LEFT))
            .child(crate::motion::cut(
                titlebar_button(
                    "header/sidebar",
                    "Show sidebar",
                    "Show sidebar",
                    &icons::PANEL_LEFT,
                    palette,
                )
                .on_press(App::show_sidebar),
            ))
    }
}

fn palette_button(palette: &Palette) -> El {
    titlebar_button(
        "header/palette",
        "Command palette",
        &format!("Command palette ({})", mod_key("K")),
        &icons::COMMAND,
        palette,
    )
    .on_press(|app: &mut App| app.toggle_overlay(crate::app::Overlay::Palette))
}

/// The topbar over a panel: its name, the palette and a way back to the thread.
fn panel_header(
    app: &App,
    panel: Panel,
    palette: &Palette,
    sidebar_visible: bool,
    titlebar_inset: f32,
) -> El {
    let mut crumbs = row().gap(12.0).center_y().grow(1.0).min_w(0.0);
    if let Some(conversation) = app.vm.conversation.as_ref().filter(|_| panel == Panel::Git) {
        crumbs = crumbs
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .shrink()
                    .min_w(0.0)
                    .child(monogram(&conversation.badge, palette))
                    .child(
                        text(conversation.project_title.clone())
                            .font(type_::BODY_MEDIUM)
                            .color(palette.muted)
                            .truncate()
                            .shrink(),
                    ),
            )
            .child(separator(palette));
    }
    crumbs = crumbs.child(
        text(panel.title())
            .font(type_::BODY_MEDIUM)
            .color(palette.foreground)
            .truncate()
            .shrink(),
    );
    topbar(sidebar_visible, titlebar_inset, true, palette)
        .child(crumbs)
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(palette_button(palette))
                .child(
                    titlebar_button(
                        "header/close-panel",
                        "Back to the thread",
                        "Back to the thread (Esc)",
                        &icons::X,
                        palette,
                    )
                    .on_press(App::close_panel),
                ),
        )
}

/// The project crumb: its monogram and name, muted until the pointer brightens it; a press
/// starts a new thread in the project (`ChatHeader`'s project button).
fn project_crumb(conversation: &ConversationModel, palette: &Palette) -> El {
    let tip = format!("New thread in {}", conversation.project_title);
    pointer(
        row()
            .key("header/project")
            .role("button")
            .label(tip.clone())
            .help(tip)
            .gap(6.0)
            .center_y()
            .min_w(0.0)
            .max_w(240.0)
            .radius(metrics::RADIUS_SM)
            .hover_group()
            .on_press(App::new_thread)
            .child(monogram(&conversation.badge, palette))
            .child(
                text(conversation.project_title.clone())
                    .font(type_::BODY_MEDIUM)
                    .color(palette.muted)
                    .group_color(palette.foreground)
                    .truncate()
                    .shrink(),
            ),
    )
}

/// Below this workspace width the branch pill yields its room to the thread title.
const VCS_PILL_MIN_WIDTH: f32 = 820.0;

fn header(
    app: &App,
    palette: &Palette,
    sidebar_visible: bool,
    titlebar_inset: f32,
    width: f32,
) -> El {
    let mut crumbs = row().gap(12.0).center_y().grow(1.0).min_w(0.0);
    if let Some(conversation) = &app.vm.conversation {
        crumbs = crumbs
            .child(project_crumb(conversation, palette))
            .child(separator(palette))
            .child(
                text(conversation.title.clone())
                    .font(type_::BODY_MEDIUM)
                    .color(palette.foreground)
                    .truncate()
                    .shrink(),
            );
        if let Some(vcs) = conversation
            .vcs
            .as_ref()
            .filter(|_| width >= VCS_PILL_MIN_WIDTH)
        {
            crumbs = crumbs.child(vcs_pill(vcs, palette));
        }
    } else {
        // `NoActiveThreadState`'s Electron titlebar label.
        crumbs = crumbs.child(
            text("No active thread")
                .font(type_::SMALL)
                .color(palette.muted.alpha(0.5)),
        );
    }
    let has_thread = app.vm.conversation.is_some();
    let unavailable = |what: &str| format!("{what} is unavailable without a thread");
    let mut terminal_toggle = toggle(
        "header/terminal",
        "Toggle terminal",
        &if has_thread {
            format!("Toggle terminal drawer ({})", mod_key("J"))
        } else {
            unavailable("Terminal drawer")
        },
        &icons::PANEL_BOTTOM,
        app.ui.terminal_open,
        has_thread,
        palette,
    );
    if has_thread || app.ui.terminal_open {
        terminal_toggle = terminal_toggle.on_press(App::toggle_terminal);
    }
    let mut details_toggle = toggle(
        "header/details",
        "Thread details",
        &if has_thread {
            format!("Toggle thread details ({})", mod_key("I"))
        } else {
            unavailable("Thread details")
        },
        &icons::PANEL_RIGHT,
        app.ui.inspector_open,
        has_thread,
        palette,
    );
    if has_thread || app.ui.inspector_open {
        details_toggle = details_toggle.on_press(App::toggle_inspector);
    }
    topbar(sidebar_visible, titlebar_inset, !has_thread, palette)
        .child(crumbs)
        .child(
            row()
                .key("header/controls")
                .gap(4.0)
                .center_y()
                .child(palette_button(palette))
                .child(
                    titlebar_button(
                        "header/git",
                        "Source control (Ctrl Shift G)",
                        &git_tip(),
                        &icons::GIT_BRANCH,
                        palette,
                    )
                    .on_press(|app: &mut App| app.open_panel(Panel::Git)),
                )
                .child(terminal_toggle)
                .child(details_toggle),
        )
}

/// The open panel, filling the workspace below the topbar.
fn panel_view(app: &App, panel: Panel, palette: &Palette, width: f32) -> El {
    let body = match panel {
        Panel::Git if app.git_cwd.is_none() => empty_state(
            "git/no-checkout",
            &icons::GIT_BRANCH,
            "No checkout yet",
            "Add a project or open a thread to see its branch and changes here.",
            None,
            palette,
        ),
        Panel::Git => git_panel::render(
            &app.git,
            palette,
            width,
            Bind {
                model: |app: &mut App| &mut app.git,
                dispatch: app::git_dispatch,
            },
        ),
        Panel::Mcp => mcp_panel::render(
            &app.mcp,
            palette,
            Bind {
                model: |app: &mut App| &mut app.mcp,
                dispatch: app::mcp_dispatch,
            },
        ),
        Panel::Keybindings => keybindings_panel::render(
            &app.keys,
            palette,
            Bind {
                model: |app: &mut App| &mut app.keys,
                dispatch: app::keys_dispatch,
            },
        ),
        Panel::Environments => onboarding::render(
            &app.environments,
            palette,
            Bind {
                model: |app: &mut App| &mut app.environments,
                dispatch: app::env_dispatch,
            },
        ),
    };
    col().key("panel").w_full().grow(1.0).min_h(0.0).child(body)
}

/// Centres `child` in a column no wider than the chat width.
pub fn chat_column(child: El) -> El {
    row()
        .w_full()
        .justify_center()
        .px(24.0)
        .child(col().w_full().max_w(metrics::CHAT_MAX_WIDTH).child(child))
}

fn timeline_view(app: &App, conversation: &ConversationModel, kit: &Kit, palette: &Palette) -> El {
    if !conversation.loaded {
        return placeholder("Loading conversation…", palette);
    }
    if conversation.entries.is_empty() {
        return placeholder("Send a message to start this thread.", palette);
    }
    let entries = col()
        .w_full()
        .gap(18.0)
        .pt(28.0)
        .pb(24.0)
        .children(timeline::rows(app, &conversation.entries, kit, palette));
    // The viewport's own child is the full-height content, so it overflows and can scroll.
    let viewport = col()
        .key("timeline")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        // The web's `--workspace-titlebar-scroll-fade-height`: turns fade out under the header.
        .scroll_edge_fade(24.0)
        .on_scroll_tail_gap_if(SCROLL_TO_END_GAP, |app: &mut App, far| {
            app.timeline_ui.set_scrolled_up(far)
        })
        .child(chat_column(entries));
    let mut frame = col()
        .key("timeline/frame")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(viewport);
    if app.timeline_ui.shows_scroll_to_end() {
        frame = frame.child(scroll_to_end(palette));
    }
    frame
}

/// `ScrollToEndButton`: the glass `xs` pill floating over the timeline's foot while it sits
/// above its end, rising into place as it fades in; a press glides back to the end.
fn scroll_to_end(palette: &Palette) -> El {
    const ENTER: Curve = Curve::tween(0.18, Easing::EASE_OUT);
    const EXIT: Curve = Curve::tween(0.12, Easing::EASE_IN);
    let pill = pointer(
        row()
            .key("timeline/scroll-to-end")
            .role("button")
            .label("Scroll to end")
            .h(24.0)
            .pl(7.0)
            .pr(9.0)
            .gap(6.0)
            .center_y()
            .radius(12.0)
            .fill(palette.background.alpha(0.8))
            .backdrop_blur(12.0)
            .border(1.0, palette.border.alpha(palette.border.a * 0.6))
            .hover_border(palette.border)
            .shadow(1.0, 3.0, Color::BLACK.alpha(0.1))
            .hover_group()
            .press_scale(0.97)
            .on_press_tx(|app: &mut App, tx: &mut Tx| {
                tx.scroll_to_bottom("timeline");
                app.timeline_ui.set_scrolled_up(false);
            })
            .child(glyph(&icons::CHEVRON_DOWN, 14.0, palette.muted).group_color(palette.foreground))
            .child(
                text("Scroll to end")
                    .font(type_::SMALL_MEDIUM)
                    .color(palette.foreground),
            ),
    );
    row()
        .key("timeline/scroll-to-end/lane")
        .pin(Some(0.0), None, Some(0.0), Some(10.0))
        .justify_center()
        .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity()))
        .transition_motion(ENTER, EXIT)
        .child(pill)
}

fn placeholder(message: &str, palette: &Palette) -> El {
    col()
        .key("timeline/empty")
        .w_full()
        .grow(1.0)
        .center()
        .child(
            text(message.to_owned())
                .font(type_::BODY)
                .color(palette.muted),
        )
}

/// `EmptyTitle`: `text-xl font-semibold`.
const EMPTY_TITLE: TextStyle = TextStyle::new(20.0, 600.0).lh(28.0);

/// `NoActiveThreadState`: a centred title and one line of guidance.
fn no_thread(app: &App, palette: &Palette) -> El {
    if app.ui.selected_thread.is_some() {
        return placeholder("Creating thread…", palette).key("timeline/none");
    }
    let prompt = col()
        .w_full()
        .max_w(512.0)
        .px(32.0)
        .py(48.0)
        .gap(8.0)
        .items_center()
        .child(
            text("Pick a thread to continue")
                .font(EMPTY_TITLE)
                .color(palette.foreground),
        )
        .child(
            text("Select an existing thread or create a new one to get started.")
                .font(type_::BODY)
                .color(palette.muted)
                .wrap(),
        );
    col()
        .key("timeline/none")
        .w_full()
        .grow(1.0)
        .center()
        .child(prompt)
}

/// A compact action inside the connection strip.
fn strip_action(key: &str, label: &str, primary: bool, palette: &Palette) -> El {
    let action = pointer(
        row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .h(24.0)
            .px(9.0)
            .center()
            .radius(6.0)
            .hover_group()
            .press_scale(0.97),
    );
    if primary {
        action
            .fill(palette.foreground.alpha(0.08))
            .hover_fill(palette.foreground.alpha(0.14))
            .child(
                text(label.to_owned())
                    .font(type_::SMALL_MEDIUM)
                    .color(palette.foreground),
            )
    } else {
        action.hover_fill(palette.accent).child(
            text(label.to_owned())
                .font(type_::SMALL_MEDIUM)
                .color(palette.muted)
                .group_color(palette.foreground),
        )
    }
}

/// A quiet strip under the header while the server is not live: a status glyph, what is
/// happening and why, then Reconnect and the way to another server (or back to the local one).
fn connection_banner(
    connection: &ConnectionStatus,
    environments: bool,
    palette: &Palette,
) -> Option<El> {
    let (glyph_icon, ink, title, detail) = match connection {
        ConnectionStatus::Live => return None,
        ConnectionStatus::Connecting => (
            &icons::LOADER,
            palette.muted,
            "Connecting to the server…".to_owned(),
            None,
        ),
        ConnectionStatus::Reconnecting { attempt, reason } => (
            &icons::LOADER,
            palette.warning,
            format!("Reconnecting (attempt {attempt})"),
            Some(reason.clone()),
        ),
        ConnectionStatus::Offline(reason) => (
            &icons::WIFI_OFF,
            palette.error,
            "Offline".to_owned(),
            Some(reason.clone()),
        ),
    };
    let mut strip = row()
        .key("connection")
        .role("status")
        .label(match &detail {
            Some(reason) => format!("{title}: {reason}"),
            None => title.clone(),
        })
        .w_full()
        .min_h(36.0)
        .pl(12.0)
        .pr(6.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::RADIUS_LG)
        .fill(palette.card)
        .border(1.0, palette.border)
        .child(glyph(glyph_icon, 14.0, ink))
        .child(
            text(title)
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        );
    strip = strip.child(match detail {
        Some(reason) => text(reason)
            .font(type_::SMALL)
            .color(palette.muted)
            .truncate()
            .shrink()
            .grow(1.0),
        None => el().grow(1.0),
    });
    if connection.can_reconnect() {
        strip = strip.child(
            strip_action("connection/reconnect", "Reconnect", true, palette)
                .on_press(App::reconnect),
        );
        if environments {
            strip = strip.child(
                strip_action("connection/environments", "Environments", false, palette)
                    .on_press(|app: &mut App| app.open_panel(Panel::Environments)),
            );
        }
    } else {
        strip = strip.pr(12.0);
    }
    Some(chat_column(strip).pt(8.0).pb(4.0))
}

/// The workspace column, `width` points wide: what the sidebar and details panel leave.
pub fn workspace(
    app: &App,
    palette: &Palette,
    sidebar_visible: bool,
    titlebar_inset: f32,
    width: f32,
) -> El {
    if let Some(panel) = app.panel {
        let mut column = col()
            .key("workspace")
            .role("main")
            .w(width.max(0.0))
            .h_full()
            .min_w(0.0)
            .child(panel_header(
                app,
                panel,
                palette,
                sidebar_visible,
                titlebar_inset,
            ));
        let environments = panel != Panel::Environments;
        if let Some(banner) = connection_banner(&app.vm.connection, environments, palette) {
            column = column.child(banner);
        }
        return column.child(panel_view(app, panel, palette, width));
    }
    let kit = palette.kit();
    let body = app.vm.conversation.as_ref().map_or_else(
        || no_thread(app, palette),
        |conversation| timeline_view(app, conversation, &kit, palette),
    );
    let mut column = col()
        .key("workspace")
        .role("main")
        .w(width.max(0.0))
        .h_full()
        .min_w(0.0)
        .child(header(app, palette, sidebar_visible, titlebar_inset, width));
    if let Some(banner) = connection_banner(&app.vm.connection, true, palette) {
        column = column.child(banner);
    }
    column = column
        .child(body)
        .child(composer::composer(app, &kit, palette));
    if app.ui.terminal_open {
        column = column.child(crate::motion::panel_slide(
            terminal::drawer(app, palette),
            Edge::Bottom,
        ));
    }
    column
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rune::{Env, Runtime};
    use t3_client_runtime::view_model::{
        ConversationModel, InspectorModel, ProjectBadge, ProjectColor, RowStatus, TimelineEntry,
    };

    use crate::app::App;

    fn conversation(turns: usize) -> ConversationModel {
        let entries = (0..turns)
            .flat_map(|turn| {
                [
                    TimelineEntry::User {
                        id: format!("ask{turn}"),
                        text: format!("Question number {turn}"),
                    },
                    TimelineEntry::Assistant {
                        id: format!("reply{turn}"),
                        text: "A reply long enough to take a few lines of the timeline, \
                            so that forty of them overflow any window."
                            .into(),
                        streaming: false,
                    },
                ]
            })
            .collect();
        ConversationModel {
            thread_id: "t1".into(),
            title: "Share links".into(),
            project_title: "postplan".into(),
            badge: ProjectBadge {
                monogram: "PP".into(),
                color: ProjectColor::Orange,
            },
            cwd: Some("/w/postplan".into()),
            status: RowStatus::Idle,
            entries: Arc::new(entries),
            loaded: true,
            vcs: None,
            worktree: false,
        }
    }

    fn inspector_model() -> InspectorModel {
        InspectorModel {
            cwd: Some("/w/postplan".into()),
            worktree: false,
            loaded: true,
            is_repo: true,
            branch: Some("main".into()),
            ahead: 0,
            behind: 0,
            insertions: 0,
            deletions: 0,
            files: Vec::new(),
            diff: None,
        }
    }

    fn shell(app: App, size: (f32, f32)) -> Runtime<App> {
        let mut runtime = crate::app()
            .init(move || app)
            .headless_runtime(size, Env::new(true, 1.0));
        settle(&mut runtime);
        runtime
    }

    fn settle(runtime: &mut Runtime<App>) {
        for _ in 0..60 {
            runtime.frame(1.0 / 60.0);
        }
    }

    fn rect(runtime: &Runtime<App>, key: &str) -> [f32; 4] {
        runtime
            .presented(key)
            .unwrap_or_else(|| panic!("{key} is on screen"))
            .0
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.5
    }

    fn drag(runtime: &mut Runtime<App>, from: (f32, f32), by: (f32, f32)) {
        runtime.pointer_move(from.0, from.1);
        runtime.frame(1.0 / 60.0);
        runtime.pointer_down(from.0, from.1);
        runtime.frame(1.0 / 60.0);
        for step in 1..=4_u8 {
            let t = f32::from(step) / 4.0;
            runtime.pointer_move(from.0 + by.0 * t, from.1 + by.1 * t);
            runtime.frame(1.0 / 60.0);
        }
        runtime.pointer_up(from.0 + by.0, from.1 + by.1);
        settle(runtime);
    }

    #[test]
    fn scroll_to_end_floats_in_while_scrolled_up_and_glides_back() {
        let mut app = App::default();
        app.vm.conversation = Some(conversation(40));
        let mut runtime = shell(app, (1100.0, 700.0));
        assert!(
            runtime.presented("timeline/scroll-to-end").is_none(),
            "a timeline at its end offers nothing"
        );
        let [x, y, w, h] = rect(&runtime, "timeline");
        runtime.wheel(x + w / 2.0, y + h / 2.0, 600.0);
        runtime.frame(1.0 / 60.0);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.timeline_ui.scrolled_up());
        let lane = |runtime: &Runtime<App>| {
            runtime
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some("timeline/scroll-to-end/lane"))
                .map(|element| (element.opacity, element.rect[1]))
        };
        let mut entering = lane(&runtime);
        for _ in 0..4 {
            if entering.is_some() {
                break;
            }
            runtime.frame(1.0 / 60.0);
            entering = lane(&runtime);
        }
        let (shown, top) = entering.expect("the pill mounts on the next poll");
        settle(&mut runtime);
        let (_, rest) = lane(&runtime).expect("the pill rests");
        assert!(
            shown < 1.0 && top > rest,
            "it fades and rises in: {shown}, {top} → {rest}"
        );
        let pill = rect(&runtime, "timeline/scroll-to-end");
        assert!(
            close(pill[0] + pill[2] / 2.0, x + w / 2.0),
            "centred over the timeline"
        );
        assert!(
            pill[1] + pill[3] < y + h && pill[1] + pill[3] > y + h - 40.0,
            "floating at its foot: {pill:?} in {:?}",
            [x, y, w, h]
        );
        runtime.pointer_move(pill[0] + pill[2] / 2.0, pill[1] + pill[3] / 2.0);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.cursor(), rune::Cursor::Pointer);

        // The lane around the pill lets the wheel through to the timeline.
        runtime.wheel(x + 40.0, pill[1] + pill[3] / 2.0, -30.0);
        settle(&mut runtime);
        assert!(
            runtime.state.timeline_ui.scrolled_up(),
            "still above the end"
        );

        runtime.click("timeline/scroll-to-end");
        settle(&mut runtime);
        settle(&mut runtime);
        assert!(!runtime.state.timeline_ui.scrolled_up(), "back at the end");
        assert!(runtime.presented("timeline/scroll-to-end").is_none());
    }

    #[test]
    fn the_details_panel_slides_in_and_its_edge_drags_between_bounds() {
        let mut app = App::default();
        app.vm.conversation = Some(conversation(2));
        let mut runtime = shell(app, (1440.0, 900.0));
        // `App::toggle_inspector` derives the panel from the store; this one has no thread, so
        // the model arrives the way the toggle's commit brings it.
        runtime.update(|app, tx| {
            tx.animated();
            app.ui.inspector_open = true;
            app.vm.inspector = Some(inspector_model());
        });
        runtime.frame(1.0 / 60.0);
        runtime.frame(1.0 / 60.0);
        let entering = rect(&runtime, "inspector");
        settle(&mut runtime);
        let panel = rect(&runtime, "inspector");
        assert!(
            close(panel[0] + panel[2], 1440.0) && close(panel[2], 380.0),
            "a 380pt panel at the window's edge: {panel:?}"
        );
        assert!(
            entering[0] > panel[0] + 1.0,
            "it slid in from the edge: {entering:?}"
        );
        let workspace = rect(&runtime, "workspace");
        assert!(
            close(workspace[0] + workspace[2], panel[0]),
            "the workspace ends where it starts"
        );

        let handle = rect(&runtime, "inspector/resize");
        let grip = (handle[0] + handle[2] / 2.0, handle[1] + handle[3] / 2.0);
        runtime.pointer_move(grip.0, grip.1);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.cursor(), rune::Cursor::ResizeColumn);
        drag(&mut runtime, grip, (-100.0, 0.0));
        assert!(close(runtime.state.timeline_ui.inspector_width(), 480.0));
        let panel = rect(&runtime, "inspector");
        assert!(
            close(panel[2], 480.0) && close(panel[0] + panel[2], 1440.0),
            "{panel:?}"
        );
        let workspace = rect(&runtime, "workspace");
        assert!(close(workspace[0] + workspace[2], panel[0]));

        let grip = (panel[0] + 4.0, grip.1);
        drag(&mut runtime, grip, (-400.0, 0.0));
        assert!(
            close(rect(&runtime, "inspector")[2], 600.0),
            "no wider than 600pt"
        );
        let grip = (rect(&runtime, "inspector")[0] + 4.0, grip.1);
        drag(&mut runtime, grip, (500.0, 0.0));
        assert!(
            close(rect(&runtime, "inspector")[2], 260.0),
            "no narrower than 260pt"
        );

        runtime.click("inspector/close");
        runtime.frame(1.0 / 60.0);
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime.presented("inspector").is_some(),
            "it slides out, not off"
        );
        settle(&mut runtime);
        assert!(runtime.presented("inspector").is_none());
    }

    #[test]
    fn the_terminal_slides_up_and_its_top_edge_drags_between_bounds() {
        let mut app = App::default();
        app.vm.conversation = Some(conversation(2));
        let mut runtime = shell(app, (1280.0, 900.0));
        runtime.click("header/terminal");
        runtime.frame(1.0 / 60.0);
        runtime.frame(1.0 / 60.0);
        let entering = rect(&runtime, "terminal");
        settle(&mut runtime);
        let drawer = rect(&runtime, "terminal");
        assert!(
            close(drawer[3], 280.0) && close(drawer[1] + drawer[3], 900.0),
            "a 280pt drawer at the foot: {drawer:?}"
        );
        assert!(entering[1] > drawer[1] + 1.0, "it slid up: {entering:?}");

        let handle = rect(&runtime, "terminal/resize");
        let grip = (handle[0] + handle[2] / 2.0, handle[1] + handle[3] / 2.0);
        runtime.pointer_move(grip.0, grip.1);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.cursor(), rune::Cursor::ResizeRow);
        drag(&mut runtime, grip, (0.0, -100.0));
        let drawer = rect(&runtime, "terminal");
        assert!(
            close(drawer[3], 380.0) && close(drawer[1] + drawer[3], 900.0),
            "{drawer:?}"
        );
        let composer = rect(&runtime, "composer");
        assert!(
            composer[1] + composer[3] <= drawer[1] + 0.5,
            "the composer rides above it"
        );

        drag(&mut runtime, (grip.0, drawer[1] + 3.0), (0.0, -600.0));
        assert!(
            close(rect(&runtime, "terminal")[3], 520.0),
            "no taller than 520pt"
        );
        let top = rect(&runtime, "terminal")[1];
        drag(&mut runtime, (grip.0, top + 3.0), (0.0, 600.0));
        assert!(
            close(rect(&runtime, "terminal")[3], 140.0),
            "no shorter than 140pt"
        );
    }
}
