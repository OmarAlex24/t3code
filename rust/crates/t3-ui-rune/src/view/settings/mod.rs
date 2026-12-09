//! The settings dialog (`_chat.settings.tsx` in `AppRouteModal`): a large centred modal over the
//! dimmed window, its section navigation with search at the left (`SettingsSidebarNav`), and the
//! `Settings / <Section>` header over the section's page. Every control saves as it changes.

pub mod appearance;
pub mod controls;
pub mod environments;
pub mod general;
pub mod live;
pub mod providers;
pub mod search;
pub mod sections;
pub mod state;

use rune::{Anim, Current, Cursor, El, Key, KeyEvent, ScrollSpec, Spring, Tx, col, el, row, text};
use rune_kit::TextInput;

pub use state::{SettingsModalState, SettingsSection};

use crate::app::App;
use crate::motion;
use crate::theme::{Palette, metrics, mix_srgb, type_};
use crate::view::{glyph, kbd};
use rune::tok::TextStyle;
use search::SearchItem;
use state::NAV_GROUPS;

/// The navigation's width.
const NAV_WIDTH: f32 = 232.0;
/// The header's height.
const HEADER_HEIGHT: f32 = 52.0;
/// A navigation row's and the search field's height. Denser than the web's `h-8` so all 22
/// sections, the search and the footer fit the dialog of a 1440×900 window unscrolled.
const NAV_ROW: f32 = 28.0;
/// The space between navigation groups (the web's `gap-4`, tightened with the rows).
const NAV_GROUP_GAP: f32 = 12.0;
/// A navigation row's icon.
const NAV_ICON: f32 = 15.0;
/// A navigation row's label.
const NAV_LABEL: TextStyle = TextStyle::new(13.0, 500.0).lh(18.0);
/// A navigation group's heading (Agents, Code, Connections).
const NAV_HEADING: TextStyle = TextStyle::new(11.0, 500.0).lh(14.0);
/// The footer's environment monogram.
const AVATAR: f32 = 28.0;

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
        .height(NAV_ROW)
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
        .h(NAV_ROW)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
        .cursor(Cursor::Text)
        .child(glyph(
            &crate::icons::SEARCH,
            NAV_ICON,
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

/// Opens setting `id`'s page and brings its row into view, outlined, as a search result does.
pub fn reveal_setting(app: &mut App, id: &str, tx: &mut Tx) {
    if let Some(item) = search::ITEMS.iter().find(|item| item.id == id) {
        reveal(app, item, tx);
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
            .font(palette.ui(type_::SMALL))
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
                .radius(metrics::CONTROL_RADIUS)
                .cursor(Cursor::Pointer)
                .on_press_tx(move |app: &mut App, tx: &mut Tx| reveal(app, item, tx))
                .child(glyph(item.section.glyph(), NAV_ICON, palette.sidebar_muted))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(item.title)
                                .font(palette.ui(type_::BODY_MEDIUM))
                                .color(palette.sidebar_foreground)
                                .truncate(),
                        )
                        .child(
                            text(item.section.label())
                                .font(palette.ui(type_::MICRO))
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

/// A section's row (`SidebarMenuButton`): its icon and label in the sidebar's muted ink, the
/// selected one filled and in the foreground.
fn nav_row(section: SettingsSection, active: bool, palette: &Palette) -> El {
    let (ink, icon_ink) = if active {
        (palette.sidebar_foreground, palette.sidebar_foreground)
    } else {
        (
            palette.sidebar_muted.alpha(palette.sidebar_muted.a * 0.8),
            mix_srgb(palette.sidebar, palette.sidebar_muted, 0.85),
        )
    };
    let item = row()
        .key(format!("settings/nav/{}", section.slug()))
        .role("button")
        .label(section.label())
        .w_full()
        .h(NAV_ROW)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
        .hover_group_pointer()
        .hover_motion(Anim::INSTANT, Anim::INSTANT)
        .press_fill(nav_tint(palette, 0.1, 0.13))
        .press_motion(Anim::INSTANT, Anim::INSTANT)
        .on_press(move |app: &mut App| app.open_settings_section(section))
        .child(glyph(section.glyph(), NAV_ICON, icon_ink).group_color(palette.sidebar_foreground))
        .child(
            text(section.label())
                .font(palette.ui(NAV_LABEL))
                .color(ink)
                .group_color(palette.sidebar_foreground)
                .truncate()
                .min_w(0.0),
        );
    if active {
        item.current(Current::Page)
            .fill(nav_tint(palette, 0.07, 0.1))
    } else {
        item.hover_fill(nav_tint(palette, 0.04, 0.06))
    }
}

/// A tonal fill the sidebar's ink lays over its surface: `--sidebar-row-selected` and
/// `--sidebar-row-hover` are near-white on the light sidebar, which hides the selected page.
fn nav_tint(palette: &Palette, light: f32, dark: f32) -> rune::Color {
    palette
        .sidebar_foreground
        .alpha(if palette.dark { dark } else { light })
}

/// The navigation's foot, where the web's T3 Connect avatar sits: the window's environment as a
/// monogram over its name and host, a press away from Environments.
fn nav_footer(app: &App, palette: &Palette) -> Option<El> {
    let environment = app
        .environments
        .environments
        .iter()
        .find(|environment| environment.current)?;
    let initial: String = environment
        .name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    let avatar = el()
        .size(AVATAR, AVATAR)
        .radius(AVATAR / 2.0)
        .fill(palette.primary.alpha(0.14))
        .center()
        .child(
            text(initial)
                .font(palette.ui(TextStyle::new(12.0, 600.0).lh(16.0)))
                .color(palette.primary),
        );
    let trigger = row()
        .key("settings/nav/footer")
        .role("button")
        .label(format!(
            "{}, {}: Environments",
            environment.name, environment.host
        ))
        .w_full()
        .min_h(AVATAR + 8.0)
        .padding(4.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
        .cursor(Cursor::Pointer)
        .on_press(|app: &mut App| app.open_settings_section(SettingsSection::Environments))
        .child(avatar)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(environment.name.clone())
                        .font(palette.ui(type_::SMALL_MEDIUM))
                        .color(palette.sidebar_foreground)
                        .truncate(),
                )
                .child(
                    text(environment.host.clone())
                        .font(palette.ui(type_::MICRO))
                        .color(palette.sidebar_muted)
                        .truncate(),
                ),
        );
    Some(
        el().w_full()
            .px(8.0)
            .pt(4.0)
            .pb(8.0)
            .child(motion::hover_surface(trigger, palette.row_hover)),
    )
}

/// `SettingsSidebarNav`: search, then the sections in their groups, and the environment at its
/// foot. The selected row and the highlighted result move at once, as the web's rows do.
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
        let groups =
            NAV_GROUPS.iter().map(|(heading, pages)| {
                col()
                    .w_full()
                    .children(heading.map(|heading| {
                        text(heading)
                            .font(palette.ui(NAV_HEADING))
                            .color(palette.sidebar_muted.alpha(0.8))
                            .px(8.0)
                            .pb(2.0)
                    }))
                    .children(pages.iter().map(|&section| {
                        nav_row(section, app.settings_ui.section == section, palette)
                    }))
            });
        column = column.child(col().w_full().gap(NAV_GROUP_GAP).children(groups));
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
        .children(nav_footer(app, palette))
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
                .font(palette.ui(type_::SMALL))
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
                        .font(palette.ui(type_::BODY_MEDIUM))
                        .color(palette.muted),
                )
                .child(
                    text("/")
                        .font(palette.ui(type_::BODY))
                        .color(palette.icon_muted),
                )
                .child(
                    text(section.label())
                        .key("settings/breadcrumb/current")
                        .font(palette.ui(type_::BODY_MEDIUM))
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
fn content(app: &App, palette: &Palette, window: (f32, f32)) -> El {
    let section = app.settings_ui.section;
    motion::cut(
        col()
            .key(format!("settings/section/{}", section.slug()))
            .w_full()
            .child(page(app, palette, window)),
    )
}

fn page(app: &App, palette: &Palette, window: (f32, f32)) -> El {
    match app.settings_ui.section {
        SettingsSection::General => general::general(app, palette),
        SettingsSection::Appearance => appearance::appearance(app, palette, window.0),
        SettingsSection::Chat => sections::chat(app, palette),
        SettingsSection::Diffs => sections::diffs(app, palette),
        SettingsSection::Keybindings => live::keybindings(app, palette),
        SettingsSection::Voice => sections::voice(app, palette),
        SettingsSection::SnapShots => sections::snapshots(app, palette),
        SettingsSection::Providers => providers::providers(app, palette, window),
        SettingsSection::Tools => live::tools(app, palette),
        SettingsSection::Threads => sections::threads(app, palette),
        SettingsSection::Browser => sections::browser(app, palette),
        SettingsSection::Devices => sections::devices(app, palette),
        SettingsSection::ScheduledTasks => live::scheduled_tasks(app, palette),
        SettingsSection::Projects => live::projects(app, palette),
        SettingsSection::SourceControl => sections::source_control(app, palette),
        SettingsSection::Worktrees => sections::worktrees(app, palette),
        SettingsSection::Environments => environments::page(app, palette, window.0),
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
    if id == general::EDITOR_MENU {
        return Some(general::editor_menu(app, palette));
    }
    if let Some(menu) = providers::menu(app, id, palette) {
        return Some(menu);
    }
    if let Some(menu) = environments::menu(app, id, palette) {
        return Some(menu);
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

/// The dialog in its route modal ([`crate::view::route_modal`]) and any open dropdown, for a
/// window `window` points large. Its type follows the device's interface font size.
pub fn settings(app: &App, palette: &Palette, window: (f32, f32)) -> Vec<El> {
    let window_width = window.0;
    let dialog = col()
        .key("settings")
        .label("Settings")
        .on_key(dialog_key)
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
                            .child(content(app, palette, window)),
                    ),
            ),
        );
    let mut layers = crate::view::route_modal("settings", dialog, palette, window_width).to_vec();
    layers.extend(open_menu(app, palette));
    layers
}

#[cfg(test)]
mod tests {
    use rune::Env;

    use super::SettingsSection;
    use crate::app::{App, Overlay};
    use crate::view::dialog_size;

    #[test]
    fn every_section_shows_unscrolled_in_the_dialog_of_a_1440_by_900_window() {
        assert_eq!(dialog_size((1728.0, 1117.0)), (1280.0, 960.0), "the caps");
        assert_eq!(dialog_size((800.0, 600.0)), (752.0, 552.0), "sm:p-6");
        assert_eq!(dialog_size((500.0, 700.0)), (500.0, 700.0), "the window");
        let mut runtime = crate::app()
            .init(App::default)
            .headless_runtime((1440.0, 900.0), Env::new(true, 2.0));
        runtime.update(|app, _| {
            app.refresh();
            app.open_overlay(Overlay::Settings);
        });
        for _ in 0..60 {
            runtime.frame(1.0 / 60.0);
        }
        let rect = |key: &str| runtime.presented(key).expect(key).0;
        assert_eq!(
            rect("settings"),
            [80.0, 40.0, 1280.0, 820.0],
            "lg:p-10, centred"
        );
        let viewport = rect("settings/nav/scroll");
        let bottom = viewport[1] + viewport[3];
        let keys = SettingsSection::ALL
            .iter()
            .map(|section| format!("settings/nav/{}", section.slug()))
            .chain(["settings/search".to_owned()]);
        for key in keys {
            let row = rect(&key);
            assert!(
                row[1] >= viewport[1] && row[1] + row[3] <= bottom,
                "{key} shows unscrolled: {row:?} in {viewport:?}"
            );
        }
        let footer = rect("settings/nav/footer");
        assert!(
            footer[1] >= bottom && footer[1] + footer[3] <= 860.0,
            "{footer:?}"
        );
    }

    #[test]
    fn every_section_lays_out_without_spills_in_light_and_dark() {
        for dark in [false, true] {
            let mut runtime = crate::app()
                .init(App::default)
                .headless_runtime((1440.0, 900.0), Env::new(dark, 2.0));
            runtime.update(|app, _| {
                app.refresh();
                app.open_overlay(Overlay::Settings);
            });
            for section in SettingsSection::ALL {
                runtime.update(move |app, _| app.open_settings_section(section));
                for _ in 0..30 {
                    runtime.frame(1.0 / 60.0);
                }
                let (_, mut problems) = crate::audit::audit_within(
                    &runtime,
                    (1440.0, 900.0),
                    &["settings"],
                    Some("settings/layer"),
                );
                // Spills only: the theme previews and sliders layer their parts on purpose.
                problems.retain(|problem| {
                    problem.contains(" spills out of ") || problem.contains(" leaves the window")
                });
                assert!(
                    problems.is_empty(),
                    "{} dark={dark}: {problems:#?}",
                    section.slug()
                );
            }
        }
    }
}
