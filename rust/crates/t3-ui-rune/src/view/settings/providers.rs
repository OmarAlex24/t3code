//! Settings → Providers (`ProviderSettingsPanel.tsx`): the scope sentence
//! (`SettingsScopeSentence.tsx`), the Providers card with its instance list at the left and the
//! selected instance's editor at the right (`ProviderInstanceCard` in its `list` and `editor`
//! modes), and Usage providers (`UsageProviderSettings.tsx`). Every provider edit saves at once
//! through `server.updateSettings`' `providerInstanceMutation`, as `persistProviderInstance` does.

use std::collections::HashMap;

use rune::{Align, Cursor, El, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::TextInput;
use serde_json::{Map, Value, json};
use t3_client_runtime::provider_settings::{
    self as model, FieldControl, ProviderField, ProviderRow, StatusKey,
};
use t3_client_runtime::wire::ProviderSummary;

use super::controls::{
    self, DESCRIPTION, action, group, menu_aligned, menu_item, note, page, reset_button,
    server_pending,
};
use crate::app::{App, UiCommand};
use crate::icons;
use crate::provider_icons::instance_mark;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{self, LAPTOP, SERVER, toggle_switch};
use crate::view::{ButtonLook, button_chrome, glyph};

/// The instance list's width (`grid-cols-[17rem_minmax(0,1fr)]`).
const RAIL_WIDTH: f32 = 272.0;
/// The card's tallest (`h-[min(44rem,calc(100dvh-11rem))]`), shortest (`min-h-[32rem]`), and what
/// the window keeps around it.
const CARD_MAX: f32 = 704.0;
const CARD_MIN: f32 = 512.0;
const CARD_WINDOW_INSET: f32 = 176.0;
/// A list row's least height (`min-h-18`).
const LIST_ROW: f32 = 72.0;
/// A text field's width in the editor (`w-56`).
const FIELD_WIDTH: f32 = 224.0;

/// The project scope's menu.
pub const SCOPE_PROJECT_MENU: &str = "scope-project";
/// The environment scope's menu.
pub const SCOPE_ENVIRONMENT_MENU: &str = "scope-environment";
/// Add provider's menu, under the title's plus.
pub const ADD_PROVIDER_MENU: &str = "add-provider";
/// Add provider's menu, over the list's last row.
pub const ADD_PROVIDER_ROW_MENU: &str = "add-provider-row";

/// The dropdown menu of a select field, by its config key.
fn field_menu(key: &str) -> Option<&'static str> {
    Some(match key {
        "idleCompaction" => "provider-field-idle-compaction",
        "authMethod" => "provider-field-auth-method",
        "source" => "provider-field-source",
        _ => return None,
    })
}

/// A usage source being added (`AddUsageLimitSourceDialog`).
#[derive(Debug, Clone, Default)]
pub struct SourceForm {
    /// `cliproxy` (a hub) or `http`.
    pub kind: &'static str,
    /// The hub or endpoint URL.
    pub url: TextEdit,
    /// The management key or bearer token.
    pub key: TextEdit,
    /// The optional label.
    pub label: TextEdit,
}

/// What Settings → Providers remembers.
#[derive(Debug, Clone, Default)]
pub struct ProvidersUi {
    /// The instance the editor shows; the list's first when unset or gone.
    pub selected: Option<String>,
    /// Text fields being typed in, by `<instance id>/<key>`.
    pub fields: HashMap<String, TextEdit>,
    /// The project the scope sentence names; `None` is All projects.
    pub scope_project: Option<String>,
    /// Whether a page spanning environments names the window's own instead of All environments.
    pub scope_environment: bool,
    /// The instance whose reset or removal waits for a confirmation.
    pub confirm_reset: Option<String>,
    /// The usage source whose removal waits for a confirmation.
    pub confirm_source: Option<String>,
    /// The usage source being added.
    pub source_form: Option<SourceForm>,
    /// Whether signed-in emails show unmasked.
    pub reveal_email: bool,
}

impl ProvidersUi {
    /// Back to the list's first instance, nothing typed or waiting.
    pub fn reset(&mut self) {
        *self = Self {
            scope_project: self.scope_project.take(),
            scope_environment: self.scope_environment,
            ..Self::default()
        };
    }
}

/// What a text field commits to.
#[derive(Debug, Clone, Copy)]
enum FieldTarget {
    /// The instance's display name.
    DisplayName,
    /// A runtime field of its config.
    Config(&'static ProviderField),
}

impl FieldTarget {
    fn key(self) -> &'static str {
        match self {
            Self::DisplayName => "displayName",
            Self::Config(field) => field.key,
        }
    }

    /// What the field shows when nothing is typed.
    fn saved(self, instance: &Value) -> String {
        match self {
            Self::DisplayName => instance
                .get("displayName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            Self::Config(field) if field.control == FieldControl::Password => String::new(),
            Self::Config(field) => model::config_string(instance, field.key),
        }
    }
}

fn object_at(value: Option<&Value>) -> Option<Map<String, Value>> {
    value.and_then(Value::as_object).cloned()
}

impl App {
    /// `providerInstances`: as last saved from here, else the server's settings, else its config.
    #[must_use]
    pub fn provider_instances(&self) -> Map<String, Value> {
        self.settings_map("providerInstances", |settings| {
            settings.provider_instances.clone()
        })
    }

    /// `usageLimitSources`, read like [`App::provider_instances`].
    #[must_use]
    pub fn usage_sources(&self) -> Map<String, Value> {
        self.settings_map("usageLimitSources", |settings| {
            settings.usage_limit_sources.clone()
        })
    }

    fn settings_map(
        &self,
        key: &str,
        typed: impl Fn(&t3_client_runtime::wire::ServerSettings) -> Map<String, Value>,
    ) -> Map<String, Value> {
        object_at(self.settings_ui.server.get(key))
            .or_else(|| {
                self.store.read(|state| {
                    state
                        .settings()
                        .map(&typed)
                        .or_else(|| object_at(state.config()?.settings.get(key)))
                })
            })
            .unwrap_or_default()
    }

    /// Instance `instance_id`'s config: what is saved, else its driver's defaults.
    fn provider_instance(&self, instance_id: &str, driver: &str) -> Value {
        self.provider_instances()
            .get(instance_id)
            .cloned()
            .unwrap_or_else(|| json!({ "driver": driver }))
    }

    /// Saves `next` as `instance_id` with `patch` (`persistInstance`), showing it at once.
    pub fn save_provider_instance(
        &mut self,
        instance_id: &str,
        next: Value,
        patch: Map<String, Value>,
    ) {
        self.settings_ui.menu = None;
        let mut instances = self.provider_instances();
        instances.insert(instance_id.to_owned(), next.clone());
        let server = &mut self.settings_ui.server;
        server.insert("providerInstances".to_owned(), Value::Object(instances));
        for (key, value) in &patch {
            server.insert(key.clone(), value.clone());
        }
        self.send(UiCommand::SaveSettings {
            patch,
            provider_instance: Some(model::upsert(instance_id, next)),
        });
    }

    /// Turns `instance_id` on or off (`updateInstance`): turning off the instance that writes
    /// titles and commit messages moves them back to the default model.
    pub fn set_provider_enabled(&mut self, instance_id: &str, driver: &str, enabled: bool) {
        let next = model::with_enabled(&self.provider_instance(instance_id, driver), enabled);
        let patch = if enabled {
            Map::new()
        } else {
            let mut settings = Map::new();
            let selection = self.setting(
                "textGenerationModelSelection",
                super::state::Scope::Server,
                &Value::Null,
            );
            if !selection.is_null() {
                settings.insert("textGenerationModelSelection".to_owned(), selection);
            }
            model::disable_patch(&settings, instance_id)
        };
        self.save_provider_instance(instance_id, next, patch);
    }

    /// Drops `instance_id`'s saved settings: a default instance resets, any other is removed.
    pub fn remove_provider_instance(&mut self, instance_id: &str) {
        let ui = &mut self.settings_ui;
        ui.menu = None;
        ui.providers.confirm_reset = None;
        ui.providers
            .fields
            .retain(|key, _| !key.starts_with(&format!("{instance_id}/")));
        let mut instances = self.provider_instances();
        instances.shift_remove(instance_id);
        self.settings_ui
            .server
            .insert("providerInstances".to_owned(), Value::Object(instances));
        self.send(UiCommand::SaveSettings {
            patch: Map::new(),
            provider_instance: Some(model::remove(instance_id)),
        });
    }

    /// Adds an instance of `driver` under its first free id and shows it (Add provider).
    pub fn add_provider_instance(&mut self, driver: &str) {
        let instances = self.provider_instances();
        let live = self.vm.settings.providers.clone();
        let taken: Vec<&str> = instances
            .keys()
            .map(String::as_str)
            .chain(live.iter().map(|provider| provider.instance_id.as_str()))
            .collect();
        let (instance_id, instance) = model::new_instance(driver, &taken);
        let mut instances = instances.clone();
        instances.insert(instance_id.clone(), instance.clone());
        let ui = &mut self.settings_ui;
        ui.menu = None;
        ui.server
            .insert("providerInstances".to_owned(), Value::Object(instances));
        ui.providers.selected = Some(instance_id.clone());
        self.send(UiCommand::SaveSettings {
            patch: Map::new(),
            provider_instance: Some(model::create(&instance_id, instance)),
        });
    }

    fn provider_field(
        &mut self,
        instance_id: &str,
        driver: &str,
        target: FieldTarget,
    ) -> &mut TextEdit {
        let key = format!("{instance_id}/{}", target.key());
        let saved = (!self.settings_ui.providers.fields.contains_key(&key))
            .then(|| target.saved(&self.provider_instance(instance_id, driver)));
        self.settings_ui
            .providers
            .fields
            .entry(key)
            .or_insert_with(|| TextEdit::new(saved.unwrap_or_default()))
    }

    /// Saves a typed field (Enter, or leaving it) when it changed.
    fn commit_provider_field(&mut self, instance_id: &str, driver: &str, target: FieldTarget) {
        let key = format!("{instance_id}/{}", target.key());
        let Some(edit) = self.settings_ui.providers.fields.remove(&key) else {
            return;
        };
        let instance = self.provider_instance(instance_id, driver);
        let typed = edit.text.clone();
        let next = match target {
            FieldTarget::DisplayName => model::with_display_name(&instance, &typed),
            // A secret left empty keeps the saved one; its clear button removes it.
            FieldTarget::Config(field)
                if field.control == FieldControl::Password && typed.trim().is_empty() =>
            {
                return;
            }
            FieldTarget::Config(field) => model::with_config_value(&instance, field, &typed),
        };
        if next != instance {
            self.save_provider_instance(instance_id, next, Map::new());
        }
    }

    /// Adds or (with `None`) removes usage source `id`; the patch merges per entry.
    fn set_usage_source(&mut self, id: &str, source: Option<Value>) {
        let mut sources = self.usage_sources();
        match &source {
            Some(source) => {
                sources.insert(id.to_owned(), source.clone());
            }
            None => {
                sources.shift_remove(id);
            }
        }
        let ui = &mut self.settings_ui;
        ui.providers.confirm_source = None;
        ui.server
            .insert("usageLimitSources".to_owned(), Value::Object(sources));
        let mut entry = Map::new();
        entry.insert(id.to_owned(), source.unwrap_or(Value::Null));
        let mut patch = Map::new();
        patch.insert("usageLimitSources".to_owned(), Value::Object(entry));
        self.send(UiCommand::SaveSettings {
            patch,
            provider_instance: None,
        });
    }

    /// Adds the usage source the form holds, once it can be saved.
    fn submit_usage_source(&mut self) {
        let Some(form) = &self.settings_ui.providers.source_form else {
            return;
        };
        let (url, key, label) = (
            form.url.text.trim().to_owned(),
            form.key.text.trim().to_owned(),
            form.label.text.trim().to_owned(),
        );
        let kind = form.kind;
        if !source_form_ready(kind, &url, &key) {
            return;
        }
        let id = model::usage_source_id(&url, kind, &self.usage_sources());
        let mut source = json!({ "kind": kind, "url": url, "managementKey": key, "enabled": true });
        if !label.is_empty() {
            source["label"] = json!(label);
        }
        self.settings_ui.providers.source_form = None;
        self.set_usage_source(&id, Some(source));
    }
}

/// Whether the add-source form can save (`canSave`): a hub needs its URL and key, an HTTP source
/// an `http(s)` URL without credentials.
fn source_form_ready(kind: &str, url: &str, key: &str) -> bool {
    if kind == "http" {
        let Some(rest) = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
        else {
            return false;
        };
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        !host.is_empty() && !host.contains('@')
    } else {
        !url.is_empty() && !key.is_empty()
    }
}

/// An outline `size="sm"` pill of the scope sentence: an icon, its value and a chevron.
fn scope_pill(
    id: &'static str,
    aria: &str,
    icon: Option<El>,
    value: &str,
    palette: &Palette,
) -> El {
    let pill = row()
        .key(format!("settings/{id}"))
        .role("button")
        .label(format!("{aria}: {value}"))
        .h(metrics::CONTROL_HEIGHT_SM)
        .max_w(288.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
        .cursor(Cursor::Pointer)
        .children(icon)
        .child(
            text(value.to_owned())
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground)
                .truncate()
                .min_w(0.0),
        )
        .child(glyph(
            &icons::CHEVRON_DOWN,
            14.0,
            palette.icon_muted.alpha(0.7),
        ))
        .on_press(move |app: &mut App| app.toggle_settings_menu(id));
    button_chrome(pill, ButtonLook::Outline, palette)
}

/// The window's environment: its name, and whether it is this computer.
fn environment(app: &App) -> (String, bool) {
    let local = app
        .environments
        .environments
        .iter()
        .find(|environment| environment.current)
        .is_none_or(|environment| environment.local);
    (app.vm.environment_label.clone(), local)
}

/// Whether the shown page spans environments: Providers keeps to one (`singleEnvironment`), so
/// its sentence always names the window's.
fn spans_environments(app: &App) -> bool {
    app.settings_ui.section != super::SettingsSection::Providers
}

/// `SettingsScopeSentence`: `Applying settings for [project] on [environment]`, or `across [All
/// environments]` on a page that spans them until the window's environment is picked.
pub fn scope_sentence(app: &App, palette: &Palette) -> El {
    let project = app
        .settings_ui
        .providers
        .scope_project
        .as_ref()
        .and_then(|id| {
            app.store
                .read(|state| state.project(id).map(|project| project.title.to_string()))
        });
    let (environment, local) = environment(app);
    let words = |words: &str| {
        text(words.to_owned())
            .font(palette.ui(type_::BODY))
            .color(palette.muted)
    };
    let across = spans_environments(app) && !app.settings_ui.providers.scope_environment;
    let environment_pill = if across {
        scope_pill(
            SCOPE_ENVIRONMENT_MENU,
            "Environment scope",
            None,
            super::live::ALL_ENVIRONMENTS,
            palette,
        )
    } else {
        scope_pill(
            SCOPE_ENVIRONMENT_MENU,
            "Environment scope",
            Some(glyph(
                if local { &LAPTOP } else { &SERVER },
                14.0,
                palette.icon_muted,
            )),
            &environment,
            palette,
        )
    };
    row()
        .key("settings/scope")
        .w_full()
        .px(16.0)
        .gap(6.0)
        .center_y()
        .child(words("Applying settings for"))
        .child(scope_pill(
            SCOPE_PROJECT_MENU,
            "Project scope",
            None,
            project.as_deref().unwrap_or("All projects"),
            palette,
        ))
        .child(words(if across { "across" } else { "on" }))
        .child(environment_pill)
}

/// A ghost `size="xs"` button in the muted ink (`ghost-muted`): an optional icon and words.
fn ghost_xs(
    key: &str,
    label: &str,
    icon: Option<&'static rune::Icon>,
    words: &str,
    palette: &Palette,
) -> El {
    let control = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(24.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(metrics::RADIUS_MD - 2.0)
        .cursor(Cursor::Pointer)
        .children(icon.map(|icon| glyph(icon, 14.0, palette.icon_muted)))
        .child(
            text(words.to_owned())
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(palette.muted),
        );
    button_chrome(control, ButtonLook::Ghost, palette)
}

/// An outline `size="xs"` button with a leading icon.
fn outline_xs(key: &str, label: &str, icon: &'static rune::Icon, palette: &Palette) -> El {
    let control = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(24.0)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .radius(metrics::RADIUS_MD - 2.0)
        .cursor(Cursor::Pointer)
        .child(glyph(icon, 12.0, palette.icon_muted))
        .child(
            text(label.to_owned())
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(palette.foreground),
        );
    button_chrome(control, ButtonLook::Outline, palette)
}

/// A 24-point ghost icon button (`size="icon-xs"`).
fn icon_xs(
    key: &str,
    label: &str,
    icon: &'static rune::Icon,
    ink: rune::Color,
    palette: &Palette,
) -> El {
    let control = el()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .size(24.0, 24.0)
        .radius(metrics::RADIUS_MD - 2.0)
        .center()
        .cursor(Cursor::Pointer)
        .child(glyph(icon, 14.0, ink));
    button_chrome(control, ButtonLook::Ghost, palette)
}

/// The Providers heading with Add provider beside it, and Update all and the last check at its
/// right (`SettingsSection`'s `titleAction` and `headerAction`).
fn providers_header(app: &App, palette: &Palette) -> El {
    let live = &app.vm.settings.providers;
    let add = icon_xs(
        &format!("settings/{ADD_PROVIDER_MENU}"),
        "Add provider",
        &icons::PLUS,
        palette.icon_muted,
        palette,
    )
    .on_press(|app: &mut App| app.toggle_settings_menu(ADD_PROVIDER_MENU));
    let candidates = model::update_candidates(live);
    let update_all = (!candidates.is_empty()).then(|| {
        let names = candidates
            .iter()
            .map(|(driver, _)| {
                model::provider_driver(driver).map_or(driver.as_str(), |known| known.label)
            })
            .collect::<Vec<_>>()
            .join(", ");
        ghost_xs(
            "settings/providers/update-all",
            "Update all",
            None,
            "Update all",
            palette,
        )
        .help(format!("{}: {names}", app.vm.environment_label))
        .on_press(move |app: &mut App| {
            app.send(UiCommand::UpdateProviders {
                targets: candidates.clone(),
            });
        })
    });
    let checked = model::last_checked_ms(live).map_or_else(String::new, |checked| {
        model::checked_label(checked, app.now_ms)
    });
    let refresh = ghost_xs(
        "settings/refresh-providers",
        "Refresh provider status",
        Some(&icons::REFRESH),
        &checked,
        palette,
    )
    .help("Refresh provider status")
    .on_press(App::refresh_providers);
    row()
        .key("settings/providers/header")
        .w_full()
        .min_h(28.0)
        .pl(16.0)
        .pr(8.0)
        .gap(16.0)
        .center_y()
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .center_y()
                .child(
                    text("Providers")
                        .font(palette.ui(type_::HEADING))
                        .color(palette.foreground),
                )
                .child(add),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .children(update_all)
                .child(refresh),
        )
}

/// The live snapshot of `instance_id`, if the server lists it.
fn live_of<'a>(app: &'a App, instance_id: &str) -> Option<&'a ProviderSummary> {
    app.vm
        .settings
        .providers
        .iter()
        .find(|provider| provider.instance_id == instance_id)
}

/// A row's mark (`ProviderInstanceIcon`, `size-5` around a `size-4` glyph).
fn row_mark(row: &ProviderRow, live: Option<&ProviderSummary>, palette: &Palette) -> El {
    let icon_url = live.and_then(|live| live.icon_url.as_deref());
    el().size(20.0, 20.0).center().child(instance_mark(
        &row.driver,
        &row.name(),
        icon_url,
        16.0,
        palette,
    ))
}

/// The dot a status that needs attention leads with.
fn status_dot(key: StatusKey, palette: &Palette) -> Option<El> {
    match key {
        StatusKey::Warning => Some(parts::dot(palette.warning)),
        StatusKey::Error => Some(parts::dot(palette.error)),
        _ => None,
    }
}

/// The small update arrow beside a version (`ArrowUpCircleIcon`), naming the update.
fn update_mark(key: String, live: Option<&ProviderSummary>, palette: &Palette) -> Option<El> {
    let advisory = model::update_advisory(live?)?;
    Some(
        el().key(key)
            .role("img")
            .label(format!("{}: {}", advisory.title, advisory.detail))
            .help(advisory.detail)
            .size(16.0, 16.0)
            .center()
            .child(glyph(&icons::CIRCLE_ARROW_UP, 14.0, palette.muted)),
    )
}

/// One instance of the list (`ProviderInstanceCard` with `mode="list"`): its mark, name, version
/// and update, its status under them, and its switch, which saves at once.
fn list_row(app: &App, row_model: &ProviderRow, selected: bool, palette: &Palette) -> El {
    let id = row_model.instance_id.clone();
    let live = live_of(app, &id);
    let enabled = row_model.enabled();
    let status = model::provider_status(live, enabled);
    let name = row_model.name();
    let version = model::version_label(live.and_then(|live| live.version.as_deref()));
    let title = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(name.clone())
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground)
                .truncate()
                .min_w(0.0),
        )
        .children(version.map(|version| {
            text(version)
                .font(palette.ui(type_::MONO))
                .color(palette.muted)
                .truncate()
                .max_w(96.0)
        }))
        .children(update_mark(
            format!("settings/provider/{id}/update"),
            live,
            palette,
        ));
    let status_row = row()
        .w_full()
        .mt(2.0)
        .gap(6.0)
        .children(status_dot(status.key, palette).map(|dot| el().h(18.0).center_y().child(dot)))
        .child(
            text(status.list_line())
                .font(palette.ui(DESCRIPTION))
                .color(palette.muted.alpha(palette.muted.a * 0.8))
                .wrap()
                .max_lines(2)
                .grow(1.0)
                .min_w(0.0),
        );
    let words = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(12.0)
        .child(row_mark(row_model, live, palette))
        .child(col().grow(1.0).min_w(0.0).child(title).child(status_row))
        .opacity(if enabled || selected { 1.0 } else { 0.6 });
    let (driver, toggle_id) = (row_model.driver.clone(), id.clone());
    let switch = toggle_switch(
        &format!("settings/provider/{id}/enabled"),
        &format!("Enable {name}"),
        enabled,
        palette,
    )
    .on_press(move |app: &mut App| app.set_provider_enabled(&toggle_id, &driver, !enabled));
    let select = id.clone();
    let item = row()
        .key(format!("settings/provider/{id}"))
        .role("button")
        .label(format!("Select {name}"))
        .checked(selected)
        .w_full()
        .min_h(LIST_ROW)
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .on_press(move |app: &mut App| {
            let ui = &mut app.settings_ui;
            ui.menu = None;
            ui.providers.confirm_reset = None;
            ui.providers.selected = Some(select.clone());
        })
        .child(words)
        .child(switch);
    if selected {
        item.fill(palette.foreground.alpha(0.06))
    } else {
        crate::motion::hover_surface(
            item,
            palette.surface_muted.alpha(palette.surface_muted.a * 0.25),
        )
    }
}

/// The list's last row: Add provider.
fn add_row(palette: &Palette) -> El {
    let item = row()
        .key(format!("settings/{ADD_PROVIDER_ROW_MENU}"))
        .role("button")
        .label("Add provider")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .on_press(|app: &mut App| app.toggle_settings_menu(ADD_PROVIDER_ROW_MENU))
        .child(glyph(&icons::PLUS, 16.0, palette.muted))
        .child(
            text("Add provider")
                .font(palette.ui(type_::BODY))
                .color(palette.muted),
        );
    crate::motion::hover_surface(
        item,
        palette.surface_muted.alpha(palette.surface_muted.a * 0.25),
    )
}

/// A row of the editor (`SettingsRow`): its title, then a description and status under it, and
/// its control at the right.
fn detail_row(
    key: String,
    title: &str,
    description: Option<El>,
    status: Option<El>,
    control: Option<El>,
    palette: &Palette,
) -> El {
    let words = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(title.to_owned())
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground),
        )
        .children(description)
        .children(status.map(|status| el().pt(2.0).w_full().child(status)));
    row()
        .key(key)
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(32.0)
        .center_y()
        .child(words)
        .children(control.map(|control| row().gap(8.0).center_y().child(control)))
}

/// A description line under a row's title.
fn described(words: impl Into<String>, palette: &Palette) -> El {
    text(words.into())
        .font(palette.ui(DESCRIPTION))
        .color(palette.muted)
        .wrap()
        .max_w(672.0)
}

/// A flat section of the editor: its heading, then its rows with hairlines between them (the
/// detail pane draws no cards inside its card).
fn detail_section(
    key: &str,
    title: &str,
    icon: Option<El>,
    action: Option<El>,
    rows: Vec<El>,
    palette: &Palette,
) -> El {
    let divider = palette.hairline(0.5);
    col()
        .key(format!("settings/provider-detail/{key}"))
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .min_h(28.0)
                .px(16.0)
                .gap(8.0)
                .center_y()
                .children(icon)
                .child(
                    text(title.to_owned())
                        .font(palette.ui(type_::HEADING))
                        .color(palette.foreground)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .children(action),
        )
        .child(
            col()
                .w_full()
                .children(rows.into_iter().enumerate().map(|(index, row)| {
                    if index == 0 {
                        row
                    } else {
                        row.border_sides([1.0, 0.0, 0.0, 0.0], divider)
                    }
                })),
        )
}

/// An email with its local part masked until pressed (`RedactedSensitiveText`).
fn masked_email(email: &str, reveal: bool, palette: &Palette) -> El {
    let shown = if reveal {
        email.to_owned()
    } else {
        let (local, domain) = email.split_once('@').unwrap_or((email, ""));
        let dots = "•".repeat(local.chars().count().clamp(3, 8));
        if domain.is_empty() {
            dots
        } else {
            format!("{dots}@{domain}")
        }
    };
    text(shown)
        .key("settings/provider-detail/email")
        .role("button")
        .label("Toggle account email visibility")
        .help(if reveal {
            "Click to hide email"
        } else {
            "Click to reveal email"
        })
        .font(palette.ui(type_::SMALL))
        .color(palette.muted)
        .cursor(Cursor::Pointer)
        .truncate()
        .on_press(|app: &mut App| {
            let providers = &mut app.settings_ui.providers;
            providers.reveal_email = !providers.reveal_email;
        })
}

/// The Status row's content: the headline and detail, or who is signed in; then Update now.
fn status_content(
    app: &App,
    row_model: &ProviderRow,
    live: Option<&ProviderSummary>,
    palette: &Palette,
) -> El {
    let enabled = row_model.enabled();
    let status = model::provider_status(live, enabled);
    let small = |words: String| {
        text(words)
            .font(palette.ui(type_::SMALL))
            .color(palette.muted)
            .wrap()
            .min_w(0.0)
    };
    let email = live
        .filter(|live| enabled && live.auth.status == "authenticated")
        .and_then(|live| live.auth.email.as_deref())
        .map(str::trim)
        .filter(|email| !email.is_empty());
    // `flex-wrap gap-x-1.5`: a detail too long to sit beside the headline takes its own line
    // and wraps there, instead of squeezing into the room the headline leaves.
    let mut summary = row().w_full().flex_wrap().gaps(0.0, 6.0).center_y();
    if let Some(email) = email {
        summary = summary
            .children(
                status
                    .needs_attention()
                    .then(|| status_dot(status.key, palette))
                    .flatten(),
            )
            .child(small("Authenticated as".to_owned()))
            .child(masked_email(
                email,
                app.settings_ui.providers.reveal_email,
                palette,
            ))
            .children(
                live.and_then(|live| model::auth_label(&live.auth))
                    .map(|label| small(format!("· {label}"))),
            );
    } else {
        summary = summary
            .children(status_dot(status.key, palette))
            .child(small(status.headline.clone()));
    }
    if let Some(detail) = &status.detail {
        summary = summary.child(
            small(format!("· {detail}"))
                .key(format!(
                    "settings/provider/{}/status-detail",
                    row_model.instance_id
                ))
                .shrink(),
        );
    }
    let mut content = col().w_full().gap(4.0).child(summary);
    let can_update =
        live.is_some_and(|live| model::update_advisory(live).is_some() && model::can_update(live));
    if can_update {
        let target = (row_model.driver.clone(), row_model.instance_id.clone());
        content = content.child(
            row().pt(4.0).child(
                outline_xs(
                    &format!("settings/provider/{}/update-now", row_model.instance_id),
                    "Update now",
                    &crate::icons::DOWNLOAD,
                    palette,
                )
                .on_press(move |app: &mut App| {
                    app.send(UiCommand::UpdateProviders {
                        targets: vec![target.clone()],
                    });
                }),
            ),
        );
    }
    content
}

/// A text field of the editor bound to `target`, saved on Enter or when focus leaves it.
fn field_input(
    app: &App,
    row_model: &ProviderRow,
    target: FieldTarget,
    label: &str,
    placeholder: &str,
    palette: &Palette,
) -> El {
    let instance = row_model.instance();
    let id = row_model.instance_id.clone();
    let driver = row_model.driver.clone();
    let key = format!("{id}/{}", target.key());
    let secure =
        matches!(target, FieldTarget::Config(field) if field.control == FieldControl::Password);
    let configured = secure && model::config_has_value(&instance, target.key());
    let edit = app
        .settings_ui
        .providers
        .fields
        .get(&key)
        .cloned()
        .unwrap_or_else(|| TextEdit::new(target.saved(&instance)));
    let (edit_id, edit_driver) = (id.clone(), driver.clone());
    let (submit_id, submit_driver) = (id.clone(), driver.clone());
    let mut input = TextInput::new(&edit)
        .placeholder(if configured {
            "Configured"
        } else {
            placeholder
        })
        .label(label.to_owned())
        .width(Some(FIELD_WIDTH))
        .height(metrics::CONTROL_HEIGHT_SM)
        .spellcheck(false)
        .on_edit(move |app: &mut App| app.provider_field(&edit_id, &edit_driver, target))
        .on_submit(move |app: &mut App, _: &mut Tx| {
            app.commit_provider_field(&submit_id, &submit_driver, target);
        });
    if secure {
        input = input.secure();
    }
    let (blur_id, blur_driver) = (id.clone(), driver.clone());
    let mut control = row()
        .key(format!("settings/provider-field/{key}"))
        .gap(8.0)
        .center_y()
        .on_focus_within_change(move |app: &mut App, focused, _: &mut Tx| {
            if !focused {
                app.commit_provider_field(&blur_id, &blur_driver, target);
            }
        })
        .child(input.build(&palette.kit()));
    if configured && let FieldTarget::Config(field) = target {
        let (clear_id, clear_driver) = (id, driver);
        control = control.child(
            icon_xs(
                &format!("settings/provider-field/{key}/clear"),
                &format!("Clear {label}"),
                &icons::X,
                palette.error,
                palette,
            )
            .on_press(move |app: &mut App| {
                let instance = app.provider_instance(&clear_id, &clear_driver);
                let next = model::with_config_value(&instance, field, "");
                app.save_provider_instance(&clear_id, next, Map::new());
            }),
        );
    }
    control
}

/// A runtime field's row (`ProviderSettingsForm`).
fn field_row(
    app: &App,
    row_model: &ProviderRow,
    field: &'static ProviderField,
    palette: &Palette,
) -> El {
    let instance = row_model.instance();
    let label = if row_model.driver == "acpRegistry"
        && field.key == "commandPath"
        && model::config_string(&instance, "source") == "local"
    {
        "Executable"
    } else {
        field.label
    };
    let control = match field.control {
        FieldControl::Select(options) => {
            let current = model::select_value(&instance, field);
            let shown = options
                .iter()
                .find(|(value, _)| *value == current)
                .map_or(current.as_str(), |(_, label)| label);
            field_menu(field.key).map(|menu| {
                controls::trigger(
                    &format!("settings/{menu}"),
                    label,
                    shown,
                    FIELD_WIDTH,
                    app.settings_ui.menu == Some(menu),
                    palette,
                )
                .on_press(move |app: &mut App| app.toggle_settings_menu(menu))
            })
        }
        FieldControl::Text | FieldControl::Password => Some(field_input(
            app,
            row_model,
            FieldTarget::Config(field),
            label,
            field.placeholder,
            palette,
        )),
    };
    let description =
        (!field.description.is_empty()).then(|| described(field.description, palette));
    detail_row(
        format!("settings/provider-detail/field/{}", field.key),
        label,
        description,
        None,
        control,
        palette,
    )
}

/// The Account row (`ProviderAuthenticationSection`): who is signed in, or where to sign in.
fn account_row(live: &ProviderSummary, environment: &str, palette: &Palette) -> El {
    let signed_in = live.auth.status == "authenticated";
    let words = match live.auth.email.as_deref().filter(|_| signed_in) {
        Some(email) => format!("Signed in as {email}"),
        None if signed_in => "Signed in.".to_owned(),
        None if live.setup.is_some_and(|setup| !setup.can_authenticate) => {
            "No in-app sign-in advertised. Follow the provider's docs to finish setup.".to_owned()
        }
        None => format!("Sign in on {environment}."),
    };
    detail_row(
        "settings/provider-detail/setup/account".to_owned(),
        "Account",
        Some(described(words, palette)),
        None,
        None,
        palette,
    )
}

/// Antigravity's Runtime row: whether its runtime is installed, read-only here.
fn antigravity_runtime_row(
    row_model: &ProviderRow,
    live: &ProviderSummary,
    palette: &Palette,
) -> El {
    let custom = !model::config_string(&row_model.instance(), "binaryPath")
        .trim()
        .is_empty();
    let state = if live.installed {
        "Installed."
    } else if custom && row_model.enabled() {
        "The configured Antigravity runtime is unavailable."
    } else if custom {
        "The configured Antigravity runtime has not been checked."
    } else {
        "Not installed."
    };
    let status = custom.then(|| {
        described(
            "Uses the custom binary path below. Installation keeps that path.",
            palette,
        )
    });
    detail_row(
        "settings/provider-detail/setup/runtime".to_owned(),
        "Runtime",
        Some(described("Install and manage Antigravity.", palette)),
        status,
        Some(
            text(state)
                .font(palette.ui(type_::SMALL))
                .color(palette.muted),
        ),
        palette,
    )
}

/// `ProviderSetupSection`: the device that runs Antigravity (and Enable while it is off), then
/// its runtime and account, or a notice that the server is too old to manage it.
fn antigravity_rows(
    app: &App,
    row_model: &ProviderRow,
    live: Option<&ProviderSummary>,
    palette: &Palette,
) -> Vec<El> {
    let (environment, _) = environment(app);
    let enable = (!row_model.enabled()).then(|| {
        let (id, driver) = (row_model.instance_id.clone(), row_model.driver.clone());
        action(
            "settings/provider-detail/setup/enable",
            "Enable Antigravity",
            ButtonLook::Outline,
            palette,
        )
        .on_press(move |app: &mut App| app.set_provider_enabled(&id, &driver, true))
    });
    let device = col()
        .gap(8.0)
        .items_end()
        .child(
            text(environment.clone())
                .font(palette.ui(type_::SMALL))
                .color(palette.muted),
        )
        .children(enable);
    let mut rows = vec![detail_row(
        "settings/provider-detail/setup/environment".to_owned(),
        "Environment",
        Some(described("Device that runs this provider.", palette)),
        None,
        Some(device),
        palette,
    )];
    match live.filter(|live| live.setup.is_some()) {
        None => rows.push(detail_row(
            "settings/provider-detail/setup/update-required".to_owned(),
            "Update required",
            Some(described(
                "Update this environment to manage Antigravity.",
                palette,
            )),
            None,
            None,
            palette,
        )),
        Some(live) => {
            rows.push(antigravity_runtime_row(row_model, live, palette));
            rows.push(account_row(live, &environment, palette));
        }
    }
    rows
}

/// The Setup section's rows, where the web's editor shows them: Antigravity's environment,
/// runtime and account, another provider's account when the app can sign it in, and Grok
/// Build's API key notice.
fn setup_rows(
    app: &App,
    row_model: &ProviderRow,
    live: Option<&ProviderSummary>,
    palette: &Palette,
) -> Vec<El> {
    if row_model.driver == "antigravity" {
        return antigravity_rows(app, row_model, live, palette);
    }
    match live {
        Some(live) if live.setup.is_some_and(|setup| setup.can_authenticate) => {
            vec![account_row(live, &environment(app).0, palette)]
        }
        Some(live) if row_model.driver == "cursor" && live.setup.is_some() => vec![detail_row(
            "settings/provider-detail/setup/grok".to_owned(),
            "Grok Build account",
            Some(described(
                "Using CURSOR_API_KEY. Remove it from this provider's environment to use browser \
                 sign-in.",
                palette,
            )),
            None,
            None,
            palette,
        )],
        _ => Vec::new(),
    }
}

/// What waits for a confirmation in the editor: resetting a default instance or removing another.
fn confirm_strip(row_model: &ProviderRow, palette: &Palette) -> El {
    let name = row_model.name();
    let question = if row_model.is_default {
        let turns_off =
            row_model.enabled() && !model::instance_enabled(&json!({ "driver": row_model.driver }));
        format!(
            "Reset the {name} provider to its defaults? Its saved settings, including any custom binary path, will be removed.{}",
            if turns_off {
                " It will also be turned off."
            } else {
                ""
            }
        )
    } else {
        format!(
            "Remove the {name} provider instance? Its saved settings, including any custom binary path, will be removed."
        )
    };
    let id = row_model.instance_id.clone();
    col()
        .key("settings/provider-detail/confirm")
        .role("alertdialog")
        .label(question.clone())
        .mx(16.0)
        .padding(12.0)
        .gap(10.0)
        .radius(metrics::RADIUS_MD)
        .fill(palette.error.alpha(if palette.dark { 0.1 } else { 0.05 }))
        .border(1.0, palette.error.alpha(0.24))
        .child(described(question, palette).color(palette.foreground))
        .child(
            row()
                .gap(8.0)
                .child(
                    action(
                        "settings/provider-detail/confirm/cancel",
                        "Cancel",
                        ButtonLook::Outline,
                        palette,
                    )
                    .on_press(|app: &mut App| app.settings_ui.providers.confirm_reset = None),
                )
                .child(
                    action(
                        "settings/provider-detail/confirm/accept",
                        if row_model.is_default {
                            "Reset"
                        } else {
                            "Remove"
                        },
                        ButtonLook::Destructive,
                        palette,
                    )
                    .on_press(move |app: &mut App| app.remove_provider_instance(&id)),
                ),
        )
}

/// The editor heading's right side: the badge, version and update, then reset or delete.
fn editor_header_action(
    row_model: &ProviderRow,
    live: Option<&ProviderSummary>,
    palette: &Palette,
) -> El {
    let id = row_model.instance_id.clone();
    let name = row_model.name();
    let known = model::provider_driver(&row_model.driver);
    let version = model::version_label(live.and_then(|live| live.version.as_deref()));
    let confirm = || {
        let target = id.clone();
        move |app: &mut App| {
            app.settings_ui.menu = None;
            app.settings_ui.providers.confirm_reset = Some(target.clone());
        }
    };
    row()
        .gap(6.0)
        .center_y()
        .children(
            known.and_then(|known| known.badge).map(|badge| {
                parts::badge(None, badge, parts::Badge::Tint(palette.warning), palette)
            }),
        )
        .children(version.map(|version| {
            text(version)
                .key("settings/provider-detail/version")
                .font(palette.ui(type_::MONO))
                .color(palette.muted)
        }))
        .children(update_mark(
            "settings/provider-detail/update".to_owned(),
            live,
            palette,
        ))
        .children((row_model.is_default && row_model.is_dirty).then(|| {
            reset_button(
                "settings/provider-detail/reset",
                &format!(
                    "Reset {} provider settings to default",
                    known.map_or(name.as_str(), |known| known.label)
                ),
                palette,
            )
            .help("Reset to default")
            .on_press(confirm())
        }))
        .children((!row_model.is_default).then(|| {
            icon_xs(
                "settings/provider-detail/delete",
                &format!("Delete instance {id}"),
                &icons::TRASH_2,
                palette.error,
                palette,
            )
            .on_press(confirm())
        }))
}

/// Status, Display name and, for a provider whose usage T3 Code reads, Usage access.
fn general_rows(
    app: &App,
    row_model: &ProviderRow,
    live: Option<&ProviderSummary>,
    palette: &Palette,
) -> Vec<El> {
    let id = row_model.instance_id.clone();
    let instance = row_model.instance();
    let name = row_model.name();
    let known = model::provider_driver(&row_model.driver);
    let display_name = detail_row(
        "settings/provider-detail/display-name".to_owned(),
        "Display name",
        None,
        None,
        Some(field_input(
            app,
            row_model,
            FieldTarget::DisplayName,
            "Display name",
            known.map_or("Instance label", |known| known.label),
            palette,
        )),
        palette,
    );
    let mut general = vec![
        detail_row(
            "settings/provider-detail/status".to_owned(),
            "Status",
            None,
            Some(status_content(app, row_model, live, palette)),
            None,
            palette,
        ),
        display_name,
    ];
    if model::reads_usage(&row_model.driver) {
        let allowed = instance.get("usageAccess").and_then(Value::as_str) == Some("allowed");
        let (usage_id, driver) = (id.clone(), row_model.driver.clone());
        general.push(detail_row(
            "settings/provider-detail/usage-access".to_owned(),
            "Usage access",
            Some(described(
                model::usage_access_reads(&row_model.driver),
                palette,
            )),
            None,
            Some(
                toggle_switch(
                    "settings/provider-detail/usage-access/switch",
                    &format!("Usage access for {name}"),
                    allowed,
                    palette,
                )
                .on_press(move |app: &mut App| {
                    let instance = app.provider_instance(&usage_id, &driver);
                    let next = model::with_usage_access(&instance, !allowed);
                    app.save_provider_instance(&usage_id, next, Map::new());
                }),
            ),
            palette,
        ));
    }
    general
}

/// The Runtime section's rows: the driver's fields, or why an unknown driver has none.
fn runtime_rows(app: &App, row_model: &ProviderRow, palette: &Palette) -> Vec<El> {
    let instance = row_model.instance();
    let known = model::provider_driver(&row_model.driver);
    match known {
        Some(known) => model::visible_fields(known, &instance)
            .into_iter()
            .map(|field| field_row(app, row_model, field, palette))
            .collect(),
        None => vec![detail_row(
            "settings/provider-detail/driver".to_owned(),
            "Driver",
            Some(described(
                format!(
                    "This instance uses {}, which is not available in this build. Its configuration is preserved.",
                    row_model.driver
                ),
                palette,
            )),
            None,
            None,
            palette,
        )],
    }
}

/// The Environment section: the instance's variables, by name.
fn environment_section(row_model: &ProviderRow, palette: &Palette) -> El {
    let instance = row_model.instance();
    let variables: Vec<String> = instance
        .get("environment")
        .and_then(Value::as_array)
        .map(|variables| {
            variables
                .iter()
                .filter_map(|variable| variable.get("name").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    detail_section(
        "environment",
        "Environment",
        None,
        None,
        vec![detail_row(
            "settings/provider-detail/variables".to_owned(),
            "Variables",
            Some(described(
                "API keys, base URLs, and other per-instance CLI settings.",
                palette,
            )),
            (!variables.is_empty()).then(|| {
                text(variables.join(", "))
                    .font(palette.ui(type_::MONO))
                    .color(palette.muted)
                    .wrap()
            }),
            None,
            palette,
        )],
        palette,
    )
}

/// The Models section: what the server lists for the instance.
fn models_section(live: Option<&ProviderSummary>, palette: &Palette) -> El {
    let models = live.map_or(&[][..], |live| live.models.as_slice());
    let mut rows = vec![note(
        "Model preferences and custom models are saved on the selected environment and shared across connected devices.",
        palette,
    )];
    rows.extend(models.iter().map(|entry| {
        row()
            .key(format!("settings/provider-detail/model/{}", entry.slug))
            .w_full()
            .px(16.0)
            .py(8.0)
            .gap(12.0)
            .center_y()
            .child(
                text(entry.name.clone())
                    .font(palette.ui(type_::BODY))
                    .color(palette.foreground)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                text(entry.slug.clone())
                    .font(palette.ui(type_::MONO))
                    .color(palette.muted)
                    .truncate()
                    .max_w(220.0),
            )
    }));
    detail_section("models", "Models", None, None, rows, palette)
}

/// The selected instance's editor (`ProviderInstanceCard` with `mode="editor"`).
fn editor(app: &App, row_model: &ProviderRow, palette: &Palette) -> Vec<El> {
    let live = live_of(app, &row_model.instance_id);
    let mut sections = Vec::new();
    if app.settings_ui.providers.confirm_reset.as_deref() == Some(row_model.instance_id.as_str()) {
        sections.push(confirm_strip(row_model, palette));
    }
    sections.push(detail_section(
        "general",
        &row_model.name(),
        Some(row_mark(row_model, live, palette)),
        Some(editor_header_action(row_model, live, palette)),
        general_rows(app, row_model, live, palette),
        palette,
    ));
    let setup = setup_rows(app, row_model, live, palette);
    if !setup.is_empty() {
        sections.push(detail_section("setup", "Setup", None, None, setup, palette));
    }
    let runtime = runtime_rows(app, row_model, palette);
    if !runtime.is_empty() {
        sections.push(detail_section(
            "runtime", "Runtime", None, None, runtime, palette,
        ));
    }
    sections.push(environment_section(row_model, palette));
    if model::provider_driver(&row_model.driver).is_some() {
        sections.push(models_section(live, palette));
    }
    sections
}

/// The instance the editor shows: the one picked, else the list's first.
fn selected_row<'a>(app: &App, rows: &'a [ProviderRow]) -> Option<&'a ProviderRow> {
    app.settings_ui
        .providers
        .selected
        .as_ref()
        .and_then(|id| rows.iter().find(|row| &row.instance_id == id))
        .or_else(|| rows.first())
}

/// The Providers card: the instance list at the left, the selected instance's editor at the
/// right, `height` points tall.
fn providers_card(app: &App, rows: &[ProviderRow], height: f32, palette: &Palette) -> El {
    let selected = selected_row(app, rows);
    let divider = palette.hairline(0.5);
    let list = rows
        .iter()
        .map(|row_model| {
            list_row(
                app,
                row_model,
                selected.is_some_and(|selected| selected.instance_id == row_model.instance_id),
                palette,
            )
        })
        .chain([add_row(palette)])
        .enumerate()
        .map(|(index, row)| {
            if index == 0 {
                row
            } else {
                row.border_sides([1.0, 0.0, 0.0, 0.0], divider)
            }
        });
    let rail = col()
        .key("settings/providers/list")
        .role("list")
        .label("Providers")
        .w(RAIL_WIDTH)
        .h_full()
        .fill(palette.surface_muted.alpha(palette.surface_muted.a * 0.1))
        .corners([metrics::RADIUS_LG, 0.0, 0.0, metrics::RADIUS_LG])
        .border_sides([0.0, 1.0, 0.0, 0.0], palette.hairline(0.6))
        .child(
            col()
                .key("settings/providers/list/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(col().w_full().children(list)),
        );
    let body = match selected {
        Some(row_model) => col()
            .w_full()
            .py(16.0)
            .gap(24.0)
            .children(editor(app, row_model, palette)),
        None => col().w_full().padding(24.0).child(
            text("No providers configured.")
                .font(palette.ui(type_::BODY))
                .color(palette.muted),
        ),
    };
    let detail = col()
        .key("settings/providers/detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(12.0)
        .child(body);
    row()
        .key("settings/providers/card")
        .w_full()
        .h(height)
        .radius(metrics::RADIUS_LG)
        .fill(palette.card.alpha(palette.card.a * 0.4))
        .border(1.0, palette.hairline(0.6))
        .shadow(1.0, 2.0, rune::Color::BLACK.alpha(0.05))
        .child(rail)
        .child(detail)
}

/// The add-source form (`AddUsageLimitSourceDialog`): URL, key and label, then Cancel and Add.
fn source_form(app: &App, form: &SourceForm, palette: &Palette) -> El {
    let http = form.kind == "http";
    let (environment, _) = environment(app);
    let introduction = if http {
        format!("Read quotas from an endpoint on {environment}.")
    } else {
        format!(
            "Show the quota of every Codex, Claude, and Grok account the hub pools, next to the \
             providers on {environment}. The key stays on that server."
        )
    };
    let url = SourceField {
        key: "url",
        label: if http { "Endpoint URL" } else { "Hub URL" },
        placeholder: "https://hub.example.ts.net:8318",
        secure: false,
        pick: |form| &mut form.url,
    };
    let key = SourceField {
        key: "key",
        label: if http {
            "Bearer token (optional)"
        } else {
            "Management key"
        },
        placeholder: "",
        secure: true,
        pick: |form| &mut form.key,
    };
    let label = SourceField {
        key: "label",
        label: "Label (optional)",
        placeholder: "Defaults to the hub's host name",
        secure: false,
        pick: |form| &mut form.label,
    };
    let ready = source_form_ready(form.kind, form.url.text.trim(), form.key.text.trim());
    col()
        .key("settings/usage-source-form")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .child(
            text(if http {
                "Add an HTTP quota source"
            } else {
                "Add a CLIProxyAPI hub"
            })
            .font(palette.ui(type_::BODY_MEDIUM))
            .color(palette.foreground),
        )
        .child(described(introduction, palette))
        .child(source_field(&url, &form.url, palette))
        .child(source_field(&key, &form.key, palette))
        .child(source_field(&label, &form.label, palette))
        .child(source_form_actions(http, ready, palette))
}

/// One field of the add-source form.
struct SourceField {
    key: &'static str,
    label: &'static str,
    placeholder: &'static str,
    secure: bool,
    pick: fn(&mut SourceForm) -> &mut TextEdit,
}

/// A labelled field of the add-source form; Enter adds the source.
fn source_field(field: &SourceField, edit: &TextEdit, palette: &Palette) -> El {
    let pick = field.pick;
    let mut input = TextInput::new(edit)
        .placeholder(field.placeholder)
        .label(field.label)
        .width(None)
        .height(metrics::CONTROL_HEIGHT_SM)
        .spellcheck(false)
        .on_edit(move |app: &mut App| {
            pick(
                app.settings_ui
                    .providers
                    .source_form
                    .get_or_insert_with(SourceForm::default),
            )
        })
        .on_submit(|app: &mut App, _: &mut Tx| app.submit_usage_source());
    if field.secure {
        input = input.secure();
    }
    col()
        .key(format!("settings/usage-source-form/{}", field.key))
        .w_full()
        .gap(6.0)
        .child(
            text(field.label)
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(palette.foreground),
        )
        .child(input.build(&palette.kit()))
}

/// Cancel, and Add once the form can save.
fn source_form_actions(http: bool, ready: bool, palette: &Palette) -> El {
    let add = action(
        "settings/usage-source-form/add",
        if http { "Add source" } else { "Add hub" },
        ButtonLook::Primary,
        palette,
    );
    let add = if ready {
        add.on_press(|app: &mut App| app.submit_usage_source())
    } else {
        add.disabled(true).opacity(0.5)
    };
    row()
        .w_full()
        .gap(8.0)
        .child(el().grow(1.0))
        .child(
            action(
                "settings/usage-source-form/cancel",
                "Cancel",
                ButtonLook::Outline,
                palette,
            )
            .on_press(|app: &mut App| app.settings_ui.providers.source_form = None),
        )
        .child(add)
}

/// Usage providers (`UsageProviderSettings`): the hubs and HTTP sources, each removable, and the
/// buttons that add them.
fn usage_providers(app: &App, palette: &Palette) -> El {
    let sources = model::usage_source_rows(&app.usage_sources());
    let open = |kind: &'static str| {
        move |app: &mut App| {
            app.settings_ui.providers.source_form = Some(SourceForm {
                kind,
                ..SourceForm::default()
            });
        }
    };
    let actions = row()
        .gap(8.0)
        .child(
            outline_xs(
                "settings/usage-providers/add-hub",
                "Add hub",
                &icons::PLUS,
                palette,
            )
            .on_press(open("cliproxy")),
        )
        .child(
            outline_xs(
                "settings/usage-providers/add-http",
                "Add HTTP source",
                &icons::PLUS,
                palette,
            )
            .on_press(open("http")),
        );
    let mut rows: Vec<El> = if sources.is_empty() {
        vec![detail_row(
            "settings/row/usage-providers-empty".to_owned(),
            "No usage sources configured.",
            None,
            None,
            None,
            palette,
        )]
    } else {
        sources
            .iter()
            .map(|source| usage_source_row(app, source, palette))
            .collect()
    };
    if let Some(form) = &app.settings_ui.providers.source_form {
        rows.push(source_form(app, form, palette));
    }
    col()
        .key("settings/row/usage-providers")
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
                    text("Usage providers")
                        .font(palette.ui(type_::HEADING))
                        .color(palette.foreground)
                        .grow(1.0),
                )
                .child(actions),
        )
        .child(group(rows, palette))
}

/// A usage source's row: its kind and URL, and Remove, which asks first (`AlertDialog`).
fn usage_source_row(app: &App, source: &model::UsageSourceRow, palette: &Palette) -> El {
    let confirming =
        app.settings_ui.providers.confirm_source.as_deref() == Some(source.id.as_str());
    let id = source.id.clone();
    let control = if confirming {
        row()
            .gap(8.0)
            .child(
                action(
                    &format!("settings/usage-source/{id}/cancel"),
                    "Cancel",
                    ButtonLook::Outline,
                    palette,
                )
                .on_press(|app: &mut App| app.settings_ui.providers.confirm_source = None),
            )
            .child(
                action(
                    &format!("settings/usage-source/{id}/remove"),
                    "Remove",
                    ButtonLook::Destructive,
                    palette,
                )
                .on_press(move |app: &mut App| app.set_usage_source(&id, None)),
            )
    } else {
        let target = id.clone();
        row().child(
            action(
                &format!("settings/usage-source/{id}/ask"),
                "Remove",
                ButtonLook::Ghost,
                palette,
            )
            .on_press(move |app: &mut App| {
                app.settings_ui.providers.confirm_source = Some(target.clone());
            }),
        )
    };
    let description = if confirming {
        format!(
            "Remove {}? The saved connection and its credentials are removed from this \
             environment.",
            source.title
        )
    } else {
        source.detail.clone()
    };
    detail_row(
        format!("settings/usage-source/{}", source.id),
        &source.title,
        Some(described(description, palette)),
        None,
        Some(control),
        palette,
    )
}

/// Settings → Providers for a window `window` points large.
pub fn providers(app: &App, palette: &Palette, window: (f32, f32)) -> El {
    let ready = app.store.read(|state| state.config().is_some());
    if !ready {
        return page(vec![
            scope_sentence(app, palette),
            server_pending(app, palette),
        ]);
    }
    let rows = model::provider_rows(&app.provider_instances(), &app.vm.settings.providers);
    let height = (window.1 - CARD_WINDOW_INSET).clamp(CARD_MIN, CARD_MAX);
    page(vec![
        scope_sentence(app, palette),
        col()
            .key("settings/row/providers")
            .w_full()
            .gap(10.0)
            .child(providers_header(app, palette))
            .child(providers_card(app, &rows, height, palette)),
        usage_providers(app, palette),
        controls::section("Advanced", None, advanced::body(app, palette), palette)
            .key("settings/row/providers-advanced"),
    ])
}

/// The menu `id` opens on this page, if it is one of its own.
pub fn menu(app: &App, id: &'static str, palette: &Palette) -> Option<El> {
    Some(match id {
        SCOPE_PROJECT_MENU => project_scope_menu(app, palette),
        SCOPE_ENVIRONMENT_MENU => {
            let (environment, _) = environment(app);
            let spanning = spans_environments(app);
            let pinned = !spanning || app.settings_ui.providers.scope_environment;
            let pick = |pin: bool| {
                move |app: &mut App| {
                    app.settings_ui.providers.scope_environment = pin;
                    app.settings_ui.menu = None;
                }
            };
            let mut items = Vec::new();
            if spanning {
                items.push(
                    menu_item(
                        "settings/scope-environment/all".to_owned(),
                        super::live::ALL_ENVIRONMENTS,
                        !pinned,
                        palette,
                    )
                    .on_press(pick(false)),
                );
            }
            items.push(
                menu_item(
                    "settings/scope-environment/current".to_owned(),
                    &environment,
                    pinned,
                    palette,
                )
                .on_press(pick(true)),
            );
            menu_aligned(id, 288.0, items, Align::Start, palette)
        }
        ADD_PROVIDER_MENU | ADD_PROVIDER_ROW_MENU => {
            let items = model::PROVIDER_DRIVERS
                .iter()
                .filter(|known| known.driver != "acpRegistry")
                .map(|known| {
                    let driver = known.driver;
                    menu_item(
                        format!("settings/{id}/{driver}"),
                        known.label,
                        false,
                        palette,
                    )
                    .on_press(move |app: &mut App| app.add_provider_instance(driver))
                })
                .collect();
            menu_aligned(id, 224.0, items, Align::Start, palette)
        }
        _ => return field_select_menu(app, id, palette),
    })
}

/// The project scope's menu: All projects, then each project.
fn project_scope_menu(app: &App, palette: &Palette) -> El {
    let current = app.settings_ui.providers.scope_project.clone();
    let projects = app.store.read(|state| {
        state
            .projects()
            .iter()
            .map(|project| (project.id.to_string(), project.title.to_string()))
            .collect::<Vec<_>>()
    });
    let mut items = vec![
        menu_item(
            "settings/scope-project/all".to_owned(),
            "All projects",
            current.is_none(),
            palette,
        )
        .on_press(|app: &mut App| {
            app.settings_ui.providers.scope_project = None;
            app.settings_ui.menu = None;
        }),
    ];
    if !projects.is_empty() {
        items.push(parts::hairline(palette).my(4.0));
    }
    items.extend(projects.into_iter().map(|(project, title)| {
        let selected = current.as_deref() == Some(project.as_str());
        menu_item(
            format!("settings/scope-project/{project}"),
            &title,
            selected,
            palette,
        )
        .on_press(move |app: &mut App| {
            app.settings_ui.providers.scope_project = Some(project.clone());
            app.settings_ui.menu = None;
        })
    }));
    menu_aligned(SCOPE_PROJECT_MENU, 288.0, items, Align::Start, palette)
}

/// The menu of a dropdown runtime field `id` of the selected instance: picking saves it.
fn field_select_menu(app: &App, id: &'static str, palette: &Palette) -> Option<El> {
    let field = model::PROVIDER_DRIVERS
        .iter()
        .flat_map(|known| known.fields)
        .find(|field| field_menu(field.key) == Some(id))?;
    let FieldControl::Select(options) = field.control else {
        return None;
    };
    let rows = model::provider_rows(&app.provider_instances(), &app.vm.settings.providers);
    let selected = selected_row(app, &rows)?;
    let current = model::select_value(&selected.instance(), field);
    let items = options
        .iter()
        .map(|&(value, label)| {
            let (instance_id, driver) = (selected.instance_id.clone(), selected.driver.clone());
            menu_item(
                format!("settings/{id}/{value}"),
                label,
                value == current,
                palette,
            )
            .on_press(move |app: &mut App| {
                let instance = app.provider_instance(&instance_id, &driver);
                let next = model::with_config_value(&instance, field, value);
                if next == instance {
                    app.settings_ui.menu = None;
                } else {
                    app.save_provider_instance(&instance_id, next, Map::new());
                }
            })
        })
        .collect();
    Some(menu_aligned(id, FIELD_WIDTH, items, Align::End, palette))
}

mod advanced;
#[cfg(test)]
pub(crate) mod tests;
