//! The left sidebar (`Sidebar.tsx`): wordmark, search, the thread cards, the Settled and Archived
//! shelves and the footer.

use rune::tok::TextStyle;
use rune::{Align, Color, El, Icon, ScrollSpec, col, el, row, text};
use t3_client_runtime::store::ConnectionStatus;
use t3_client_runtime::view_model::{RowStatus, SidebarRow};

use crate::app::{App, Overlay, Panel};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{GLOBE, KEYBOARD, LAPTOP, PLUG, dot};
use crate::view::{glyph, kbd, monogram, status_style};

/// `--workspace-controls-left` off macOS; there [`super::titlebar_lead`] clears the traffic
/// lights while they are drawn.
const CONTROLS_LEFT: f32 = 12.0;
/// `--workspace-titlebar-control-size`.
const CONTROL_SIZE: f32 = 28.0;
/// `--workspace-titlebar-control-gap`.
const CONTROL_GAP: f32 = 12.0;
/// `--sidebar-content-inset`: the gutter around every group.
const INSET: f32 = 8.0;
/// `--sidebar-row-content-inset`: a row's own horizontal padding.
const ROW_INSET: f32 = 10.0;
/// `--control-radius`.
const RADIUS: f32 = metrics::RADIUS_MD;
/// `text-2xs font-medium`.
const TINY_MEDIUM: TextStyle = TextStyle::new(11.0, 500.0).lh(16.0);

/// `--sidebar-icon-color`: the muted label, a step quieter.
fn icon_ink(palette: &Palette) -> Color {
    palette.muted.alpha(0.85)
}

/// `--sidebar-row-active`: the open thread's surface.
fn row_active(palette: &Palette) -> Color {
    if palette.dark {
        palette.foreground.alpha(0.11)
    } else {
        palette.row_selected
    }
}

/// A square `SidebarMenuButton size="icon"`: no chrome until hovered.
fn sidebar_button(
    key: &str,
    label: &str,
    glyph_icon: &'static Icon,
    size: f32,
    palette: &Palette,
) -> El {
    el().key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .size(size, size)
        .radius(RADIUS)
        .center()
        .hover(palette.row_hover)
        .child(glyph(glyph_icon, 16.0, icon_ink(palette)))
}

/// `SidebarChromeHeader`: the toggle at the window's control inset, then the wordmark.
fn wordmark(palette: &Palette, titlebar_inset: f32) -> El {
    row()
        .key("sidebar/top")
        .h(metrics::TOPBAR_HEIGHT)
        .pl(super::titlebar_lead(titlebar_inset, CONTROLS_LEFT + 1.0))
        .pr(12.0)
        .gap(CONTROL_GAP - 1.0)
        .center_y()
        .window_drag()
        .child(
            sidebar_button(
                "sidebar/toggle",
                "Hide sidebar",
                &icons::PANEL_LEFT_CLOSE,
                CONTROL_SIZE,
                palette,
            )
            .on_press(App::hide_sidebar),
        )
        .child(
            row()
                .key("sidebar/brand")
                .h(28.0)
                .gap(4.0)
                .center_y()
                .child(text("T3").font(type_::BRAND).color(palette.foreground))
                .child(text("Code").font(type_::BODY_MEDIUM).color(palette.muted)),
        )
}

/// `SidebarThreadHeader`: the search field and, beside it rather than inside it, the Add project
/// and New thread buttons: a button never nests another.
fn search(palette: &Palette) -> El {
    let open_palette = row()
        .key("sidebar/search")
        .role("button")
        .label("Search threads and commands")
        .on_press(|app: &mut App| app.open_overlay(Overlay::Palette))
        .h(32.0)
        .grow(1.0)
        .min_w(0.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(RADIUS)
        .hover(palette.row_hover)
        .child(glyph(&icons::SEARCH, 16.0, icon_ink(palette)))
        .child(
            text("Search")
                .font(type_::BODY_MEDIUM)
                .color(palette.muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(kbd("Ctrl K", palette));
    row()
        .key("sidebar/search-bar")
        .padding(INSET)
        .gap(4.0)
        .center_y()
        .child(open_palette)
        .child(
            sidebar_button(
                "sidebar/add-project",
                "Add project",
                &icons::FOLDER_PLUS,
                CONTROL_SIZE,
                palette,
            )
            .on_press(|app: &mut App| app.toggle_overlay(Overlay::AddProject)),
        )
        .child(
            sidebar_button(
                "sidebar/new-thread",
                "New thread",
                &icons::SQUARE_PEN,
                CONTROL_SIZE,
                palette,
            )
            .on_press(App::new_thread),
        )
}

/// The card's status slot: a coloured glyph and word, or the quiet age.
fn status_slot(status: RowStatus, meta: &str, palette: &Palette) -> El {
    match status_style(status, palette) {
        Some((glyph_icon, ink)) => row()
            .h(20.0)
            .gap(4.0)
            .center_y()
            .child(glyph(glyph_icon, 16.0, ink))
            .child(text(meta.to_owned()).font(type_::SMALL_MEDIUM).color(ink)),
        None => text(meta.to_owned())
            .font(type_::SMALL)
            .color(palette.secondary),
    }
}

/// A thread card: project and status on top, the title, then the branch when it has one.
/// Settled and archived cards recede to a lighter, quieter title.
fn thread_row(item: &SidebarRow, recede: bool, palette: &Palette) -> El {
    let thread_id = item.thread_id.clone();
    let top = row()
        .h(20.0)
        .gap(6.0)
        .center_y()
        .child(monogram(&item.badge, palette))
        .child(
            text(item.project_title.clone())
                .font(type_::SMALL)
                .color(palette.secondary)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(status_slot(item.status, &item.meta, palette));
    let title = row().h(20.0).mt(4.0).center_y().child(
        text(item.title.clone())
            .font(if recede {
                type_::BODY
            } else {
                type_::BODY_MEDIUM
            })
            .color(if recede {
                palette.foreground.alpha(0.75)
            } else {
                palette.foreground
            })
            .truncate()
            .grow(1.0)
            .min_w(0.0),
    );
    let mut card = col().px(ROW_INSET).py(INSET).child(top).child(title);
    if let Some(branch) = &item.branch {
        card = card.child(
            row()
                .h(16.0)
                .mt(2.0)
                .gap(6.0)
                .center_y()
                .child(glyph(&icons::GIT_BRANCH, 12.0, icon_ink(palette)))
                .child(
                    text(branch.clone())
                        .font(type_::SMALL)
                        .color(palette.secondary)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    let mut surface = el()
        .key(format!("thread/{}", item.thread_id))
        .role("button")
        .label(item.title.clone())
        .w_full()
        .radius(RADIUS)
        .on_press(move |app: &mut App| app.select_thread(&thread_id))
        .child(card.w_full());
    if item.selected {
        surface = surface.fill(row_active(palette));
        if !palette.dark {
            surface = surface.border(1.0, palette.border.alpha(0.7));
        }
    } else {
        surface = surface.hover(palette.row_hover);
    }
    el().w_full().px(INSET).py(2.0).child(surface)
}

/// `CollapsibleSectionHeader`: the shelf's name, its count and a chevron that turns when open.
fn section(key: &str, name: &str, count: usize, open: bool, palette: &Palette) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(format!("{name} ({count})"))
        .expanded(open)
        .h(32.0)
        .mx(INSET + 2.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(RADIUS)
        .child(
            text(name.to_owned())
                .font(type_::SMALL_MEDIUM)
                .color(palette.muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            text(count.to_string())
                .font(type_::SMALL)
                .color(palette.muted),
        )
        .child(glyph(
            if open {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            },
            12.0,
            palette.muted,
        ))
}

fn quiet_line(key: &str, words: &str, palette: &Palette) -> El {
    row()
        .key(key.to_owned())
        .mx(INSET + 2.0)
        .px(8.0)
        .py(6.0)
        .child(
            text(words.to_owned())
                .font(type_::SMALL)
                .color(palette.secondary)
                .wrap(),
        )
}

/// A footer button that opens `panel`, lit while it is open.
fn panel_button(
    app: &App,
    key: &str,
    label: &str,
    glyph_icon: &'static Icon,
    panel: Panel,
    palette: &Palette,
) -> El {
    let open = app.panel == Some(panel);
    let mut button = el()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .checked(open)
        .size(32.0, 32.0)
        .radius(RADIUS)
        .center()
        .on_press(move |app: &mut App| app.toggle_panel(panel))
        .child(glyph(
            glyph_icon,
            16.0,
            if open {
                palette.foreground
            } else {
                icon_ink(palette)
            },
        ));
    if open {
        button = button.fill(row_active(palette));
    } else {
        button = button.hover(palette.row_hover);
    }
    button
}

/// `SidebarChromeFooter`: the quiet utility buttons, then where this window is connected.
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
        .h(32.0)
        .px(ROW_INSET)
        .gap(8.0)
        .center_y()
        .radius(RADIUS)
        .hover(palette.row_hover)
        .on_press(|app: &mut App| app.toggle_panel(Panel::Environments))
        .child(dot(ink))
        .child(glyph(
            if remote { &GLOBE } else { &LAPTOP },
            16.0,
            icon_ink(palette),
        ));
    row()
        .key("sidebar/footer")
        .px(INSET)
        .pt(4.0)
        .pb(INSET)
        .gap(4.0)
        .center_y()
        .child(
            sidebar_button(
                "sidebar/settings",
                "Settings",
                &icons::SETTINGS,
                32.0,
                palette,
            )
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

/// The list's empty state: one quiet centred line, and the way to a first project.
fn empty(has_projects: bool, palette: &Palette) -> El {
    let ink = palette.muted.alpha(0.6);
    let words = if has_projects {
        "No threads yet"
    } else {
        "No projects yet"
    };
    let mut block = col()
        .key("sidebar/empty")
        .mx(INSET)
        .px(8.0)
        .py(24.0)
        .gap(8.0)
        .items_center()
        .child(
            text(words)
                .font(type_::SMALL)
                .color(ink)
                .align(Align::Center),
        );
    if !has_projects {
        block = block.child(
            row()
                .key("sidebar/empty-add-project")
                .role("button")
                .label("Add project")
                .h(24.0)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(RADIUS)
                .border(1.0, palette.border)
                .hover(palette.row_hover)
                .on_press(|app: &mut App| app.toggle_overlay(Overlay::AddProject))
                .child(glyph(&icons::PLUS, 12.0, palette.muted))
                .child(text("Add project").font(TINY_MEDIUM).color(palette.muted)),
        );
    }
    block
}

/// The sidebar column.
pub fn sidebar(app: &App, palette: &Palette, titlebar_inset: f32) -> El {
    let model = &app.vm.sidebar;
    let mut list = col().key("sidebar/threads").pb(INSET);
    // Before the shell is live an empty list means "not loaded", which the banner says.
    if model.rows.is_empty() && app.vm.connection == ConnectionStatus::Live {
        list = list.child(empty(model.has_projects, palette));
    }
    for item in &model.rows {
        list = list.child(thread_row(item, false, palette));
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
            .on_press(App::toggle_settled),
        );
        for item in &model.settled {
            list = list.child(thread_row(item, true, palette));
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
            .radius(RADIUS)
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
        list = list.child(thread_row(item, true, palette));
    }
    col()
        .key("sidebar")
        .role("navigation")
        .label("Threads")
        .w(metrics::SIDEBAR_WIDTH)
        .h_full()
        .fill(palette.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], palette.border)
        .child(wordmark(palette, titlebar_inset))
        .child(search(palette))
        .child(list.scroll(ScrollSpec::default()).grow(1.0).min_h(0.0))
        .child(footer(app, palette))
}
