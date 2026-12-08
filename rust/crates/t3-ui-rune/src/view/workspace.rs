//! The workspace column: header breadcrumb, connection banner, conversation timeline, composer
//! dock and the collapsible terminal drawer.

use rune::tok::{TextStyle, motion};
use rune::{Anim, Cursor, El, ScrollSpec, col, el, row, text};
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
            .child(
                titlebar_button(
                    "header/sidebar",
                    "Show sidebar",
                    "Show sidebar",
                    &icons::PANEL_LEFT,
                    palette,
                )
                .on_press(App::show_sidebar),
            )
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
    col()
        .key("timeline")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        // The web's `--workspace-titlebar-scroll-fade-height`: turns fade out under the header.
        .scroll_edge_fade(24.0)
        .child(chat_column(entries))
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

/// The workspace column, `width` points wide.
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
            .grow(1.0)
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
        .grow(1.0)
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
        column = column.child(terminal::drawer(app, palette));
    }
    column
}
