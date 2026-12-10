//! Settings → Secrets (`SecretsSettingsPanel`): the connected environment's secret providers,
//! each a name over its kind and a blurred account a press reveals, with Edit and Remove, and
//! `Add provider` for a 1Password account (`SecretProviderDialog`). Shown only while the server
//! enables secret providers; values themselves never reach this client.

use std::collections::HashSet;

use rune::{Cursor, El, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::TextInput;
use t3_client_runtime::secrets::{
    self, DraftIssues, DraftTarget, SecretProviderDraft, SecretProviderRow, provider_from_draft,
    redacted_placeholder,
};
use t3_client_runtime::store::ConnectionStatus;

use super::controls::{action, group, icon_action, note, row_with, section};
use crate::app::{App, UiCommand};
use crate::icons;
use crate::motion;
use crate::theme::{Palette, metrics, type_};
use crate::view::overlays::DIALOG_TITLE;
use crate::view::{ButtonLook, button, glyph};

/// The Add / Edit dialog's fields.
#[derive(Debug, Clone)]
pub struct SecretDialog {
    /// Whether it adds a provider or edits one.
    pub target: DraftTarget,
    /// `Name`.
    pub name: TextEdit,
    /// `Account`.
    pub account: TextEdit,
    /// Whether Save was pressed, after which the fields say what blocks it.
    pub submitted: bool,
}

/// Settings → Secrets' own state.
#[derive(Debug, Clone, Default)]
pub struct SecretsUi {
    /// The open Add / Edit dialog.
    pub dialog: Option<SecretDialog>,
    /// The provider Remove asks about: its id and name.
    pub removing: Option<(String, String)>,
    /// The providers whose account shows unblurred.
    pub revealed: HashSet<String>,
}

fn providers(app: &App) -> (Vec<SecretProviderRow>, Option<bool>, String) {
    app.store.read(|state| {
        state.config().map_or_else(
            || (Vec::new(), None, String::new()),
            |config| {
                (
                    secrets::providers(&config.settings),
                    Some(secrets::settings_supported(config)),
                    config.environment.label.to_string(),
                )
            },
        )
    })
}

fn draft(dialog: &SecretDialog) -> SecretProviderDraft {
    SecretProviderDraft {
        name: dialog.name.text.clone(),
        account: dialog.account.text.clone(),
    }
}

fn existing_ids(app: &App) -> Vec<String> {
    providers(app).0.into_iter().map(|row| row.id).collect()
}

/// What the dialog's draft saves, or what blocks it.
fn checked(app: &App) -> Option<Result<(String, serde_json::Value), DraftIssues>> {
    let dialog = app.settings_ui.secrets.dialog.as_ref()?;
    Some(provider_from_draft(
        &draft(dialog),
        &existing_ids(app),
        &dialog.target,
    ))
}

/// Writes `patch` with `server.updateSettings`, shown at once.
fn save_patch(app: &mut App, patch: serde_json::Map<String, serde_json::Value>) {
    app.store
        .update(|state| state.merge_config_settings(&patch));
    app.send(UiCommand::SaveSettings {
        patch,
        provider_instance: None,
    });
}

/// Opens the dialog to add a provider, or to edit `row`.
pub fn open_dialog(app: &mut App, row: Option<&SecretProviderRow>) {
    app.settings_ui.secrets.dialog = Some(match row {
        None => SecretDialog {
            target: DraftTarget::Add,
            name: TextEdit::default(),
            account: TextEdit::default(),
            submitted: false,
        },
        Some(row) => SecretDialog {
            target: DraftTarget::Edit(row.id.clone()),
            name: TextEdit::new(&row.label),
            account: TextEdit::new(row.account.as_deref().unwrap_or_default()),
            submitted: false,
        },
    });
}

/// Saves the dialog's provider, or marks it submitted so its fields say what blocks it.
pub fn save_dialog(app: &mut App) {
    match checked(app) {
        Some(Ok((id, provider))) => {
            app.settings_ui.secrets.dialog = None;
            save_patch(app, secrets::patch(&id, Some(provider)));
        }
        Some(Err(_)) => {
            if let Some(dialog) = app.settings_ui.secrets.dialog.as_mut() {
                dialog.submitted = true;
            }
        }
        None => {}
    }
}

/// Removes the provider Remove asked about (`secretProviders: { [id]: null }`).
pub fn confirm_remove(app: &mut App) {
    if let Some((id, _)) = app.settings_ui.secrets.removing.take() {
        app.settings_ui.secrets.revealed.remove(&id);
        save_patch(app, secrets::patch(&id, None));
    }
}

/// `RedactedSensitiveText`: the account blurred into look-alike characters until pressed.
fn account(row: &SecretProviderRow, value: &str, revealed: bool, palette: &Palette) -> El {
    let id = row.id.clone();
    text(if revealed {
        value.to_owned()
    } else {
        redacted_placeholder(value)
    })
    .key(format!("settings/secrets/{}/account", row.id))
    .role("button")
    .label("Toggle account visibility")
    .help(if revealed {
        "Click to hide account"
    } else {
        "Click to reveal account"
    })
    .font(TextStyleMono::SMALL)
    .color(palette.muted)
    .truncate()
    .shrink()
    .cursor(Cursor::Pointer)
    .opacity(if revealed { 1.0 } else { 0.7 })
    .on_press(move |app: &mut App| {
        let revealed = &mut app.settings_ui.secrets.revealed;
        if !revealed.remove(&id) {
            revealed.insert(id.clone());
        }
    })
}

/// The type the account reads in (`font-mono text-2xs`).
struct TextStyleMono;

impl TextStyleMono {
    const SMALL: rune::tok::TextStyle = rune::tok::TextStyle::new(11.0, 400.0).lh(16.0).mono();
}

/// One provider's row: its mark and name, `1Password · <account>`, then Edit and Remove.
fn provider_row(app: &App, provider: &SecretProviderRow, palette: &Palette) -> El {
    let supported = provider.account.is_some();
    let revealed = app.settings_ui.secrets.revealed.contains(&provider.id);
    let detail = match &provider.account {
        Some(value) => row()
            .gap(4.0)
            .center_y()
            .min_w(0.0)
            .child(
                text("1Password ·")
                    .font(palette.ui(type_::SMALL))
                    .color(palette.muted),
            )
            .child(account(provider, value, revealed, palette)),
        None => text(format!("Unsupported provider ({})", provider.kind))
            .font(palette.ui(type_::SMALL))
            .color(palette.muted),
    };
    let mut controls = row().gap(4.0).center_y();
    if supported {
        let edited = provider.clone();
        controls = controls.child(
            action(
                &format!("settings/secrets/{}/edit", provider.id),
                "Edit",
                ButtonLook::Ghost,
                palette,
            )
            .on_press(move |app: &mut App| open_dialog(app, Some(&edited))),
        );
    }
    let (id, label) = (provider.id.clone(), provider.label.clone());
    controls = controls.child(
        action(
            &format!("settings/secrets/{}/remove", provider.id),
            "Remove",
            ButtonLook::Ghost,
            palette,
        )
        .on_press(move |app: &mut App| {
            app.settings_ui.secrets.removing = Some((id.clone(), label.clone()));
        }),
    );
    row()
        .key(format!("settings/secrets/{}", provider.id))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(32.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .min_w(0.0)
                        .child(glyph(
                            &icons::KEY_ROUND,
                            18.0,
                            palette.foreground.alpha(0.8),
                        ))
                        .child(
                            text(provider.label.clone())
                                .font(palette.ui(type_::BODY_MEDIUM))
                                .color(palette.foreground)
                                .wrap_anywhere()
                                .min_w(0.0),
                        ),
                )
                .child(detail),
        )
        .child(controls)
}

/// The page.
pub fn page_body(app: &App, palette: &Palette) -> El {
    let (rows, supported, environment) = providers(app);
    let connected = app.vm.connection == ConnectionStatus::Live;
    let anchored = |body: El| {
        col()
            .key("settings/row/secret-providers")
            .w_full()
            .child(body)
    };
    if connected && supported == Some(false) {
        return anchored(section(
            "Secret providers",
            None,
            group(
                vec![note(
                    format!("Update the server on {environment} to manage its secret providers."),
                    palette,
                )],
                palette,
            ),
            palette,
        ));
    }
    if !connected || supported.is_none() {
        return anchored(section(
            "Secret providers",
            None,
            group(
                vec![note(
                    "Connect an environment to manage the secret providers its provider \
                     variables read from.",
                    palette,
                )],
                palette,
            ),
            palette,
        ));
    }
    let add = icon_action(
        "settings/secrets/add",
        "Add provider",
        &icons::PLUS,
        ButtonLook::Outline,
        palette,
    )
    .on_press(|app: &mut App| open_dialog(app, None));
    let body = if rows.is_empty() {
        group(
            vec![row_with(
                "settings/secrets/empty".to_owned(),
                "No secret providers configured.",
                "Add a 1Password account, then pick it as the source of a provider variable.",
                None,
                palette,
            )],
            palette,
        )
    } else {
        group(
            rows.iter()
                .map(|row| provider_row(app, row, palette))
                .collect(),
            palette,
        )
    };
    anchored(section("Secret providers", Some(add), body, palette))
}

/// Settings → Secrets.
pub fn page(app: &App, palette: &Palette) -> El {
    super::controls::page(vec![page_body(app, palette)])
}

/// A dialog in its own layer over the settings dialog.
fn dialog_layers(key: &str, panel: El, width: f32, height: f32, palette: &Palette) -> Vec<El> {
    let dialog = palette
        .dialog(
            panel
                .w_full()
                .max_w(width)
                .max_h((height - 32.0).max(0.0))
                .clip_rounded(metrics::RADIUS_DIALOG),
        )
        .modal(true, |app: &mut App| {
            app.settings_ui.secrets.dialog = None;
            app.settings_ui.secrets.removing = None;
        });
    vec![
        motion::dialog_backdrop(palette.backdrop(&format!("{key}/scrim"))),
        motion::dialog_surface(
            col()
                .key(format!("{key}/layer"))
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .padding(16.0)
                .child(dialog),
        ),
    ]
}

fn field_error(key: &str, words: Option<&String>, palette: &Palette) -> Option<El> {
    words.map(|words| {
        text(words.clone())
            .key(key.to_owned())
            .role("alert")
            .font(type_::SMALL)
            .color(palette.error)
            .wrap()
    })
}

/// The dialog's two fields with what blocks each, and the account's help line.
fn dialog_fields(dialog: &SecretDialog, issues: &DraftIssues, palette: &Palette) -> El {
    let kit = palette.kit();
    let name = TextInput::new(&dialog.name)
        .placeholder("Personal")
        .label("Name")
        .autofocus()
        .width(None)
        .invalid(issues.name.is_some())
        .on_edit(|app: &mut App| {
            &mut app
                .settings_ui
                .secrets
                .dialog
                .get_or_insert_with(|| SecretDialog {
                    target: DraftTarget::Add,
                    name: TextEdit::default(),
                    account: TextEdit::default(),
                    submitted: false,
                })
                .name
        })
        .on_submit(|app: &mut App, _: &mut Tx| save_dialog(app))
        .build(&kit);
    let account = TextInput::new(&dialog.account)
        .placeholder("my.1password.com")
        .label("Account")
        .width(None)
        .invalid(issues.account.is_some())
        .on_edit(|app: &mut App| {
            &mut app
                .settings_ui
                .secrets
                .dialog
                .get_or_insert_with(|| SecretDialog {
                    target: DraftTarget::Add,
                    name: TextEdit::default(),
                    account: TextEdit::default(),
                    submitted: false,
                })
                .account
        })
        .on_submit(|app: &mut App, _: &mut Tx| save_dialog(app))
        .build(&kit);
    let label = |words: &str| {
        text(words.to_owned())
            .font(type_::BODY_MEDIUM)
            .color(palette.foreground)
    };
    col()
        .w_full()
        .px(24.0)
        .py(4.0)
        .gap(16.0)
        .scroll(ScrollSpec::default())
        .shrink()
        .min_h(0.0)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(label("Name"))
                .child(
                    el().key("settings/secrets/dialog/name")
                        .w_full()
                        .child(name),
                )
                .children(field_error(
                    "settings/secrets/dialog/name-error",
                    issues.name.as_ref(),
                    palette,
                )),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(label("Account"))
                .child(
                    el().key("settings/secrets/dialog/account")
                        .w_full()
                        .child(account),
                )
                .children(field_error(
                    "settings/secrets/dialog/account-error",
                    issues.account.as_ref(),
                    palette,
                ))
                .child(
                    text(
                        "The account shorthand, sign-in address without https://, or ID that op \
                         account list shows.",
                    )
                    .font(type_::SMALL)
                    .color(palette.muted)
                    .wrap(),
                ),
        )
}

/// `SecretProviderDialog`.
fn provider_dialog(app: &App, dialog: &SecretDialog, palette: &Palette, height: f32) -> Vec<El> {
    let issues = match checked(app) {
        Some(Err(issues)) if dialog.submitted => issues,
        _ => DraftIssues::default(),
    };
    let environment = providers(app).2;
    let title = match &dialog.target {
        DraftTarget::Add => "Add a 1Password provider".to_owned(),
        DraftTarget::Edit(_) => format!("Edit {}", dialog.name.text.trim()),
    };
    let blocked = dialog.submitted && matches!(checked(app), Some(Err(_)));
    let mut save = button(
        "settings/secrets/dialog/save",
        match dialog.target {
            DraftTarget::Add => "Add provider",
            DraftTarget::Edit(_) => "Save changes",
        },
        ButtonLook::Primary,
        palette,
    );
    save = if blocked {
        save.disabled(true).opacity(0.64)
    } else {
        save.cursor(Cursor::Pointer).on_press(save_dialog)
    };
    let panel = col()
        .key("settings/secrets/dialog")
        .role("dialog")
        .label(title.clone())
        .child(
            col()
                .w_full()
                .px(24.0)
                .pt(24.0)
                .pb(12.0)
                .gap(6.0)
                .child(
                    text(title)
                        .key("settings/secrets/dialog/title")
                        .font(DIALOG_TITLE)
                        .color(palette.foreground)
                        .wrap_anywhere(),
                )
                .child(
                    text(format!(
                        "Provider variables on {environment} can read values from it by name. \
                         Values are read with the op CLI on that server when a provider starts."
                    ))
                    .font(type_::BODY)
                    .color(palette.muted)
                    .wrap(),
                ),
        )
        .child(dialog_fields(dialog, &issues, palette))
        .child(
            row()
                .w_full()
                .px(24.0)
                .pt(12.0)
                .pb(24.0)
                .gap(8.0)
                .justify_end()
                .child(
                    action(
                        "settings/secrets/dialog/cancel",
                        "Cancel",
                        ButtonLook::Outline,
                        palette,
                    )
                    .on_press(|app: &mut App| app.settings_ui.secrets.dialog = None),
                )
                .child(save),
        );
    dialog_layers("settings/secrets/dialog", panel, 448.0, height, palette)
}

/// Remove's confirmation: what reads from the provider, which will be unset.
fn remove_dialog(app: &App, id: &str, name: &str, palette: &Palette, height: f32) -> Vec<El> {
    let uses = app.store.read(|state| {
        state
            .config()
            .map(|config| secrets::uses(&config.settings, id))
            .unwrap_or_default()
    });
    let mut body = col().w_full().px(24.0).pt(24.0).pb(12.0).gap(8.0).child(
        text(format!("Remove {name}?"))
            .key("settings/secrets/remove/title")
            .font(DIALOG_TITLE)
            .color(palette.foreground)
            .wrap_anywhere(),
    );
    if uses.is_empty() {
        body = body.child(
            text(format!(
                "Nothing reads from {name}. The secrets themselves are untouched."
            ))
            .font(type_::BODY)
            .color(palette.muted)
            .wrap(),
        );
    } else {
        body = body
            .child(
                text(format!(
                    "These read from {name} and will be unset. The secrets themselves are \
                     untouched."
                ))
                .font(type_::BODY)
                .color(palette.muted)
                .wrap(),
            )
            .children(uses.into_iter().map(|used| {
                text(format!("• {used}"))
                    .font(type_::BODY)
                    .color(palette.foreground)
                    .wrap_anywhere()
            }));
    }
    let panel = col()
        .key("settings/secrets/remove")
        .role("alertdialog")
        .label(format!("Remove {name}?"))
        .child(body)
        .child(
            row()
                .w_full()
                .px(24.0)
                .pt(12.0)
                .pb(24.0)
                .gap(8.0)
                .justify_end()
                .child(
                    action(
                        "settings/secrets/remove/cancel",
                        "Cancel",
                        ButtonLook::Outline,
                        palette,
                    )
                    .on_press(|app: &mut App| app.settings_ui.secrets.removing = None),
                )
                .child(
                    action(
                        "settings/secrets/remove/confirm",
                        "Remove provider",
                        ButtonLook::Destructive,
                        palette,
                    )
                    .on_press(confirm_remove),
                ),
        );
    dialog_layers("settings/secrets/remove", panel, 448.0, height, palette)
}

/// The page's open dialog, if any, over the settings dialog.
pub fn dialogs(app: &App, palette: &Palette, height: f32) -> Vec<El> {
    let ui = &app.settings_ui.secrets;
    if let Some(dialog) = &ui.dialog {
        return provider_dialog(app, dialog, palette, height);
    }
    if let Some((id, name)) = &ui.removing {
        return remove_dialog(app, id, name, palette, height);
    }
    Vec::new()
}
