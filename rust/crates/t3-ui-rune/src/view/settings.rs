//! The settings dialog: appearance (this window's own), and the server settings it can edit
//! safely, validated before `server.updateSettings`, with the configured providers.

use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::TextInput;
use t3_client_runtime::commands::RuntimeMode;
use t3_client_runtime::settings::{SettingsDraft, SettingsField, StreamingMode};
use t3_client_runtime::store::SettingsSave;

use crate::app::{App, Panel, ThemeChoice};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::{ButtonLook, button, glyph, icon_button};

fn segmented<T: Copy + PartialEq + 'static>(
    key: &str,
    options: &[(T, &str)],
    current: T,
    pick: fn(&mut App, T),
    palette: &Palette,
) -> El {
    let mut track = row()
        .key(key.to_owned())
        .role("radiogroup")
        .h(32.0)
        .padding(3.0)
        .gap(2.0)
        .radius(9.0)
        .fill(
            palette
                .foreground
                .alpha(if palette.dark { 0.06 } else { 0.05 }),
        );
    for (value, label) in options {
        let value = *value;
        let selected = value == current;
        let mut segment = row()
            .key(format!("{key}/{label}"))
            .role("radio")
            .checked(selected)
            .label((*label).to_owned())
            .h_full()
            .px(12.0)
            .center()
            .radius(7.0)
            .on_press(move |app: &mut App| pick(app, value))
            .child(
                text((*label).to_owned())
                    .font(type_::SMALL_MEDIUM)
                    .color(if selected {
                        palette.foreground
                    } else {
                        palette.muted
                    }),
            );
        segment = if selected {
            segment
                .fill(if palette.dark {
                    palette.input
                } else {
                    palette.card
                })
                .shadow(1.0, 2.0, rune::Color::BLACK.alpha(0.08))
        } else {
            segment.hover(palette.foreground.alpha(0.04))
        };
        track = track.child(segment);
    }
    track
}

fn switch(key: &str, on: bool, flip: fn(&mut SettingsDraft), palette: &Palette) -> El {
    let knob = el()
        .size(16.0, 16.0)
        .radius(8.0)
        .fill(rune::Color::WHITE)
        .shadow(1.0, 2.0, rune::Color::BLACK.alpha(0.2));
    let mut track = row()
        .key(key.to_owned())
        .role("switch")
        .checked(on)
        .size(36.0, 20.0)
        .padding(2.0)
        .radius(10.0)
        .center_y()
        .fill(if on { palette.primary } else { palette.input })
        .on_press(move |app: &mut App| app.edit_settings(flip));
    track = if on {
        track.justify_end().child(knob)
    } else {
        track.child(knob)
    };
    track
}

fn setting(title: &str, detail: &str, control: El, palette: &Palette) -> El {
    row()
        .w_full()
        .py(12.0)
        .gap(16.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title.to_owned())
                        .font(type_::BODY_MEDIUM)
                        .color(palette.foreground),
                )
                .child(
                    text(detail.to_owned())
                        .font(type_::SMALL)
                        .color(palette.muted)
                        .wrap(),
                ),
        )
        .child(control)
}

fn group(title: &str, palette: &Palette) -> El {
    text(title.to_owned())
        .font(type_::LABEL)
        .color(palette.muted)
        .pt(18.0)
        .pb(2.0)
}

fn providers(app: &App, palette: &Palette) -> El {
    let mut list = col().w_full().gap(6.0).pt(8.0);
    if app.vm.settings.providers.is_empty() {
        list = list.child(
            text("No providers are configured.")
                .font(type_::SMALL)
                .color(palette.muted),
        );
    }
    for provider in &app.vm.settings.providers {
        let ready = provider.status == "ready";
        list = list.child(
            row()
                .key(format!("settings/provider/{}", provider.instance_id))
                .w_full()
                .h(44.0)
                .px(12.0)
                .gap(10.0)
                .center_y()
                .radius(metrics::RADIUS_MD)
                .border(1.0, palette.border)
                .child(glyph(&icons::REPLAY, 15.0, palette.warning))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(provider.display_name.clone())
                                .font(type_::BODY_MEDIUM)
                                .color(palette.foreground)
                                .truncate(),
                        )
                        .child(
                            text(format!(
                                "{} · {} model{}",
                                provider.instance_id,
                                provider.models.len(),
                                if provider.models.len() == 1 { "" } else { "s" }
                            ))
                            .font(type_::SMALL)
                            .color(palette.secondary)
                            .truncate(),
                        ),
                )
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .px(8.0)
                        .h(22.0)
                        .radius(11.0)
                        .fill(if ready {
                            palette.success.alpha(0.12)
                        } else {
                            palette.warning.alpha(0.12)
                        })
                        .child(el().size(6.0, 6.0).radius(3.0).fill(if ready {
                            palette.success
                        } else {
                            palette.warning
                        }))
                        .child(
                            text(if provider.enabled {
                                provider.status.clone()
                            } else {
                                "disabled".to_owned()
                            })
                            .font(type_::SMALL_MEDIUM)
                            .color(if ready {
                                palette.success
                            } else {
                                palette.warning
                            }),
                        ),
                ),
        );
    }
    list
}

fn footer(app: &App, palette: &Palette) -> El {
    let (words, ink) = if app.settings_errors.is_empty() {
        match &app.vm.settings.save {
            SettingsSave::Idle => (String::new(), palette.muted),
            SettingsSave::Saving => ("Saving…".to_owned(), palette.muted),
            SettingsSave::Saved => ("Saved to the server.".to_owned(), palette.success),
            SettingsSave::Failed(reason) => (format!("Not saved: {reason}"), palette.error),
        }
    } else {
        (
            "Fix the highlighted field to save.".to_owned(),
            palette.error,
        )
    };
    let mut save = button(
        "settings/save",
        "Save changes",
        ButtonLook::Primary,
        palette,
    );
    save = if app.settings_errors.is_empty() && app.settings_draft.is_some() {
        save.on_press(App::save_settings)
    } else {
        save.disabled(true).opacity(0.5)
    };
    row()
        .key("settings/footer")
        .w_full()
        .h(56.0)
        .px(20.0)
        .gap(8.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.border)
        .child(
            text(words)
                .key("settings/status")
                .role("status")
                .font(type_::SMALL)
                .color(ink)
                .truncate()
                .grow(1.0)
                .shrink(),
        )
        .child(
            button("settings/cancel", "Close", ButtonLook::Ghost, palette)
                .on_press(App::close_overlay),
        )
        .child(save)
}

fn directory(app: &App, palette: &Palette) -> El {
    let kit = palette.kit();
    let error = app
        .settings_errors
        .iter()
        .find(|error| error.field == SettingsField::WorktreesDirectory);
    let input = TextInput::new(&app.settings_directory)
        .placeholder("Default (inside the server's state folder)")
        .label("Worktrees directory")
        .width(None)
        .invalid(error.is_some())
        .on_edit(|app: &mut App| &mut app.settings_directory)
        .on_change(|app: &mut App, _: &mut Tx| app.edit_settings(|_| {}))
        .build(&kit);
    let mut block = col()
        .w_full()
        .gap(6.0)
        .py(12.0)
        .child(
            text("Worktrees directory")
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        )
        .child(
            text("Where new thread worktrees are created on the server. Use an absolute path.")
                .font(type_::SMALL)
                .color(palette.muted)
                .wrap(),
        )
        .child(el().key("settings/worktrees").w_full().child(input));
    if let Some(error) = error {
        block = block.child(
            text(error.message.clone())
                .key("settings/worktrees-error")
                .role("alert")
                .font(type_::SMALL)
                .color(palette.error),
        );
    }
    block
}

/// The appearance group: local to this window, so it shows without a server too.
fn appearance(app: &App, palette: &Palette) -> El {
    let open = |key: &str, panel: Panel| {
        button(key, "Open", ButtonLook::Outline, palette)
            .on_press(move |app: &mut App| app.open_panel(panel))
    };
    col()
        .w_full()
        .child(group("Appearance", palette))
        .child(setting(
            "Theme",
            "How this window looks. Kept on this device.",
            segmented(
                "settings/theme",
                &ThemeChoice::ALL.map(|choice| (choice, choice.label())),
                app.theme,
                |app, choice| app.theme = choice,
                palette,
            ),
            palette,
        ))
        .child(group("Tools and connections", palette))
        .child(setting(
            "MCP servers",
            "The tools agents can call, and whether each is on.",
            open("settings/open-mcp", Panel::Mcp),
            palette,
        ))
        .child(setting(
            "Keyboard shortcuts",
            "Every command's chord, with conflicts called out.",
            open("settings/open-keybindings", Panel::Keybindings),
            palette,
        ))
        .child(setting(
            "Environments",
            "This computer's server, or pair with another one.",
            open("settings/open-environments", Panel::Environments),
            palette,
        ))
}

fn appearance_and_threads(app: &App, draft: &SettingsDraft, palette: &Palette) -> El {
    col()
        .w_full()
        .child(appearance(app, palette))
        .child(group("New threads", palette))
        .child(setting(
            "Default runtime mode",
            "What agents in new threads may do without asking.",
            segmented(
                "settings/runtime-mode",
                &[
                    (RuntimeMode::ApprovalRequired, "Ask"),
                    (RuntimeMode::AutoAcceptEdits, "Edits"),
                    (RuntimeMode::FullAccess, "Full"),
                ],
                draft.default_runtime_mode,
                |app, mode| app.edit_settings(|draft| draft.default_runtime_mode = mode),
                palette,
            ),
            palette,
        ))
        .child(setting(
            "Response streaming",
            "Show replies paragraph by paragraph, or once the turn ends.",
            segmented(
                "settings/streaming",
                &StreamingMode::ALL.map(|mode| (mode, mode.label())),
                draft.streaming,
                |app, mode| app.edit_settings(|draft| draft.streaming = mode),
                palette,
            ),
            palette,
        ))
}

fn server_switches(draft: &SettingsDraft, palette: &Palette) -> El {
    col()
        .w_full()
        .child(group("Server", palette))
        .child(setting(
            "Keep awake while agents work",
            "Hold off system sleep while a run is active.",
            switch(
                "settings/keep-awake",
                draft.keep_awake,
                |draft| draft.keep_awake = !draft.keep_awake,
                palette,
            ),
            palette,
        ))
        .child(setting(
            "Check providers for updates",
            "Look for new versions of the agent CLIs.",
            switch(
                "settings/update-checks",
                draft.provider_update_checks,
                |draft| draft.provider_update_checks = !draft.provider_update_checks,
                palette,
            ),
            palette,
        ))
        .child(setting(
            "Continue threads after an update",
            "Resume running threads when the server restarts for an update.",
            switch(
                "settings/continue-after-update",
                draft.continue_after_update,
                |draft| draft.continue_after_update = !draft.continue_after_update,
                palette,
            ),
            palette,
        ))
}

fn form(app: &App, draft: &SettingsDraft, palette: &Palette) -> El {
    col()
        .w_full()
        .px(20.0)
        .pb(12.0)
        .child(appearance_and_threads(app, draft, palette))
        .child(server_switches(draft, palette))
        .child(directory(app, palette))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(group("Providers", palette).grow(1.0))
                .child(
                    button(
                        "settings/refresh-providers",
                        "Refresh",
                        ButtonLook::Outline,
                        palette,
                    )
                    .mt(14.0)
                    .on_press(App::refresh_providers),
                ),
        )
        .child(providers(app, palette))
}

/// Where the server's settings would be: loading, or offline with a retry.
fn server_pending(app: &App, palette: &Palette) -> El {
    let offline = app.vm.connection.can_reconnect();
    let mut line = row()
        .key("settings/pending")
        .w_full()
        .py(32.0)
        .gap(8.0)
        .center()
        .child(glyph(
            if offline {
                &icons::WIFI_OFF
            } else {
                &icons::LOADER
            },
            14.0,
            palette.muted,
        ))
        .child(
            text(if offline {
                "Offline. Server settings load once it is back."
            } else {
                "Loading the server's settings…"
            })
            .font(type_::BODY)
            .color(palette.muted),
        );
    if offline {
        line = line.child(
            button("settings/retry", "Retry", ButtonLook::Outline, palette)
                .on_press(App::reconnect),
        );
    }
    line
}

/// The dialog and its scrim.
pub fn settings(app: &App, palette: &Palette) -> Vec<El> {
    let body = match &app.settings_draft {
        Some(draft) => form(app, draft, palette),
        None => col()
            .w_full()
            .px(20.0)
            .pb(12.0)
            .child(appearance(app, palette))
            .child(server_pending(app, palette)),
    };
    let panel = palette
        .popover(
            col()
                .key("settings")
                .role("dialog")
                .label("Settings")
                .w_full()
                .max_w(metrics::SETTINGS_WIDTH)
                .h_full()
                .max_h(800.0)
                .clip_rounded(metrics::RADIUS_LG + 4.0),
        )
        .radius(metrics::RADIUS_LG + 4.0)
        .modal(true, App::close_overlay)
        .child(
            row()
                .w_full()
                .h(56.0)
                .px(20.0)
                .gap(10.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
                .child(glyph(&icons::SETTINGS, 16.0, palette.muted))
                .child(
                    col()
                        .grow(1.0)
                        .child(
                            text("Settings")
                                .font(type_::TITLE)
                                .color(palette.foreground),
                        )
                        .child(
                            text(app.vm.environment_label.clone())
                                .font(type_::SMALL)
                                .color(palette.muted),
                        ),
                )
                .child(
                    icon_button("settings/close", "Close settings", &icons::X, palette)
                        .on_press(App::close_overlay),
                ),
        )
        .child(
            col()
                .key("settings/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(20.0)
                .child(body),
        )
        .child(footer(app, palette));
    vec![
        el().key("settings/scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(palette.scrim)
            .a11y_hidden(),
        col()
            .key("settings/layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .padding(32.0)
            .child(panel),
    ]
}
