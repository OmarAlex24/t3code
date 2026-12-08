//! The left sidebar: wordmark, search, the thread list with status, settled count and footer.

use rune::{El, ScrollSpec, col, el, row, text};
use t3_client_runtime::store::ConnectionStatus;
use t3_client_runtime::view_model::SidebarRow;

use crate::app::{App, Overlay, Panel};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{GLOBE, KEYBOARD, LAPTOP, PLUG};
use crate::view::{glyph, icon_button, monogram, status_badge};

fn wordmark(palette: &Palette) -> El {
    row()
        .key("sidebar/top")
        .h(metrics::TOPBAR_HEIGHT)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .window_drag()
        .child(
            icon_button(
                "sidebar/toggle",
                "Hide sidebar",
                &icons::PANEL_LEFT,
                palette,
            )
            .on_press(App::hide_sidebar),
        )
        .child(
            row()
                .child(text("T3").font(type_::BRAND).color(palette.foreground))
                .child(
                    text(" Code")
                        .font(type_::BRAND_LIGHT)
                        .color(palette.foreground),
                ),
        )
}

/// The search button and, beside it rather than inside it, the Add project and New thread
/// buttons: a button never nests another.
fn search(palette: &Palette) -> El {
    let open_palette = row()
        .key("sidebar/search")
        .role("button")
        .label("Search threads and commands")
        .on_press(|app: &mut App| app.open_overlay(Overlay::Palette))
        .h_full()
        .grow(1.0)
        .pl(8.0)
        .gap(8.0)
        .center_y()
        .child(glyph(&icons::SEARCH, 16.0, palette.muted))
        .child(
            text("Search")
                .font(type_::BODY)
                .color(palette.muted)
                .grow(1.0),
        )
        .child(crate::view::kbd("Ctrl K", palette).mr(4.0));
    row()
        .key("sidebar/search-bar")
        .h(36.0)
        .mx(8.0)
        .pr(2.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .hover(palette.row_hover)
        .child(open_palette)
        .child(
            icon_button(
                "sidebar/add-project",
                "Add project",
                &icons::FOLDER_PLUS,
                palette,
            )
            .on_press(|app: &mut App| app.toggle_overlay(Overlay::AddProject)),
        )
        .child(
            icon_button(
                "sidebar/new-thread",
                "New thread",
                &icons::SQUARE_PEN,
                palette,
            )
            .on_press(App::new_thread),
        )
}

fn thread_row(item: &SidebarRow, palette: &Palette) -> El {
    let thread_id = item.thread_id.clone();
    let head = row()
        .gap(8.0)
        .center_y()
        .child(monogram(&item.badge, palette))
        .child(
            text(item.project_title.clone())
                .font(type_::SMALL)
                .color(palette.secondary)
                .truncate()
                .grow(1.0),
        )
        .child(status_badge(item.status, &item.meta, palette));
    let title = text(item.title.clone())
        .font(type_::BODY)
        .color(palette.foreground)
        .truncate();
    let mut body = col().gap(3.0).child(head).child(title);
    if let Some(branch) = &item.branch {
        body = body.child(
            row()
                .gap(6.0)
                .center_y()
                .child(glyph(&icons::GIT_BRANCH, 12.0, palette.secondary))
                .child(
                    text(branch.clone())
                        .font(type_::SMALL)
                        .color(palette.secondary)
                        .truncate()
                        .grow(1.0),
                )
                .child(glyph(&icons::REPLAY, 12.0, palette.secondary)),
        );
    }
    let mut item_el = el()
        .key(format!("thread/{}", item.thread_id))
        .role("button")
        .label(item.title.clone())
        .mx(8.0)
        .px(10.0)
        .py(9.0)
        .radius(10.0)
        .hover(palette.row_hover)
        .on_press(move |app: &mut App| app.select_thread(&thread_id))
        .child(body.w_full());
    if item.selected {
        item_el = item_el.fill(palette.row_selected);
        if !palette.dark {
            item_el = item_el.border(1.0, palette.border).shadow(
                1.0,
                2.0,
                rune::Color::BLACK.alpha(0.04),
            );
        }
    }
    item_el
}

/// A collapsible section heading: its name, count and a chevron that turns when open.
fn section(key: &str, name: &str, count: usize, open: bool, palette: &Palette) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(format!("{name} ({count})"))
        .expanded(open)
        .h(32.0)
        .mx(8.0)
        .px(10.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .hover(palette.row_hover)
        .child(
            text(name.to_owned())
                .font(type_::BODY)
                .color(palette.muted)
                .grow(1.0),
        )
        .child(
            text(count.to_string())
                .font(type_::SMALL)
                .color(palette.muted)
                .mr(6.0),
        )
        .child(glyph(
            if open {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            },
            14.0,
            palette.muted,
        ))
}

fn quiet_line(key: &str, words: &str, palette: &Palette) -> El {
    row().key(key.to_owned()).mx(8.0).px(10.0).py(6.0).child(
        text(words.to_owned())
            .font(type_::SMALL)
            .color(palette.secondary),
    )
}

/// A footer button that opens `panel`, lit while it is open.
fn panel_button(
    app: &App,
    key: &str,
    label: &str,
    glyph_icon: &'static rune::Icon,
    panel: Panel,
    palette: &Palette,
) -> El {
    let mut button = icon_button(key, label, glyph_icon, palette)
        .checked(app.panel == Some(panel))
        .on_press(move |app: &mut App| app.toggle_panel(panel));
    if app.panel == Some(panel) {
        button = button.fill(palette.accent);
    }
    button
}

fn footer(app: &App, palette: &Palette) -> El {
    let remote = app.store.read(|state| {
        state
            .server_link()
            .is_some_and(|link| link.kind == t3_client_runtime::store::ServerLinkKind::Paired)
    });
    let ink = match app.vm.connection {
        ConnectionStatus::Live => palette.success,
        ConnectionStatus::Offline(_) => palette.error,
        _ => palette.warning,
    };
    let environment = row()
        .key("sidebar/environment")
        .role("button")
        .label(if remote {
            "Environments: a paired server"
        } else {
            "Environments: this computer"
        })
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .hover(palette.accent)
        .on_press(|app: &mut App| app.toggle_panel(Panel::Environments))
        .child(el().size(7.0, 7.0).radius(3.5).fill(ink))
        .child(glyph(
            if remote { &GLOBE } else { &LAPTOP },
            15.0,
            palette.muted,
        ));
    row()
        .key("sidebar/footer")
        .h(48.0)
        .px(10.0)
        .gap(4.0)
        .center_y()
        .child(
            icon_button("sidebar/settings", "Settings", &icons::SETTINGS, palette)
                .on_press(|app: &mut App| app.open_overlay(Overlay::Settings)),
        )
        .child(panel_button(
            app,
            "sidebar/review",
            "Source control",
            &icons::GIT_COMPARE,
            Panel::Git,
            palette,
        ))
        .child(panel_button(
            app,
            "sidebar/mcp",
            "MCP servers",
            &PLUG,
            Panel::Mcp,
            palette,
        ))
        .child(panel_button(
            app,
            "sidebar/keybindings",
            "Keyboard shortcuts",
            &KEYBOARD,
            Panel::Keybindings,
            palette,
        ))
        .child(row().grow(1.0).h(1.0))
        .child(environment)
}

fn empty(has_projects: bool, palette: &Palette) -> El {
    let (title, body) = if has_projects {
        (
            "No threads yet",
            "Threads you start in T3 Code show up here.",
        )
    } else {
        (
            "No projects yet",
            "Projects you add in T3 Code show up here.",
        )
    };
    col()
        .key("sidebar/empty")
        .px(20.0)
        .py(16.0)
        .gap(4.0)
        .child(
            text(title)
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        )
        .child(text(body).font(type_::SMALL).color(palette.muted).wrap())
}

/// The sidebar column.
pub fn sidebar(app: &App, palette: &Palette) -> El {
    let model = &app.vm.sidebar;
    let mut list = col().key("sidebar/threads").gap(2.0).pb(8.0);
    // Before the shell is live an empty list means "not loaded", which the banner says.
    if model.rows.is_empty() && app.vm.connection == ConnectionStatus::Live {
        list = list.child(empty(model.has_projects, palette));
    }
    for item in &model.rows {
        list = list.child(thread_row(item, palette));
    }
    if model.settled_count > 0 {
        list = list.child(
            section(
                "sidebar/settled",
                "Settled",
                model.settled_count,
                app.ui.settled_open,
                palette,
            )
            .mt(6.0)
            .on_press(App::toggle_settled),
        );
        for item in &model.settled {
            list = list.child(thread_row(item, palette));
        }
    }
    list = list.child(
        section(
            "sidebar/archived",
            "Archived",
            model.archived_count,
            app.ui.archived_open,
            palette,
        )
        .on_press(App::toggle_archived),
    );
    if model.archived_loading && app.vm.connection.can_reconnect() {
        list = list.child(
            quiet_line(
                "sidebar/archived-offline",
                "Offline. Retry to load archived threads.",
                palette,
            )
            .role("button")
            .label("Offline. Retry the connection to load archived threads")
            .radius(metrics::RADIUS_MD)
            .hover(palette.row_hover)
            .on_press(App::reconnect),
        );
    } else if model.archived_loading {
        list = list.child(quiet_line(
            "sidebar/archived-loading",
            "Loading archived threads…",
            palette,
        ));
    } else if app.ui.archived_open && model.archived.is_empty() {
        list = list.child(quiet_line(
            "sidebar/archived-empty",
            "No archived threads.",
            palette,
        ));
    }
    for item in &model.archived {
        list = list.child(thread_row(item, palette).opacity(0.72));
    }
    col()
        .key("sidebar")
        .role("navigation")
        .label("Threads")
        .w(metrics::SIDEBAR_WIDTH)
        .h_full()
        .fill(palette.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], palette.border)
        .child(wordmark(palette))
        .child(search(palette).mb(8.0))
        .child(list.scroll(ScrollSpec::default()).grow(1.0).min_h(0.0))
        .child(footer(app, palette))
}
