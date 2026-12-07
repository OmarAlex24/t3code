//! The workspace column: header breadcrumb, conversation timeline, composer dock and the
//! collapsible terminal drawer.

use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Kit, TextArea};
use t3_client_runtime::store::ConnectionStatus;
use t3_client_runtime::view_model::{ConversationModel, TerminalModel};

use crate::app::App;
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::{glyph, icon_button, monogram, timeline};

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
            crumbs = crumbs.child(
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
                    ),
            );
        }
    } else {
        crumbs = crumbs.child(
            text("T3 Code")
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        );
    }
    let mut terminal_toggle = icon_button(
        "header/terminal",
        "Toggle terminal",
        &icons::PANEL_BOTTOM,
        palette,
    );
    terminal_toggle = if app.vm.conversation.is_some() || app.ui.terminal_open {
        terminal_toggle.on_press(App::toggle_terminal)
    } else {
        // The drawer runs a shell in a thread's checkout; with no thread there is nothing to open.
        terminal_toggle.disabled(true).opacity(0.4)
    };
    if app.ui.terminal_open {
        terminal_toggle = terminal_toggle.fill(palette.accent);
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
        .child(icon_button(
            "header/notes",
            "Thread notes",
            &icons::NOTEBOOK,
            palette,
        ))
        .child(terminal_toggle)
        .child(icon_button(
            "header/details",
            "Thread details",
            &icons::PANEL_RIGHT,
            palette,
        ))
}

/// Centres `child` in a column no wider than the chat width.
fn chat_column(child: El) -> El {
    row()
        .w_full()
        .justify_center()
        .px(24.0)
        .child(col().w_full().max_w(metrics::CHAT_MAX_WIDTH).child(child))
}

fn timeline_view(conversation: &ConversationModel, kit: &Kit, palette: &Palette) -> El {
    if !conversation.loaded {
        return placeholder("Loading conversation…", palette);
    }
    if conversation.entries.is_empty() {
        return placeholder("Send a message to start this thread.", palette);
    }
    let mut entries = col().w_full().gap(18.0).pt(28.0).pb(24.0);
    for item in &conversation.entries {
        entries = entries.child(timeline::entry(item, kit, palette));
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

fn send_button(app: &App, palette: &Palette) -> El {
    let has_draft = !app.draft.text.trim().is_empty();
    let (glyph_icon, fill, ink) = if app.vm.composer.running {
        (&icons::SQUARE, palette.foreground, palette.background)
    } else if has_draft && app.vm.composer.enabled {
        (
            &icons::ARROW_UP,
            palette.primary,
            palette.primary_foreground,
        )
    } else {
        (&icons::ARROW_UP, palette.send_idle, palette.muted)
    };
    el().key("composer/send")
        .role("button")
        .label(if app.vm.composer.running {
            "Stop"
        } else {
            "Send"
        })
        .size(32.0, 32.0)
        .radius(16.0)
        .center()
        .fill(fill)
        .on_press(if app.vm.composer.running {
            App::interrupt
        } else {
            App::submit
        })
        .child(glyph(glyph_icon, 16.0, ink))
}

fn composer(app: &App, kit: &Kit, palette: &Palette) -> El {
    let editor = TextArea::new(&app.draft)
        .placeholder(app.vm.composer.placeholder.clone())
        .label("Message")
        .plain()
        .width(None)
        .auto_grow(2, 8)
        .on_edit(|app: &mut App| &mut app.draft)
        .on_submit(|app: &mut App, _: &mut Tx| app.submit())
        .build(kit);
    let model = row()
        .gap(6.0)
        .center_y()
        .px(8.0)
        .h(32.0)
        .radius(metrics::RADIUS_MD)
        .hover(palette.accent)
        .child(glyph(&icons::REPLAY, 14.0, palette.warning))
        .child(
            text(app.vm.composer.model_label.clone())
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        );
    let footer = row()
        .w_full()
        .gap(4.0)
        .center_y()
        .child(icon_button(
            "composer/attach",
            "Attach files",
            &icons::PAPERCLIP,
            palette,
        ))
        .child(el().grow(1.0))
        .child(model)
        .child(send_button(app, palette));
    let mut card = col()
        .key("composer")
        .w_full()
        .pt(12.0)
        .px(12.0)
        .pb(10.0)
        .gap(6.0)
        .radius(metrics::RADIUS_XL + 2.0)
        .fill(palette.card)
        .border(1.0, palette.border)
        .child(el().px(4.0).w_full().child(editor))
        .child(footer);
    card = if palette.dark {
        card.shadow(14.0, 32.0, rune::Color::BLACK.alpha(0.45))
    } else {
        card.shadow(1.0, 2.0, rune::Color::BLACK.alpha(0.05))
    };
    chat_column(card).pb(20.0)
}

fn terminal_drawer(terminal: Option<&TerminalModel>, can_start: bool, palette: &Palette) -> El {
    let title = terminal.map_or_else(|| "Terminal".to_owned(), |terminal| terminal.title.clone());
    let cwd = terminal
        .map(|terminal| terminal.cwd.clone())
        .unwrap_or_default();
    let head = row()
        .h(36.0)
        .w_full()
        .px(12.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(glyph(&icons::TERMINAL, 14.0, palette.muted))
        .child(
            text(title)
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        )
        .child(
            text(cwd)
                .font(type_::MONO)
                .color(palette.secondary)
                .truncate()
                .shrink(),
        )
        .child(el().grow(1.0))
        .child(icon_button(
            "terminal/new",
            "New terminal",
            &icons::PLUS,
            palette,
        ))
        .child(
            icon_button("terminal/close", "Close terminal", &icons::X, palette)
                .on_press(App::toggle_terminal),
        );
    let mut lines = col().w_full().px(14.0).py(10.0);
    match terminal {
        Some(terminal) => {
            for line in &terminal.lines {
                lines = lines.child(
                    text(if line.is_empty() {
                        " ".to_owned()
                    } else {
                        line.clone()
                    })
                    .font(type_::MONO)
                    .color(palette.foreground),
                );
            }
            if terminal.status != "running" {
                lines = lines.child(
                    text(format!("[process {}]", terminal.status))
                        .font(type_::MONO)
                        .color(palette.muted),
                );
            }
        }
        None => {
            lines = lines.child(
                text(if can_start {
                    "Starting shell…"
                } else {
                    "This thread has no working directory for a shell."
                })
                .font(type_::MONO)
                .color(palette.muted),
            );
        }
    }
    col()
        .key("terminal")
        .role("region")
        .label("Terminal")
        .w_full()
        .h(metrics::TERMINAL_HEIGHT)
        .fill(palette.terminal)
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.border)
        .child(head)
        .child(
            lines
                .key("terminal/scroll")
                .scroll(ScrollSpec::stick_bottom())
                .grow(1.0)
                .min_h(0.0),
        )
}

fn no_thread(palette: &Palette) -> El {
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
        );
    col()
        .key("timeline/none")
        .w_full()
        .grow(1.0)
        .center()
        .child(prompt)
}

/// A quiet status pill under the header while the server is not live.
fn connection_banner(connection: &ConnectionStatus, palette: &Palette) -> Option<El> {
    let (glyph_icon, ink, title, detail, fill) = match connection {
        ConnectionStatus::Live => return None,
        ConnectionStatus::Connecting => (
            &icons::LOADER,
            palette.muted,
            "Connecting to the server…",
            None,
            palette.accent,
        ),
        ConnectionStatus::Offline(reason) => (
            &icons::WIFI_OFF,
            palette.error,
            "Offline",
            Some(reason.clone()),
            palette.error.alpha(0.08),
        ),
    };
    let mut pill = row()
        .key("connection")
        .role("status")
        .label(match &detail {
            Some(reason) => format!("{title}: {reason}"),
            None => title.to_owned(),
        })
        .h(30.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .max_w(metrics::CHAT_MAX_WIDTH)
        .radius(15.0)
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
    Some(row().w_full().justify_center().px(24.0).pb(4.0).child(pill))
}

/// The workspace column.
pub fn workspace(app: &App, palette: &Palette, sidebar_visible: bool) -> El {
    let kit = palette.kit();
    let body = app.vm.conversation.as_ref().map_or_else(
        || no_thread(palette),
        |conversation| timeline_view(conversation, &kit, palette),
    );
    let mut column = col()
        .key("workspace")
        .role("main")
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .child(header(app, palette, sidebar_visible));
    if let Some(banner) = connection_banner(&app.vm.connection, palette) {
        column = column.child(banner);
    }
    column = column.child(body).child(composer(app, &kit, palette));
    if app.ui.terminal_open {
        let can_start = app
            .vm
            .conversation
            .as_ref()
            .is_some_and(|conversation| conversation.cwd.is_some());
        column = column.child(terminal_drawer(
            app.vm.terminal.as_ref(),
            can_start,
            palette,
        ));
    }
    column
}
