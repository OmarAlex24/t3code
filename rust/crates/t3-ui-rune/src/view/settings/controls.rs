//! The settings pages' building blocks, as `settingsLayout.tsx` draws them: a readable-width page
//! of titled sections over outlined, hairline-divided groups of rows, each row a title and a line
//! on what it does with its control at the right. Rows described by a [`Setting`] read and save
//! their value themselves, so every switch and dropdown saves the moment it changes.

use rune::tok::TextStyle;
use rune::{Align, Color, Cursor, El, Icon, Shadow, Side, col, el, row, text};
use serde_json::Value;

use super::state::Scope;
use crate::app::App;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{self, toggle_switch};
use crate::view::{ButtonLook, button, button_chrome, glyph};
use crate::{icons, motion};

/// A row's description (`text-xs leading-normal`).
pub const DESCRIPTION: TextStyle = TextStyle::new(12.0, 400.0).lh(18.0);
/// The page's readable width (`max-w-4xl`).
const PAGE_WIDTH: f32 = 896.0;

/// One choice of a dropdown: its wire value (empty for `null`) and label.
pub type Choice = (&'static str, &'static str);

/// How a [`Setting`] is changed.
#[derive(Debug, Clone, Copy)]
pub enum Control {
    /// A switch, with its default.
    Switch(bool),
    /// A dropdown of string literals: its default, the choices and the trigger's width.
    Select(&'static str, &'static [Choice], f32),
    /// A dropdown over a boolean: its default and the labels of `false` and `true`.
    Flag(bool, &'static [Choice; 2], f32),
    /// A dropdown of numbers: its default, the choices and the trigger's width.
    Number(i64, &'static [(i64, &'static str)], f32),
}

fn literal(value: &str) -> Value {
    if value.is_empty() {
        Value::Null
    } else {
        Value::String(value.to_owned())
    }
}

impl Control {
    /// The default as a value.
    #[must_use]
    pub fn default_value(self) -> Value {
        match self {
            Self::Switch(on) | Self::Flag(on, ..) => Value::Bool(on),
            Self::Select(value, ..) => literal(value),
            Self::Number(value, ..) => Value::from(value),
        }
    }

    /// The dropdown's choices as values and labels; none for a switch.
    #[must_use]
    pub fn options(self) -> Vec<(Value, &'static str)> {
        match self {
            Self::Switch(_) => Vec::new(),
            Self::Select(_, choices, _) => choices
                .iter()
                .map(|&(value, label)| (literal(value), label))
                .collect(),
            Self::Flag(_, labels, _) => vec![
                (Value::Bool(false), labels[0].1),
                (Value::Bool(true), labels[1].1),
            ],
            Self::Number(_, choices, _) => choices
                .iter()
                .map(|&(value, label)| (Value::from(value), label))
                .collect(),
        }
    }

    /// The dropdown trigger's width.
    #[must_use]
    pub fn width(self) -> f32 {
        match self {
            Self::Switch(_) => 0.0,
            Self::Select(.., width) | Self::Flag(.., width) | Self::Number(.., width) => width,
        }
    }
}

/// A setting a row edits: where it is kept, and how it is changed.
#[derive(Debug, Clone, Copy)]
pub struct Setting {
    /// The search target id (`settingsSearch.ts`), which keys its row and control.
    pub id: &'static str,
    /// The settings key.
    pub key: &'static str,
    /// Its title.
    pub title: &'static str,
    /// What it does.
    pub description: &'static str,
    /// Where it is kept.
    pub scope: Scope,
    /// Its control.
    pub control: Control,
}

impl Setting {
    /// Its value now.
    #[must_use]
    pub fn value(&self, app: &App) -> Value {
        app.setting(self.key, self.scope, &self.control.default_value())
    }
}

/// `SettingsPageContainer`: the readable column the sections stack in, 32 points apart.
pub fn page(sections: Vec<El>) -> El {
    col().key("settings/page").w_full().items_center().child(
        col()
            .w_full()
            .max_w(PAGE_WIDTH)
            .px(24.0)
            .pt(24.0)
            .pb(48.0)
            .gap(32.0)
            .children(sections),
    )
}

/// `SettingsSection`: a `text-base` semibold title (and an action at its right) over `body`.
pub fn section(title: &str, action: Option<El>, body: El, palette: &Palette) -> El {
    col()
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .min_h(28.0)
                .px(16.0)
                .gap(16.0)
                .center_y()
                .child(
                    text(title.to_owned())
                        .font(palette.ui(type_::HEADING))
                        .color(palette.foreground)
                        .grow(1.0),
                )
                .children(action),
        )
        .child(body)
}

/// A titled section over one group of `rows`.
pub fn grouped(title: &str, rows: Vec<El>, palette: &Palette) -> El {
    section(title, None, group(rows, palette), palette)
}

/// `SettingsGroup`: the rows in one outlined card, a hairline between each.
pub fn group(rows: Vec<El>, palette: &Palette) -> El {
    let divider = palette.hairline(0.5);
    col()
        .w_full()
        .radius(metrics::RADIUS_LG)
        .fill(palette.card.alpha(palette.card.a * 0.4))
        .border(1.0, palette.hairline(0.6))
        .box_shadow(Shadow {
            y: 1.0,
            blur: 2.0,
            color: Color::BLACK.alpha(0.05),
            ..Shadow::default()
        })
        .children(rows.into_iter().enumerate().map(|(index, row)| {
            if index == 0 {
                row
            } else {
                row.border_sides([1.0, 0.0, 0.0, 0.0], divider)
            }
        }))
}

/// `SettingsRow`: the title and description, `control` at the right, 32 points apart.
pub fn row_with(
    key: String,
    title: &str,
    detail: &str,
    control: Option<El>,
    palette: &Palette,
) -> El {
    row_reset(key, title, None, detail, control, palette)
}

/// [`row_with`] with `SettingResetButton` beside the title while the value differs from its
/// default.
pub fn row_reset(
    key: String,
    title: &str,
    reset: Option<El>,
    detail: &str,
    control: Option<El>,
    palette: &Palette,
) -> El {
    let heading = row()
        .min_h(20.0)
        .gap(6.0)
        .center_y()
        .child(
            text(title.to_owned())
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground),
        )
        .children(reset);
    let mut words = col().grow(1.0).min_w(0.0).gap(4.0).child(heading);
    if !detail.is_empty() {
        words = words.child(
            text(detail.to_owned())
                .font(palette.ui(DESCRIPTION))
                .color(palette.muted)
                .max_w(672.0)
                .wrap(),
        );
    }
    row()
        .key(key)
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(32.0)
        .center_y()
        .child(words)
        .children(control)
}

/// The row of `setting`, its control bound to the saved value.
pub fn setting_row(app: &App, setting: &'static Setting, palette: &Palette) -> El {
    setting_row_described(app, setting, setting.description, palette)
}

/// [`setting_row`] with a description that follows the value.
pub fn setting_row_described(
    app: &App,
    setting: &'static Setting,
    description: &str,
    palette: &Palette,
) -> El {
    let control = match setting.control {
        Control::Switch(default) => {
            let on = app.setting_on(setting.key, setting.scope, default);
            toggle_switch(
                &format!("settings/{}", setting.id),
                setting.title,
                on,
                palette,
            )
            .on_press(move |app: &mut App| {
                app.set_setting(
                    setting.key,
                    setting.scope,
                    Value::Bool(!on),
                    &Value::Bool(default),
                );
            })
        }
        control => {
            let current = setting.value(app);
            let options = control.options();
            let label = options
                .iter()
                .find(|(value, _)| *value == current)
                .map_or_else(
                    || current.as_str().unwrap_or_default().to_owned(),
                    |(_, label)| (*label).to_owned(),
                );
            select_trigger(
                setting.id,
                setting.title,
                &label,
                control.width(),
                app,
                palette,
            )
        }
    };
    let default = setting.control.default_value();
    let reset = (setting.value(app) != default).then(|| {
        reset_button(
            &format!("settings/{}/reset", setting.id),
            &format!("Reset {} to default", setting.title.to_lowercase()),
            palette,
        )
        .on_press(move |app: &mut App| {
            let default = setting.control.default_value();
            app.set_setting(setting.key, setting.scope, default.clone(), &default);
        })
    });
    highlighted(
        app,
        setting.id,
        row_reset(
            format!("settings/row/{}", setting.id),
            setting.title,
            reset,
            description,
            Some(control),
            palette,
        ),
        palette,
    )
}

/// `SettingResetButton`: a 20-point ghost button with the undo arrow.
pub fn reset_button(key: &str, label: &str, palette: &Palette) -> El {
    let button = el()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .size(20.0, 20.0)
        .radius(metrics::RADIUS_SM)
        .center()
        .cursor(Cursor::Pointer)
        .child(glyph(&icons::UNDO_2, 12.0, palette.muted));
    motion::hover_surface(button, palette.accent)
}

/// `row`, outlined while a search result points at it.
pub fn highlighted(app: &App, id: &str, row: El, palette: &Palette) -> El {
    if app.settings_ui.highlight == Some(id) {
        row.fill(palette.accent.alpha(palette.accent.a * 0.35))
            .box_shadow(Shadow {
                spread: 1.0,
                color: palette.ring.alpha(0.6),
                inset: true,
                ..Shadow::default()
            })
    } else {
        row
    }
}

/// Rows for a list of settings.
pub fn rows(app: &App, settings: &'static [Setting], palette: &Palette) -> Vec<El> {
    settings
        .iter()
        .map(|setting| setting_row(app, setting, palette))
        .collect()
}

/// [`parts::select_trigger`] `width` wide (Settings sets each trigger's width, as the web's
/// `className`s do), naming `label` and showing `value`, outlined in the ring while open.
pub fn trigger(
    key: &str,
    label: &str,
    value: &str,
    width: f32,
    open: bool,
    palette: &Palette,
) -> El {
    let trigger = parts::select_trigger(key, label, value, palette)
        .w(width)
        .min_w(width)
        .expanded(open);
    if open {
        trigger.border(1.0, palette.ring)
    } else {
        trigger
    }
}

/// The dropdown trigger of setting `id`: it opens the setting's menu under it.
pub fn select_trigger(
    id: &'static str,
    title: &str,
    value: &str,
    width: f32,
    app: &App,
    palette: &Palette,
) -> El {
    trigger(
        &format!("settings/{id}"),
        title,
        value,
        width,
        app.settings_ui.menu == Some(id),
        palette,
    )
    .on_press(move |app: &mut App| app.toggle_settings_menu(id))
}

/// `SelectPopup`: the menu of trigger `settings/<id>`, right-aligned under it, dismissed by
/// Escape or a press outside. Like the web's, it opens and closes without a transition.
pub fn menu(id: &str, width: f32, items: Vec<El>, palette: &Palette) -> El {
    menu_aligned(id, width, items, Align::End, palette)
}

/// [`menu`] lined up with its trigger's `align` edge (`align="start"` opens it rightward).
pub fn menu_aligned(id: &str, width: f32, items: Vec<El>, align: Align, palette: &Palette) -> El {
    motion::cut(
        palette
            .popover(
                col()
                    .key(format!("settings/{id}/menu"))
                    .role("listbox")
                    .min_w(width)
                    .padding(4.0)
                    .gap(1.0)
                    .children(items),
            )
            .anchored_fit(format!("settings/{id}"), Side::Bottom, align, 4.0)
            .modal(true, App::close_settings_menu),
    )
}

/// `SelectItem`: `label` in a 28-point row, the current one washed, hovered in the accent.
pub fn menu_item(key: String, label: &str, selected: bool, palette: &Palette) -> El {
    let item = row()
        .key(key)
        .role("option")
        .label(label.to_owned())
        .checked(selected)
        .w_full()
        .min_h(28.0)
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::RADIUS_SM)
        .cursor(Cursor::Pointer)
        .child(
            text(label.to_owned())
                .font(palette.ui(type_::BODY))
                .color(palette.foreground)
                .grow(1.0),
        );
    let item = motion::hover_surface(item, palette.accent);
    if selected {
        item.fill(palette.wash(0.08))
    } else {
        item
    }
}

/// The menu of a dropdown [`Setting`].
pub fn setting_menu(app: &App, setting: &'static Setting, palette: &Palette) -> El {
    let current = setting.value(app);
    let items = setting
        .control
        .options()
        .into_iter()
        .enumerate()
        .map(|(index, (value, label))| {
            let selected = value == current;
            menu_item(
                format!("settings/{}/{}", setting.id, option_key(&value, index)),
                label,
                selected,
                palette,
            )
            .on_press(move |app: &mut App| {
                let default = setting.control.default_value();
                app.set_setting(setting.key, setting.scope, value.clone(), &default);
            })
        })
        .collect();
    menu(setting.id, setting.control.width(), items, palette)
}

/// An option's key segment: its literal, or its place for `null`.
fn option_key(value: &Value, index: usize) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => format!("default-{index}"),
        other => other.to_string(),
    }
}

/// A text button with the pointer cursor.
pub fn action(key: &str, label: &str, look: ButtonLook, palette: &Palette) -> El {
    button(key, label, look, palette).cursor(Cursor::Pointer)
}

/// A `size="sm"` button with a leading icon, in `look`.
pub fn icon_action(
    key: &str,
    label: &str,
    icon: &'static Icon,
    look: ButtonLook,
    palette: &Palette,
) -> El {
    let ink = match look {
        ButtonLook::Primary => palette.primary_foreground,
        ButtonLook::Destructive => palette.error,
        _ => palette.foreground,
    };
    let control = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(metrics::CONTROL_HEIGHT_SM)
        .px(10.0)
        .gap(6.0)
        .center()
        .radius(metrics::CONTROL_RADIUS)
        .press_scale(0.97)
        .cursor(Cursor::Pointer)
        .child(glyph(
            icon,
            14.0,
            if look == ButtonLook::Primary {
                ink
            } else {
                palette.icon_muted
            },
        ))
        .child(
            text(label.to_owned())
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(ink),
        );
    button_chrome(control, look, palette)
}

/// A muted value at a row's right (`text-sm text-muted-foreground`), selectable.
pub fn value_text(words: impl Into<String>, palette: &Palette) -> El {
    text(words.into())
        .font(palette.ui(type_::BODY))
        .color(palette.muted)
        .truncate()
        .max_w(360.0)
}

/// A monospace value chip, for paths, origins and versions.
pub fn mono_chip(words: impl Into<String>, palette: &Palette) -> El {
    el().px(8.0)
        .py(3.0)
        .radius(metrics::RADIUS_SM + 2.0)
        .fill(palette.wash(if palette.dark { 0.06 } else { 0.05 }))
        .child(
            text(words.into())
                .font(palette.ui(type_::MONO))
                .color(palette.foreground)
                .truncate(),
        )
        .max_w(420.0)
}

/// A small coloured status pill with a dot.
pub fn status_pill(words: impl Into<String>, ink: Color, palette: &Palette) -> El {
    row()
        .gap(6.0)
        .center_y()
        .px(6.0)
        .h(20.0)
        .radius(metrics::RADIUS_SM)
        .fill(ink.alpha(if palette.dark { 0.16 } else { 0.08 }))
        .child(el().size(6.0, 6.0).radius(3.0).fill(ink))
        .child(
            text(words.into())
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(ink),
        )
}

/// A line of quiet copy inside a group (`text-xs text-muted-foreground`), wrapping.
pub fn note(words: impl Into<String>, palette: &Palette) -> El {
    text(words.into())
        .font(palette.ui(DESCRIPTION))
        .color(palette.muted)
        .wrap()
        .px(16.0)
        .py(12.0)
}

/// Where the server's settings would be: loading, or offline with a retry.
pub fn server_pending(app: &App, palette: &Palette) -> El {
    let offline = app.vm.connection.can_reconnect();
    let mut line = row()
        .key("settings/pending")
        .w_full()
        .py(24.0)
        .gap(8.0)
        .center()
        .child(glyph(
            if offline {
                &icons::WIFI_OFF
            } else {
                &icons::LOADER
            },
            14.0,
            palette.icon_muted,
        ))
        .child(
            text(if offline {
                format!(
                    "Reconnect {} to change its settings.",
                    app.vm.environment_label
                )
            } else {
                "Loading the server's settings…".to_owned()
            })
            .font(palette.ui(type_::BODY))
            .color(palette.muted),
        );
    if offline {
        line = line.child(
            action("settings/retry", "Retry", ButtonLook::Outline, palette)
                .on_press(App::reconnect),
        );
    }
    group(vec![line], palette)
}
