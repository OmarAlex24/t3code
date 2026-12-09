//! Settings → General (`GeneralSettingsPanel`): notifications, the sidebar, confirmations and
//! the time format, every one kept on this device and saved the moment it changes.

use rune::{Cursor, El, row, text};
use serde_json::json;

use super::controls::{
    Control, Setting, grouped, menu, page, row_with, rows, setting_row, trigger,
};
use super::state::{HIDDEN_NAVIGATION_ENTRIES, Scope};
use crate::app::App;
use crate::icons;
use crate::theme::{Palette, type_};
use crate::view::glyph;
use crate::view::parts::toggle_switch;

/// `NOTIFICATION_MODE_LABELS`, in its order.
const NOTIFICATION_MODES: [(&str, &str); 4] = [
    ("off", "Off"),
    ("notifications", "Notifications only"),
    ("sound", "Sound only"),
    ("notifications-and-sound", "Notifications with sound"),
];

/// `Thread notifications`.
pub static THREAD_NOTIFICATIONS: Setting = Setting {
    id: "thread-notifications",
    key: "notificationMode",
    title: "Thread notifications",
    description: "System alerts when a thread finishes, fails, or needs input or approval. \
                  Applies to this device while T3 Code is open.",
    scope: Scope::Device,
    control: Control::Select("off", &NOTIFICATION_MODES, 224.0),
};

/// `In-app notifications`.
pub static IN_APP_NOTIFICATIONS: Setting = Setting {
    id: "in-app-notifications",
    key: "inAppNotificationsEnabled",
    title: "In-app notifications",
    description: "Show a toast when another thread finishes, fails, or needs input or approval \
                  while this app has focus.",
    scope: Scope::Device,
    control: Control::Switch(false),
};

/// `SIDEBAR_PROJECT_SORT_ORDER_LABELS`.
const PROJECT_ORDERS: [(&str, &str); 3] = [
    ("updated_at", "Last user message"),
    ("created_at", "Created at"),
    ("manual", "Manual"),
];

/// `Project order`.
pub static PROJECT_ORDER: Setting = Setting {
    id: "project-order",
    key: "sidebarProjectSortOrder",
    title: "Project order",
    description: "Order of projects in the sidebar project picker and command palette.",
    scope: Scope::Device,
    control: Control::Select("updated_at", &PROJECT_ORDERS, 176.0),
};

/// `Working section`.
pub static WORKING_SECTION: Setting = Setting {
    id: "working-shelf",
    key: "sidebarWorkingShelfEnabled",
    title: "Working section",
    description: "Fold working and monitoring threads into a Working section. They return to the \
                  top of the inbox when they need you. The boring sidebar in Labs has no Working \
                  section.",
    scope: Scope::Device,
    control: Control::Switch(true),
};

/// The Confirmations section.
pub static CONFIRMATIONS: [Setting; 4] = [
    Setting {
        id: "unpin-confirmation",
        key: "confirmThreadUnpin",
        title: "Unpin confirmation",
        description: "Ask before unpinning a thread from the pinned section.",
        scope: Scope::Device,
        control: Control::Switch(false),
    },
    Setting {
        id: "archive-confirmation",
        key: "confirmThreadArchive",
        title: "Archive confirmation",
        description: "Require a second click on the inline archive action before a thread is \
                      archived.",
        scope: Scope::Device,
        control: Control::Switch(false),
    },
    Setting {
        id: "delete-confirmation",
        key: "confirmThreadDelete",
        title: "Delete confirmation",
        description: "Ask before deleting a thread and its chat history.",
        scope: Scope::Device,
        control: Control::Switch(true),
    },
    Setting {
        id: "terminal-close-confirmation",
        key: "confirmTerminalClose",
        title: "Terminal close confirmation",
        description: "Ask before closing terminals and stopping their running processes.",
        scope: Scope::Device,
        control: Control::Switch(true),
    },
];

/// `TIMESTAMP_FORMAT_LABELS`.
const TIME_FORMATS: [(&str, &str); 3] = [
    ("locale", "System default"),
    ("12-hour", "12-hour"),
    ("24-hour", "24-hour"),
];

/// `Time format`.
pub static TIME_FORMAT: Setting = Setting {
    id: "time-format",
    key: "timestampFormat",
    title: "Time format",
    description: "System default follows your browser or OS clock preference.",
    scope: Scope::Device,
    control: Control::Select("locale", &TIME_FORMATS, 160.0),
};

/// Every setting row on this page.
pub static SETTINGS: [&Setting; 9] = [
    &THREAD_NOTIFICATIONS,
    &IN_APP_NOTIFICATIONS,
    &PROJECT_ORDER,
    &WORKING_SECTION,
    &CONFIRMATIONS[0],
    &CONFIRMATIONS[1],
    &CONFIRMATIONS[2],
    &CONFIRMATIONS[3],
    &TIME_FORMAT,
];

/// `OPTIONAL_NAVIGATION_ENTRIES`, their labels and icons.
pub const NAVIGATION_ENTRIES: [(&str, &str, &rune::Icon); 3] = [
    (
        "pullRequests",
        "Pull requests",
        &crate::view::parts::GIT_PULL_REQUEST,
    ),
    ("issues", "Issues", &icons::CIRCLE_DOT),
    ("usage", "Usage", &icons::CHART),
];
/// The navigation entries dropdown's id.
pub const NAVIGATION_MENU: &str = "navigation-entries";
const GROUPING: &str = "sidebarProjectGroupingMode";

fn toggle_entry(app: &mut App, entry: &str) {
    let mut hidden = app.settings_ui.device.hidden_navigation_entries();
    if let Some(at) = hidden.iter().position(|hidden| hidden == entry) {
        hidden.remove(at);
    } else {
        hidden.push(entry.to_owned());
    }
    app.set_setting(
        HIDDEN_NAVIGATION_ENTRIES,
        Scope::Device,
        json!(hidden),
        &json!([]),
    );
    app.settings_ui.menu = Some(NAVIGATION_MENU);
}

/// `SidebarNavigationSettings`: which optional links the sidebar shows, as a checkbox menu.
fn navigation_entries(app: &App, palette: &Palette) -> El {
    let hidden = app.settings_ui.device.hidden_navigation_entries();
    let total = NAVIGATION_ENTRIES.len();
    let on = NAVIGATION_ENTRIES
        .iter()
        .filter(|(entry, ..)| !hidden.iter().any(|hidden| hidden == entry))
        .count();
    let open = app.settings_ui.menu == Some(NAVIGATION_MENU);
    let control = trigger(
        &format!("settings/{NAVIGATION_MENU}"),
        "Navigation entries",
        &format!("{on} of {total} on"),
        176.0,
        open,
        palette,
    )
    .on_press(|app: &mut App| app.toggle_settings_menu(NAVIGATION_MENU));
    super::controls::highlighted(
        app,
        NAVIGATION_MENU,
        row_with(
            format!("settings/row/{NAVIGATION_MENU}"),
            "Navigation entries",
            "Choose which links appear in the sidebar. Settings always stays visible. Saved on \
             this device.",
            Some(control),
            palette,
        ),
        palette,
    )
}

/// The navigation entries menu: each entry's icon and label, a check at its end while it shows.
pub fn navigation_menu(app: &App, palette: &Palette) -> El {
    let hidden = app.settings_ui.device.hidden_navigation_entries();
    let items = NAVIGATION_ENTRIES
        .iter()
        .map(|&(entry, label, icon)| {
            let shown = !hidden.iter().any(|hidden| hidden == entry);
            row()
                .key(format!("settings/{NAVIGATION_MENU}/{entry}"))
                .role("menuitemcheckbox")
                .label(label)
                .checked(shown)
                .w_full()
                .min_h(28.0)
                .px(8.0)
                .py(4.0)
                .gap(8.0)
                .center_y()
                .radius(crate::theme::metrics::RADIUS_SM)
                .cursor(Cursor::Pointer)
                .hover_fill(palette.accent)
                .on_press(move |app: &mut App| toggle_entry(app, entry))
                .child(glyph(icon, 14.0, palette.muted))
                .child(
                    text(label)
                        .font(palette.ui(type_::BODY))
                        .color(palette.foreground)
                        .grow(1.0),
                )
                .child(if shown {
                    glyph(&icons::CHECK, 14.0, palette.foreground)
                } else {
                    rune::el().size(14.0, 14.0)
                })
        })
        .collect();
    menu(NAVIGATION_MENU, 176.0, items, palette)
}

/// `Project grouping`: on groups matching repositories, off keeps projects apart.
fn project_grouping(app: &App, palette: &Palette) -> El {
    let mode = app.setting(GROUPING, Scope::Device, &json!("repository"));
    let on = mode.as_str() != Some("separate");
    let control = toggle_switch("settings/project-grouping", "Project grouping", on, palette)
        .on_press(move |app: &mut App| {
            let next = if on { "separate" } else { "repository" };
            app.set_setting(GROUPING, Scope::Device, json!(next), &json!("repository"));
        });
    super::controls::highlighted(
        app,
        "project-grouping",
        row_with(
            "settings/row/project-grouping".to_owned(),
            "Project grouping",
            "Combine matching repositories across environments.",
            Some(control),
            palette,
        ),
        palette,
    )
}

/// The Preferred editor dropdown's id.
pub const EDITOR_MENU: &str = "preferred-editor";

/// `Preferred editor`: the editor Open in opens (`usePreferredEditor`), among those the server
/// can launch. The thread card's Open in picker saves to the same device setting.
fn preferred_editor(app: &App, palette: &Palette) -> El {
    let editors = app.available_editors();
    let current = app.preferred_editor();
    let open = app.settings_ui.menu == Some(EDITOR_MENU);
    let control = if editors.is_empty() {
        super::controls::value_text("None found", palette)
    } else {
        let value = current.map_or("Choose", crate::editor_icons::label);
        trigger(
            &format!("settings/{EDITOR_MENU}"),
            "Preferred editor",
            value,
            160.0,
            open,
            palette,
        )
        .on_press(|app: &mut App| app.toggle_settings_menu(EDITOR_MENU))
    };
    super::controls::highlighted(
        app,
        EDITOR_MENU,
        row_with(
            format!("settings/row/{EDITOR_MENU}"),
            "Preferred editor",
            "The editor Open in launches for a thread's checkout. Saved on this device.",
            Some(control),
            palette,
        ),
        palette,
    )
}

/// The Preferred editor menu: each editor the server can open, its mark beside its name.
pub fn editor_menu(app: &App, palette: &Palette) -> El {
    let current = app.preferred_editor();
    let items = t3_client_runtime::editors::picker_options(&app.available_editors())
        .into_iter()
        .map(|editor| {
            let id = t3_client_runtime::editors::wire_id(editor);
            let selected = current == Some(editor);
            let item = row()
                .key(format!("settings/{EDITOR_MENU}/{id}"))
                .role("option")
                .label(crate::editor_icons::label(editor))
                .checked(selected)
                .w_full()
                .min_h(28.0)
                .px(8.0)
                .py(4.0)
                .gap(8.0)
                .center_y()
                .radius(crate::theme::metrics::RADIUS_SM)
                .cursor(Cursor::Pointer)
                .on_press(move |app: &mut App| {
                    app.choose_editor(editor);
                    app.close_settings_menu();
                })
                .child(crate::editor_icons::editor_icon(editor, 14.0, palette))
                .child(
                    text(crate::editor_icons::label(editor))
                        .font(palette.ui(type_::BODY))
                        .color(palette.foreground)
                        .grow(1.0),
                )
                .child(if selected {
                    glyph(&icons::CHECK, 14.0, palette.foreground)
                } else {
                    rune::el().size(14.0, 14.0)
                });
            crate::motion::hover_surface(item, palette.accent)
        })
        .collect();
    menu(EDITOR_MENU, 160.0, items, palette)
}

/// The General page.
pub fn general(app: &App, palette: &Palette) -> El {
    page(vec![
        grouped(
            "Notifications",
            vec![
                setting_row(app, &THREAD_NOTIFICATIONS, palette),
                setting_row(app, &IN_APP_NOTIFICATIONS, palette),
            ],
            palette,
        ),
        grouped(
            "Sidebar",
            vec![
                navigation_entries(app, palette),
                project_grouping(app, palette),
                setting_row(app, &PROJECT_ORDER, palette),
                setting_row(app, &WORKING_SECTION, palette),
            ],
            palette,
        ),
        grouped("Editor", vec![preferred_editor(app, palette)], palette),
        grouped("Confirmations", rows(app, &CONFIRMATIONS, palette), palette),
        grouped(
            "Display",
            vec![setting_row(app, &TIME_FORMAT, palette)],
            palette,
        ),
    ])
}

/// `RestoreDeviceDefaultsButton`: `size="xs"` ghost, disabled while nothing differs.
pub fn restore_button(app: &App, palette: &Palette) -> El {
    let changed = app.device_settings_changed();
    let ink = if changed {
        palette.foreground
    } else {
        palette.muted
    };
    let button = row()
        .key("settings/restore-defaults")
        .role("button")
        .label("Restore device defaults")
        .h(24.0)
        .px(7.0)
        .gap(6.0)
        .center_y()
        .radius(crate::theme::metrics::CONTROL_RADIUS - 2.0)
        .child(glyph(&icons::ROTATE_CCW, 14.0, ink))
        .child(
            text("Restore device defaults")
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(ink),
        );
    if changed {
        button
            .cursor(Cursor::Pointer)
            .hover_fill(palette.accent)
            .press_fill(palette.accent)
            .on_press(App::restore_device_defaults)
    } else {
        button.disabled(true).opacity(0.64)
    }
}
