//! The workspace column: header breadcrumb, connection banner, conversation timeline, composer
//! dock and the collapsible terminal drawer.

use rune::{El, ScrollSpec, col, row, text};
use rune_kit::Kit;
use t3_client_runtime::store::ConnectionStatus;
use t3_client_runtime::view_model::ConversationModel;

use crate::app::{self, App, Panel};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{Bind, empty_state};
use crate::view::{
    ButtonLook, button, composer, git_panel, glyph, icon_button, keybindings_panel, mcp_panel,
    monogram, onboarding, terminal, timeline,
};

fn toggle(
    key: &str,
    label: &str,
    glyph_icon: &'static rune::Icon,
    on: bool,
    enabled: bool,
    palette: &Palette,
) -> El {
    let mut toggle = icon_button(key, label, glyph_icon, palette).checked(on);
    if !enabled && !on {
        // These panels belong to a thread; with no thread there is nothing to open.
        toggle = toggle.disabled(true).opacity(0.4);
    }
    if on {
        toggle = toggle.fill(palette.accent);
    }
    toggle
}

fn vcs_crumb(vcs: &t3_client_runtime::view_model::VcsLine, palette: &Palette) -> El {
    row()
        .ml(4.0)
        .gap(5.0)
        .center_y()
        .child(glyph(&icons::GIT_BRANCH, 13.0, palette.muted))
        .child(
            text(vcs.branch.clone())
                .font(type_::SMALL)
                .color(palette.muted),
        )
        .child(
            text(format!("+{}", vcs.insertions))
                .font(type_::MONO)
                .color(palette.addition),
        )
        .child(
            text(format!("-{}", vcs.deletions))
                .font(type_::MONO)
                .color(palette.deletion),
        )
}

/// The topbar over a panel: its name, the palette and a way back to the thread.
fn panel_header(app: &App, panel: Panel, palette: &Palette, sidebar_visible: bool) -> El {
    let mut crumbs = row().gap(8.0).center_y().grow(1.0).min_w(0.0);
    if !sidebar_visible {
        crumbs = crumbs.child(
            icon_button(
                "header/sidebar",
                "Show sidebar",
                &icons::PANEL_LEFT,
                palette,
            )
            .on_press(App::show_sidebar),
        );
    }
    if let Some(conversation) = app.vm.conversation.as_ref().filter(|_| panel == Panel::Git) {
        crumbs = crumbs
            .child(monogram(&conversation.badge, palette))
            .child(
                text(conversation.project_title.clone())
                    .font(type_::BODY)
                    .color(palette.muted)
                    .truncate()
                    .shrink(),
            )
            .child(text("/").font(type_::BODY).color(palette.muted.alpha(0.6)));
    }
    crumbs = crumbs.child(
        text(panel.title())
            .font(type_::BODY_MEDIUM)
            .color(palette.foreground)
            .truncate()
            .shrink(),
    );
    row()
        .key("header")
        .h(metrics::TOPBAR_HEIGHT)
        .w_full()
        .px(20.0)
        .gap(6.0)
        .center_y()
        .window_drag()
        .child(crumbs)
        .child(
            icon_button(
                "header/palette",
                "Command palette",
                &icons::COMMAND,
                palette,
            )
            .on_press(|app: &mut App| app.toggle_overlay(crate::app::Overlay::Palette)),
        )
        .child(
            icon_button(
                "header/close-panel",
                "Back to the thread",
                &icons::X,
                palette,
            )
            .on_press(App::close_panel),
        )
}

fn header(app: &App, palette: &Palette, sidebar_visible: bool) -> El {
    let mut crumbs = row().gap(8.0).center_y().grow(1.0).min_w(0.0);
    if !sidebar_visible {
        crumbs = crumbs.child(
            icon_button(
                "header/sidebar",
                "Show sidebar",
                &icons::PANEL_LEFT,
                palette,
            )
            .on_press(App::show_sidebar),
        );
    }
    if let Some(conversation) = &app.vm.conversation {
        crumbs = crumbs
            .child(monogram(&conversation.badge, palette))
            .child(
                text(conversation.project_title.clone())
                    .font(type_::BODY)
                    .color(palette.muted),
            )
            .child(text("/").font(type_::BODY).color(palette.muted.alpha(0.6)))
            .child(
                text(conversation.title.clone())
                    .font(type_::BODY_MEDIUM)
                    .color(palette.foreground)
                    .truncate()
                    .shrink(),
            );
        if let Some(vcs) = &conversation.vcs {
            crumbs = crumbs.child(vcs_crumb(vcs, palette));
        }
    } else {
        crumbs = crumbs.child(
            text("T3 Code")
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        );
    }
    let has_thread = app.vm.conversation.is_some();
    let mut terminal_toggle = toggle(
        "header/terminal",
        "Toggle terminal",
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
        &icons::PANEL_RIGHT,
        app.ui.inspector_open,
        has_thread,
        palette,
    );
    if has_thread || app.ui.inspector_open {
        details_toggle = details_toggle.on_press(App::toggle_inspector);
    }
    row()
        .key("header")
        .h(metrics::TOPBAR_HEIGHT)
        .w_full()
        .px(20.0)
        .gap(6.0)
        .center_y()
        .window_drag()
        .child(crumbs)
        .child(
            icon_button(
                "header/palette",
                "Command palette",
                &icons::COMMAND,
                palette,
            )
            .on_press(|app: &mut App| app.toggle_overlay(crate::app::Overlay::Palette)),
        )
        .child(
            icon_button(
                "header/git",
                "Source control (Ctrl Shift G)",
                &icons::GIT_BRANCH,
                palette,
            )
            .on_press(|app: &mut App| app.open_panel(Panel::Git)),
        )
        .child(terminal_toggle)
        .child(details_toggle)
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
    let mut entries = col().w_full().gap(18.0).pt(28.0).pb(24.0);
    for item in conversation.entries.iter() {
        entries = entries.child(timeline::entry(app, item, kit, palette));
    }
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

fn no_thread(app: &App, palette: &Palette) -> El {
    if app.ui.selected_thread.is_some() {
        return placeholder("Creating thread…", palette).key("timeline/none");
    }
    let prompt = col()
        .gap(6.0)
        .items_center()
        .child(
            text("Pick a thread")
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        )
        .child(
            text("Its conversation, tool calls and terminal open here.")
                .font(type_::SMALL)
                .color(palette.muted),
        )
        .child(
            row()
                .mt(10.0)
                .gap(8.0)
                .child(
                    button(
                        "empty/new-thread",
                        "New thread",
                        ButtonLook::Outline,
                        palette,
                    )
                    .on_press(App::new_thread),
                )
                .child(
                    button(
                        "empty/palette",
                        "Search  Ctrl K",
                        ButtonLook::Ghost,
                        palette,
                    )
                    .on_press(|app: &mut App| {
                        app.open_overlay(crate::app::Overlay::Palette);
                    }),
                ),
        );
    col()
        .key("timeline/none")
        .w_full()
        .grow(1.0)
        .center()
        .child(prompt)
}

/// A quiet status pill under the header while the server is not live; Reconnect retries now,
/// and `environments` offers the way to another server (or back to the local one).
fn connection_banner(
    connection: &ConnectionStatus,
    environments: bool,
    palette: &Palette,
) -> Option<El> {
    let (glyph_icon, ink, title, detail, fill) = match connection {
        ConnectionStatus::Live => return None,
        ConnectionStatus::Connecting => (
            &icons::LOADER,
            palette.muted,
            "Connecting to the server…".to_owned(),
            None,
            palette.accent,
        ),
        ConnectionStatus::Reconnecting { attempt, reason } => (
            &icons::LOADER,
            palette.warning,
            format!("Reconnecting (attempt {attempt})"),
            Some(reason.clone()),
            palette.warning.alpha(0.08),
        ),
        ConnectionStatus::Offline(reason) => (
            &icons::WIFI_OFF,
            palette.error,
            "Offline".to_owned(),
            Some(reason.clone()),
            palette.error.alpha(0.08),
        ),
    };
    let mut pill = row()
        .key("connection")
        .role("status")
        .label(match &detail {
            Some(reason) => format!("{title}: {reason}"),
            None => title.clone(),
        })
        .h(32.0)
        .pl(12.0)
        .pr(4.0)
        .gap(8.0)
        .center_y()
        .max_w(metrics::CHAT_MAX_WIDTH)
        .radius(16.0)
        .fill(fill)
        .border(1.0, ink.alpha(0.2))
        .child(glyph(glyph_icon, 14.0, ink))
        .child(text(title).font(type_::SMALL_MEDIUM).color(ink));
    if let Some(reason) = detail {
        pill = pill.child(
            text(reason)
                .font(type_::SMALL)
                .color(palette.muted)
                .truncate()
                .shrink(),
        );
    }
    if connection.can_reconnect() {
        pill = pill.child(
            row()
                .key("connection/reconnect")
                .role("button")
                .label("Reconnect")
                .h(24.0)
                .px(10.0)
                .center()
                .radius(12.0)
                .fill(palette.foreground.alpha(0.08))
                .hover(palette.foreground.alpha(0.14))
                .on_press(App::reconnect)
                .child(
                    text("Reconnect")
                        .font(type_::SMALL_MEDIUM)
                        .color(palette.foreground),
                ),
        );
        if environments {
            pill = pill.child(
                row()
                    .key("connection/environments")
                    .role("button")
                    .label("Environments")
                    .h(24.0)
                    .px(10.0)
                    .center()
                    .radius(12.0)
                    .hover(palette.foreground.alpha(0.08))
                    .on_press(|app: &mut App| app.open_panel(Panel::Environments))
                    .child(
                        text("Environments")
                            .font(type_::SMALL_MEDIUM)
                            .color(palette.muted),
                    ),
            );
        }
    } else {
        pill = pill.pr(12.0);
    }
    Some(row().w_full().justify_center().px(24.0).pb(4.0).child(pill))
}

/// The workspace column, `width` points wide.
pub fn workspace(app: &App, palette: &Palette, sidebar_visible: bool, width: f32) -> El {
    if let Some(panel) = app.panel {
        let mut column = col()
            .key("workspace")
            .role("main")
            .grow(1.0)
            .h_full()
            .min_w(0.0)
            .child(panel_header(app, panel, palette, sidebar_visible));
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
        .child(header(app, palette, sidebar_visible));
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
