//! The settings dialog (`_chat.settings.tsx` in `AppRouteModal`): a large centred modal over the
//! dimmed window, its section navigation with search at the left (`SettingsSidebarNav`), and the
//! `Settings / <Section>` header over the section's page. Every control saves as it changes.

pub mod appearance;
pub mod controls;
pub mod general;
pub mod live;
pub mod search;
pub mod sections;
pub mod state;

use rune::{Color, Cursor, El, Key, KeyEvent, ScrollSpec, Shadow, Spring, Tx, col, el, row, text};
use rune_kit::TextInput;

pub use state::{SettingsModalState, SettingsSection};

use crate::app::App;
use crate::motion;
use crate::theme::{Palette, type_};
use crate::view::parts::settings_nav_item;
use crate::view::{glyph, kbd};
use search::SearchItem;
use state::NAV_GROUPS;

/// The dialog's largest size (the web caps it at `max-w-[80rem]`, `max-h-[60rem]`).
const MAX_SIZE: (f32, f32) = (1080.0, 760.0);
/// The space kept between the dialog and the window's edges.
const MARGIN: f32 = 32.0;
/// The dialog's corner radius.
const RADIUS: f32 = 14.0;
/// The navigation's width.
const NAV_WIDTH: f32 = 232.0;
/// The header's height.
const HEADER_HEIGHT: f32 = 52.0;

/// The dialog's size in a window `window` points large: what the layer's margin and the size
/// caps leave.
#[must_use]
pub fn dialog_size(window: (f32, f32)) -> (f32, f32) {
    (
        MAX_SIZE.0.min(window.0 - 2.0 * MARGIN),
        MAX_SIZE.1.min(window.1 - 2.0 * MARGIN),
    )
}

/// The settings the navigation's search finds now.
#[must_use]
pub fn results(app: &App) -> Vec<&'static SearchItem> {
    search::search(&app.settings_ui.search.text, |_| true)
}

/// The search field (`SidebarInput` with the `/` key cap, or a clear button while searching).
fn search_field(app: &App, palette: &Palette) -> El {
    let kit = palette.kit();
    let searching = !app.settings_ui.search.text.trim().is_empty();
    let input = TextInput::new(&app.settings_ui.search)
        .placeholder("Search")
        .label("Search settings")
        .plain()
        .width(None)
        .height(28.0)
        .on_edit(|app: &mut App| &mut app.settings_ui.search)
        .on_change(|app: &mut App, _: &mut Tx| app.settings_ui.result = 0)
        .on_key(|app: &mut App, event: &KeyEvent, tx: &mut Tx| search_key(app, event, tx))
        .on_submit(|app: &mut App, tx: &mut Tx| {
            if let Some(item) = results(app).get(app.settings_ui.result).copied() {
                reveal(app, item, tx);
            }
        })
        .build(&kit);
    let trailing = if searching {
        let clear = el()
            .key("settings/search/clear")
            .role("button")
            .label("Clear settings search")
            .size(20.0, 20.0)
            .radius(4.0)
            .center()
            .cursor(Cursor::Pointer)
            .on_press(|app: &mut App| {
                app.settings_ui.search.clear();
                app.settings_ui.result = 0;
            })
            .child(glyph(&crate::icons::X, 12.0, palette.sidebar_muted));
        motion::hover_surface(clear, palette.accent)
    } else {
        kbd("/", palette)
    };
    let field = row()
        .key("settings/search")
        .w_full()
        .h(32.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::metrics::CONTROL_RADIUS)
        .cursor(Cursor::Text)
        .child(glyph(
            &crate::icons::SEARCH,
            16.0,
            palette.sidebar_muted.alpha(0.8),
        ))
        .child(el().grow(1.0).min_w(0.0).child(input))
        .child(trailing);
    motion::hover_surface(field, palette.row_hover)
}

/// Arrow keys move through the results, Escape clears the query.
fn search_key(app: &mut App, event: &KeyEvent, _: &mut Tx) -> bool {
    let count = results(app).len();
    match event.key {
        Key::Escape if !app.settings_ui.search.text.is_empty() => {
            app.settings_ui.search.clear();
            app.settings_ui.result = 0;
            true
        }
        Key::Down if count > 0 => {
            app.settings_ui.result = (app.settings_ui.result + 1) % count;
            true
        }
        Key::Up if count > 0 => {
            app.settings_ui.result = (app.settings_ui.result + count - 1) % count;
            true
        }
        _ => false,
    }
}

/// Opens the result's page, clears the search and brings its row into view, outlined.
fn reveal(app: &mut App, item: &'static SearchItem, tx: &mut Tx) {
    app.open_settings_section(item.section);
    app.settings_ui.search.clear();
    app.settings_ui.result = 0;
    app.settings_ui.highlight = Some(item.id);
    tx.scroll_into_view(format!("settings/row/{}", item.id));
}

/// The search's results (`PickerRowContent`): the setting over its page's name.
fn result_rows(app: &App, palette: &Palette) -> El {
    let found = results(app);
    if found.is_empty() {
        return text("No settings found")
            .key("settings/search/none")
            .role("status")
            .font(type_::SMALL)
            .color(palette.sidebar_muted)
            .w_full()
            .align(rune::Align::Center)
            .py(24.0);
    }
    col()
        .key("settings/search/results")
        .role("listbox")
        .label("Settings search results")
        .w_full()
        .gap(2.0)
        .children(found.into_iter().enumerate().map(|(index, item)| {
            let active = index == app.settings_ui.result;
            let entry = row()
                .key(format!("settings/result/{}", item.id))
                .role("option")
                .label(item.title)
                .checked(active)
                .w_full()
                .min_h(40.0)
                .px(8.0)
                .py(4.0)
                .gap(8.0)
                .center_y()
                .radius(crate::theme::metrics::CONTROL_RADIUS)
                .cursor(Cursor::Pointer)
                .on_press_tx(move |app: &mut App, tx: &mut Tx| reveal(app, item, tx))
                .child(glyph(item.section.glyph(), 16.0, palette.sidebar_muted))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(item.title)
                                .font(type_::BODY_MEDIUM)
                                .color(palette.sidebar_foreground)
                                .truncate(),
                        )
                        .child(
                            text(item.section.label())
                                .font(type_::MICRO)
                                .color(palette.sidebar_muted.alpha(0.75))
                                .truncate(),
                        ),
                );
            if active {
                entry.fill(palette.row_selected)
            } else {
                motion::hover_surface(entry, palette.row_hover)
            }
        }))
}

/// `SettingsSidebarNav`: search, then the sections in their groups. The selected row and the
/// highlighted result move at once, as the web's rows (no colour transition) do.
fn nav(app: &App, palette: &Palette) -> El {
    let searching = !app.settings_ui.search.text.trim().is_empty();
    let mut column = col()
        .key("settings/nav")
        .role("navigation")
        .label("Settings sections")
        .w_full()
        .padding(8.0)
        .gap(8.0)
        .child(search_field(app, palette));
    if searching {
        column = column.child(result_rows(app, palette));
    } else {
        let groups = NAV_GROUPS.iter().map(|(heading, pages)| {
            col()
                .w_full()
                .gap(4.0)
                .children(heading.map(|heading| {
                    text(heading)
                        .font(type_::SMALL_MEDIUM)
                        .color(palette.sidebar_muted.alpha(0.8))
                        .px(8.0)
                        .pt(2.0)
                }))
                .children(pages.iter().map(|&section| {
                    settings_nav_item(
                        &format!("settings/nav/{}", section.slug()),
                        section.glyph(),
                        section.label(),
                        app.settings_ui.section == section,
                        palette,
                    )
                    .on_press(move |app: &mut App| app.open_settings_section(section))
                }))
        });
        column = column.child(col().w_full().gap(16.0).children(groups));
    }
    col()
        .w(NAV_WIDTH)
        .h_full()
        .motion(Spring::NONE)
        .fill(palette.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], palette.sidebar_border)
        .child(
            col()
                .key("settings/nav/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(column),
        )
}

/// The header: `Settings / <Section>`, Restore device defaults on General, and Close.
fn header(app: &App, palette: &Palette) -> El {
    let section = app.settings_ui.section;
    let mut trailing = row().gap(4.0).center_y();
    if let Some(problem) = save_problem(app) {
        trailing = trailing.child(
            text(problem)
                .key("settings/status")
                .role("status")
                .font(type_::SMALL)
                .color(palette.error)
                .truncate()
                .max_w(320.0),
        );
    }
    if section == SettingsSection::General {
        trailing = trailing.child(general::restore_button(app, palette));
    }
    trailing = trailing.child(
        crate::view::icon_button(
            "settings/close",
            "Close settings",
            &crate::icons::X,
            palette,
        )
        .cursor(Cursor::Pointer)
        .on_press(App::close_overlay),
    );
    row()
        .key("settings/header")
        .w_full()
        .h(HEADER_HEIGHT)
        .pl(20.0)
        .pr(8.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(
            row()
                .key("settings/breadcrumb")
                .role("navigation")
                .label("Settings breadcrumb")
                .grow(1.0)
                .min_w(0.0)
                .gap(12.0)
                .center_y()
                .child(
                    text("Settings")
                        .font(type_::BODY_MEDIUM)
                        .color(palette.muted),
                )
                .child(text("/").font(type_::BODY).color(palette.icon_muted))
                .child(
                    text(section.label())
                        .key("settings/breadcrumb/current")
                        .font(type_::BODY_MEDIUM)
                        .color(palette.foreground)
                        .truncate(),
                ),
        )
        .child(trailing)
}

/// Why the last save failed, if it did (the web shows it as a toast).
fn save_problem(app: &App) -> Option<String> {
    if let Some(error) = &app.settings_ui.device_error {
        return Some(format!("Not saved on this device: {error}"));
    }
    match &app.vm.settings.save {
        t3_client_runtime::store::SettingsSave::Failed(reason) => {
            Some(format!("Not saved: {reason}"))
        }
        _ => None,
    }
}

/// The shown section's page, swapped in at once as the web's route is: keyed by section so the
/// old page leaves whole instead of fading over the new one.
fn content(app: &App, palette: &Palette, window_width: f32) -> El {
    let section = app.settings_ui.section;
    motion::cut(
        col()
            .key(format!("settings/section/{}", section.slug()))
            .w_full()
            .child(page(app, palette, window_width)),
    )
}

fn page(app: &App, palette: &Palette, window_width: f32) -> El {
    match app.settings_ui.section {
        SettingsSection::General => general::general(app, palette),
        SettingsSection::Appearance => appearance::appearance(app, palette, window_width),
        SettingsSection::Chat => sections::chat(app, palette),
        SettingsSection::Diffs => sections::diffs(app, palette),
        SettingsSection::Keybindings => live::keybindings(app, palette),
        SettingsSection::Voice => sections::voice(app, palette),
        SettingsSection::SnapShots => sections::snapshots(app, palette),
        SettingsSection::Providers => live::providers(app, palette),
        SettingsSection::Tools => live::tools(app, palette),
        SettingsSection::Threads => sections::threads(app, palette),
        SettingsSection::Browser => sections::browser(app, palette),
        SettingsSection::Devices => sections::devices(app, palette),
        SettingsSection::ScheduledTasks => live::scheduled_tasks(app, palette),
        SettingsSection::Projects => live::projects(app, palette),
        SettingsSection::SourceControl => sections::source_control(app, palette),
        SettingsSection::Worktrees => sections::worktrees(app, palette),
        SettingsSection::Environments => live::environments(app, palette),
        SettingsSection::Access => live::access(app, palette),
        SettingsSection::Maintenance => live::maintenance(app, palette),
        SettingsSection::Labs => sections::labs(app, palette),
        SettingsSection::About => live::about(app, palette),
        SettingsSection::Archive => live::archive(app, palette),
    }
}

/// The open dropdown's menu, drawn above the dialog.
fn open_menu(app: &App, palette: &Palette) -> Option<El> {
    let id = app.settings_ui.menu?;
    if id == general::NAVIGATION_MENU {
        return Some(general::navigation_menu(app, palette));
    }
    sections::all()
        .find(|setting| setting.id == id)
        .map(|setting| controls::setting_menu(app, setting, palette))
}

/// `/` moves to the search, as the web's window shortcut does.
fn dialog_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    match &event.key {
        Key::Text(typed) if typed == "/" && !event.mods.cmd && !event.mods.ctrl => {
            app.settings_ui.menu = None;
            tx.focus("settings/search", true);
            true
        }
        _ => false,
    }
}

/// The dialog, its backdrop and any open dropdown, for a window `window_width` points wide. The
/// layer centres it and keeps [`MARGIN`] around it, so it is [`dialog_size`] large.
pub fn settings(app: &App, palette: &Palette, window_width: f32) -> Vec<El> {
    let panel = col()
        .key("settings")
        .role("dialog")
        .label("Settings")
        .w_full()
        .max_w(MAX_SIZE.0)
        .h_full()
        .max_h(MAX_SIZE.1)
        .radius(RADIUS)
        .clip_rounded(RADIUS)
        .padding(1.0)
        .fill(palette.background)
        .border(1.0, palette.border)
        // `shadow-2xl/40`.
        .box_shadow(Shadow {
            y: 25.0,
            blur: 50.0,
            spread: -12.0,
            color: Color::BLACK.alpha(if palette.dark { 0.6 } else { 0.4 }),
            ..Shadow::default()
        })
        .on_key(dialog_key)
        .modal(true, App::close_overlay)
        .child(
            row().w_full().h_full().child(nav(app, palette)).child(
                col()
                    .key("settings/content")
                    .label("Settings content")
                    .grow(1.0)
                    .min_w(0.0)
                    .h_full()
                    .focusable(true)
                    .no_focus_ring()
                    .autofocus()
                    .child(header(app, palette))
                    .child(
                        col()
                            .key("settings/scroll")
                            .w_full()
                            .grow(1.0)
                            .min_h(0.0)
                            .scroll(ScrollSpec::default())
                            .scroll_edge_fade(16.0)
                            .child(content(app, palette, window_width)),
                    ),
            ),
        );
    let mut layers = vec![
        motion::dialog_backdrop(palette.backdrop("settings/scrim")),
        motion::route_modal_surface(
            col()
                .key("settings/layer")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .padding(MARGIN)
                .child(panel),
        ),
    ];
    layers.extend(open_menu(app, palette));
    layers
}
