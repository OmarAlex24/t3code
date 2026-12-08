//! The settings pages that list what the window and the server hold: providers, projects,
//! environments, access, maintenance, about, the archive, keybindings, scheduled tasks and MCP
//! tools. Each offers the action that page is for (refresh, add, pair, disconnect, edit).

use rune::{El, col, el, row, text};

use super::controls::{
    action, group, grouped, icon_action, mono_chip, note, page, row_with, section, server_pending,
    status_pill, value_text,
};
use super::sections::{ACCESS, PROVIDER_UPDATES, server_rows};
use crate::app::{App, Overlay, Panel, UiCommand, env_dispatch, mcp_dispatch};
use crate::icons;
use crate::provider_icons::provider_mark;
use crate::theme::{Palette, metrics, type_};
use crate::view::mcp_panel::{Health, McpAction};
use crate::view::onboarding::{Connection, EnvironmentAction};
use crate::view::parts::toggle_switch;
use crate::view::{ButtonLook, glyph, kbd};

/// A leading 28-point tile holding `mark`, as the web's provider and environment cards lead with.
fn tile(mark: El, palette: &Palette) -> El {
    el().size(28.0, 28.0)
        .radius(metrics::RADIUS_MD - 2.0)
        .center()
        .fill(palette.card)
        .border(1.0, palette.border)
        .child(mark)
}

/// A list row led by `icon` in the muted ink: see [`item_led`].
fn item(
    key: String,
    icon: &'static rune::Icon,
    title: &str,
    detail: &str,
    trailing: Vec<El>,
    palette: &Palette,
) -> El {
    let mark = glyph(icon, 15.0, palette.icon_muted);
    item_led(key, mark, title, detail, trailing, palette)
}

/// A list row: `mark` in a tile, a title over a muted line, and `trailing`.
fn item_led(
    key: String,
    mark: El,
    title: &str,
    detail: &str,
    trailing: Vec<El>,
    palette: &Palette,
) -> El {
    row()
        .key(key)
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .child(tile(mark, palette))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title.to_owned())
                        .font(palette.ui(type_::BODY_MEDIUM))
                        .color(palette.foreground)
                        .truncate(),
                )
                .child(
                    text(detail.to_owned())
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted)
                        .truncate(),
                ),
        )
        .children(trailing)
}

/// Settings → Providers: the configured providers and how they update.
pub fn providers(app: &App, palette: &Palette) -> El {
    let refresh = icon_action(
        "settings/refresh-providers",
        "Refresh",
        &icons::REFRESH,
        ButtonLook::Outline,
        palette,
    )
    .on_press(App::refresh_providers);
    let list = if !app.server_settings_ready() {
        server_pending(app, palette)
    } else if app.vm.settings.providers.is_empty() {
        group(vec![note("No providers are configured.", palette)], palette)
    } else {
        group(
            app.vm
                .settings
                .providers
                .iter()
                .map(|provider| {
                    let models = provider.models.len();
                    let ready = provider.status == "ready";
                    let (words, ink) = if !provider.enabled {
                        ("Disabled".to_owned(), palette.muted)
                    } else if ready {
                        ("Ready".to_owned(), palette.success)
                    } else if provider.status.is_empty() {
                        ("Unknown".to_owned(), palette.warning)
                    } else {
                        (provider.status.clone(), palette.warning)
                    };
                    item_led(
                        format!("settings/provider/{}", provider.instance_id),
                        provider_mark(provider, 16.0, palette),
                        &provider.display_name,
                        &format!(
                            "{} · {models} model{}",
                            provider.instance_id,
                            if models == 1 { "" } else { "s" }
                        ),
                        vec![status_pill(words, ink, palette)],
                        palette,
                    )
                })
                .collect(),
            palette,
        )
    };
    page(vec![
        section("Providers", Some(refresh), list, palette),
        section(
            "Updates",
            None,
            server_rows(app, &PROVIDER_UPDATES, palette),
            palette,
        ),
    ])
}

/// Settings → Projects: every project on the server, with Add project.
pub fn projects(app: &App, palette: &Palette) -> El {
    let projects = app.store.read(|state| {
        state
            .projects()
            .iter()
            .map(|project| {
                let id = project.id.to_string();
                let threads = state
                    .threads()
                    .iter()
                    .filter(|thread| thread.project_id.to_string() == id)
                    .count();
                (
                    id,
                    project.title.to_string(),
                    project.workspace_root.to_string(),
                    threads,
                )
            })
            .collect::<Vec<_>>()
    });
    let add = icon_action(
        "settings/add-project",
        "Add project",
        &icons::FOLDER_PLUS,
        ButtonLook::Outline,
        palette,
    )
    .on_press(|app: &mut App| app.open_overlay(Overlay::AddProject));
    let list = if projects.is_empty() {
        group(
            vec![note(
                "No projects yet. Add a folder on the server to start threads in it.",
                palette,
            )],
            palette,
        )
    } else {
        group(
            projects
                .iter()
                .map(|(id, title, root, threads)| {
                    let project = id.clone();
                    item(
                        format!("settings/project/{id}"),
                        &icons::FOLDER,
                        title,
                        root,
                        vec![
                            value_text(
                                format!("{threads} thread{}", if *threads == 1 { "" } else { "s" }),
                                palette,
                            ),
                            action(
                                &format!("settings/project/{id}/new-thread"),
                                "New thread",
                                ButtonLook::Ghost,
                                palette,
                            )
                            .on_press(move |app: &mut App| app.new_thread_in(&project)),
                        ],
                        palette,
                    )
                })
                .collect(),
            palette,
        )
    };
    page(vec![section("Projects", Some(add), list, palette)])
}

fn connection_pill(connection: Connection, palette: &Palette) -> El {
    let (words, ink) = match connection {
        Connection::Live => ("Connected", palette.success),
        Connection::Reconnecting => ("Reconnecting", palette.warning),
        Connection::Offline => ("Offline", palette.error),
        Connection::Idle => ("Saved", palette.muted),
    };
    status_pill(words, ink, palette)
}

/// An environment's row: its connection, and Connect, Reconnect or Disconnect.
fn environment_row(environment: &crate::view::onboarding::Environment, palette: &Palette) -> El {
    let id = environment.id.clone();
    let mut trailing = vec![connection_pill(environment.connection, palette)];
    if environment.current {
        trailing.push(value_text("This window", palette));
    } else {
        let target = id.clone();
        trailing.push(
            action(
                &format!("settings/env/{id}/switch"),
                "Connect",
                ButtonLook::Outline,
                palette,
            )
            .on_press(move |app: &mut App| {
                env_dispatch(app, EnvironmentAction::Switch(target.clone()));
            }),
        );
    }
    if environment.connection != Connection::Live && environment.current {
        let target = id.clone();
        trailing.push(
            action(
                &format!("settings/env/{id}/reconnect"),
                "Reconnect",
                ButtonLook::Outline,
                palette,
            )
            .on_press(move |app: &mut App| {
                env_dispatch(app, EnvironmentAction::Reconnect(target.clone()));
            }),
        );
    }
    if !environment.local {
        let saved = environment.saved && !environment.current;
        let target = id.clone();
        trailing.push(
            icon_action(
                &format!("settings/env/{id}/disconnect"),
                if saved { "Forget" } else { "Disconnect" },
                &icons::UNPLUG,
                ButtonLook::Destructive,
                palette,
            )
            .on_press(move |app: &mut App| {
                env_dispatch(
                    app,
                    if saved {
                        EnvironmentAction::ForgetSaved
                    } else {
                        EnvironmentAction::Unlink(target.clone())
                    },
                );
            }),
        );
    }
    let detail = if environment.local {
        format!("{} · this computer", environment.host)
    } else {
        environment.host.clone()
    };
    item(
        format!("settings/env/{id}"),
        if environment.local {
            &crate::view::parts::LAPTOP
        } else {
            &crate::view::parts::SERVER
        },
        &environment.name,
        &detail,
        trailing,
        palette,
    )
}

/// Settings → Environments: this computer, the paired and saved servers, the live `~/.t3` one.
pub fn environments(app: &App, palette: &Palette) -> El {
    let mut rows: Vec<El> = app
        .environments
        .environments
        .iter()
        .map(|environment| environment_row(environment, palette))
        .collect();
    if let Some(live) = &app.environments.live {
        let origin = live.origin.clone();
        rows.push(item(
            "settings/env/live".to_owned(),
            &icons::DATABASE,
            &live.label,
            &format!(
                "{} · the T3 Code on ~/.t3{}",
                live.origin,
                live.version
                    .as_ref()
                    .map(|version| format!(" · v{version}"))
                    .unwrap_or_default()
            ),
            vec![
                action(
                    "settings/env/live/pair",
                    "Pair",
                    ButtonLook::Outline,
                    palette,
                )
                .on_press(move |app: &mut App| {
                    env_dispatch(app, EnvironmentAction::UseLiveServer(origin.clone()));
                    app.open_panel(Panel::Environments);
                }),
            ],
            palette,
        ));
    }
    let pair = icon_action(
        "settings/pair",
        "Pair a server",
        &icons::PLUS,
        ButtonLook::Outline,
        palette,
    )
    .on_press(|app: &mut App| {
        env_dispatch(app, EnvironmentAction::FocusPairing);
        app.open_panel(Panel::Environments);
    });
    page(vec![
        section("Environments", Some(pair), group(rows, palette), palette),
        grouped(
            "Pairing",
            vec![note(
                "Paste a pairing link from another T3 Code server to connect this window to it. \
                 The window reconnects to the saved server next time it opens.",
                palette,
            )],
            palette,
        ),
    ])
}

/// What the connected server answers to and how it signs clients in.
fn server_identity(app: &App) -> (Option<String>, Option<String>, Option<String>) {
    app.store.read(|state| {
        let origin = state.server_link().map(|link| link.origin.clone());
        let config = state.config();
        let policy = config.map(|config| {
            serde_json::to_value(config.auth.policy)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default()
        });
        let host = config.and_then(|config| config.hostname.clone());
        (origin, policy, host)
    })
}

fn policy_words(policy: &str) -> &'static str {
    match policy {
        "desktop-managed-local" => "This computer only, managed by the desktop app",
        "loopback-browser" => "Browsers on this computer",
        "remote-reachable" => "Paired devices on the network, each with its own session",
        "unsafe-no-auth" => "Anyone who can reach it, without signing in",
        _ => "Unknown",
    }
}

/// Settings → Sharing & access: the endpoint, who may use it, and how to pair.
pub fn access(app: &App, palette: &Palette) -> El {
    let (origin, policy, host) = server_identity(app);
    let endpoint = row_with(
        "settings/row/connections-environment".to_owned(),
        "This machine",
        &host.map_or_else(
            || "The server this window is connected to.".to_owned(),
            |host| format!("{host}, the server this window is connected to."),
        ),
        Some(mono_chip(
            origin.unwrap_or_else(|| "Not connected".to_owned()),
            palette,
        )),
        palette,
    );
    let scope = row_with(
        "settings/row/network-access".to_owned(),
        "Access",
        "Who can open this server's threads and send prompts.",
        Some(value_text(
            policy.as_deref().map_or("Unknown", policy_words),
            palette,
        )),
        palette,
    );
    let guide = row_with(
        "settings/row/pairing-link".to_owned(),
        "Pairing links",
        "Run `t3 pair` on the server's machine to mint a one-time link, then open it on the \
         device to connect. Each device keeps its own session.",
        Some(kbd("t3 pair", palette)),
        palette,
    );
    page(vec![
        grouped("Access", vec![endpoint, scope, guide], palette),
        section(
            "Previews",
            None,
            server_rows(app, &ACCESS, palette),
            palette,
        ),
    ])
}

/// Settings → Maintenance: the server's connection, storage and the actions that fix things.
pub fn maintenance(app: &App, palette: &Palette) -> El {
    let (status, ink) = match &app.vm.connection {
        t3_client_runtime::store::ConnectionStatus::Live => {
            ("Connected".to_owned(), palette.success)
        }
        t3_client_runtime::store::ConnectionStatus::Connecting => {
            ("Connecting".to_owned(), palette.warning)
        }
        t3_client_runtime::store::ConnectionStatus::Reconnecting { .. } => {
            ("Reconnecting".to_owned(), palette.warning)
        }
        t3_client_runtime::store::ConnectionStatus::Offline(_) => {
            ("Offline".to_owned(), palette.error)
        }
    };
    let (cwd, keybindings, threads, archived, projects) = app.store.read(|state| {
        (
            state.config().map(|config| config.cwd.to_string()),
            state
                .config()
                .map(|config| config.keybindings_config_path.to_string()),
            state.threads().len(),
            state.archived_count(),
            state.projects().len(),
        )
    });
    let connection = row_with(
        "settings/row/server-connection".to_owned(),
        "Server connection",
        &app.vm.environment_label,
        Some(
            row()
                .gap(8.0)
                .center_y()
                .child(status_pill(status, ink, palette))
                .child(
                    icon_action(
                        "settings/reconnect",
                        "Reconnect",
                        &icons::REFRESH,
                        ButtonLook::Outline,
                        palette,
                    )
                    .on_press(App::reconnect),
                ),
        ),
        palette,
    );
    let reload = row_with(
        "settings/row/reload-settings".to_owned(),
        "Reload settings",
        "Read the server's settings and providers again.",
        Some(
            action("settings/reload", "Reload", ButtonLook::Outline, palette).on_press(
                |app: &mut App| {
                    app.reload_server_settings();
                },
            ),
        ),
        palette,
    );
    let database = row_with(
        "settings/row/storage-database".to_owned(),
        "Database",
        &format!(
            "{threads} active thread{}, {archived} archived, {projects} project{}.",
            if threads == 1 { "" } else { "s" },
            if projects == 1 { "" } else { "s" }
        ),
        Some(mono_chip("statev2.sqlite", palette)),
        palette,
    );
    let mut storage = vec![database];
    if let Some(cwd) = cwd {
        storage.push(row_with(
            "settings/row/storage-cwd".to_owned(),
            "Working directory",
            "Where the server runs.",
            Some(mono_chip(cwd, palette)),
            palette,
        ));
    }
    if let Some(path) = keybindings {
        storage.push(row_with(
            "settings/row/storage-keybindings".to_owned(),
            "Keybindings file",
            "Your own shortcuts, read by the server.",
            Some(mono_chip(path, palette)),
            palette,
        ));
    }
    page(vec![
        grouped("Server", vec![connection, reload], palette),
        grouped("Storage", storage, palette),
    ])
}

/// Settings → About: the app, the server and the protocol between them.
pub fn about(app: &App, palette: &Palette) -> El {
    let server = app.store.read(|state| {
        state.config().map(|config| {
            let environment = &config.environment;
            (
                environment.server_version.to_string(),
                environment
                    .orchestration_protocol_version
                    .map(|version| version.to_string()),
                serde_json::to_value(&environment.platform)
                    .ok()
                    .map(|platform| {
                        let field = |key: &str| {
                            platform
                                .get(key)
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or_default()
                                .to_owned()
                        };
                        format!("{} {}", field("os"), field("arch"))
                            .trim()
                            .to_owned()
                    })
                    .unwrap_or_default(),
            )
        })
    });
    let mut app_rows = vec![
        row_with(
            "settings/row/app-version".to_owned(),
            "Version",
            "Current version of the application.",
            Some(mono_chip(
                format!("t3-ui-rune {}", env!("CARGO_PKG_VERSION")),
                palette,
            )),
            palette,
        ),
        row_with(
            "settings/row/app-architecture".to_owned(),
            "Architecture",
            "A native Rust client drawn with Rune, on the same client runtime as the server.",
            Some(value_text("Rust · Rune", palette)),
            palette,
        ),
    ];
    match server {
        Some((version, protocol, platform)) => {
            app_rows.push(row_with(
                "settings/row/server-version".to_owned(),
                "Server",
                &format!("{} on {platform}.", app.vm.environment_label),
                Some(mono_chip(format!("v{version}"), palette)),
                palette,
            ));
            app_rows.push(row_with(
                "settings/row/protocol".to_owned(),
                "Protocol",
                "The orchestration protocol this window and the server speak.",
                Some(mono_chip(
                    format!("v{}", protocol.unwrap_or_else(|| "2".to_owned())),
                    palette,
                )),
                palette,
            ));
        }
        None => app_rows.push(note(
            "Server details appear once the window is connected.",
            palette,
        )),
    }
    page(vec![
        grouped("App", app_rows, palette),
        grouped(
            "Legal",
            vec![
                row_with(
                    "settings/row/open-source-licenses".to_owned(),
                    "Open source licenses",
                    "Notices for dependencies, assets, and optional tools used by T3 Code.",
                    Some(value_text("MIT", palette)),
                    palette,
                ),
                row_with(
                    "settings/row/privacy-policy".to_owned(),
                    "Privacy policy",
                    "T3 Code runs on your machines; your threads stay on your servers.",
                    None,
                    palette,
                ),
            ],
            palette,
        ),
    ])
}

/// Settings → Archive: the archived threads, each opened or unarchived from here.
pub fn archive(app: &App, palette: &Palette) -> El {
    let (count, threads) = app.store.read(|state| {
        (
            state.archived_count(),
            state.archived_threads().map(|threads| {
                threads
                    .iter()
                    .map(|thread| (thread.id.to_string(), thread.title.clone()))
                    .collect::<Vec<_>>()
            }),
        )
    });
    let body = match threads {
        None if app.vm.connection.can_reconnect() => server_pending(app, palette),
        None => group(vec![note("Loading the archive…", palette)], palette),
        Some(threads) if threads.is_empty() => {
            group(vec![note("No archived threads.", palette)], palette)
        }
        Some(threads) => group(
            threads
                .into_iter()
                .map(|(id, title)| {
                    let (open, unarchive) = (id.clone(), id.clone());
                    item(
                        format!("settings/archived/{id}"),
                        &icons::ARCHIVE,
                        &title,
                        &id,
                        vec![
                            action(
                                &format!("settings/archived/{id}/open"),
                                "Open",
                                ButtonLook::Ghost,
                                palette,
                            )
                            .on_press(move |app: &mut App| {
                                app.close_overlay();
                                app.select_thread(&open);
                            }),
                            action(
                                &format!("settings/archived/{id}/unarchive"),
                                "Unarchive",
                                ButtonLook::Outline,
                                palette,
                            )
                            .on_press(move |app: &mut App| {
                                app.send(UiCommand::ArchiveThread {
                                    thread_id: unarchive.clone(),
                                    archived: false,
                                });
                            }),
                        ],
                        palette,
                    )
                })
                .collect(),
            palette,
        ),
    };
    page(vec![section(
        &format!("Archived threads · {count}"),
        None,
        body,
        palette,
    )])
}

/// Settings → Keybindings: the shortcuts at a glance, the editor one press away.
pub fn keybindings(app: &App, palette: &Palette) -> El {
    let edit = icon_action(
        "settings/open-keybindings",
        "Edit shortcuts",
        &crate::view::parts::KEYBOARD,
        ButtonLook::Outline,
        palette,
    )
    .on_press(|app: &mut App| app.open_panel(Panel::Keybindings));
    let bindings = &app.keys.bindings;
    let body = if bindings.is_empty() {
        group(
            vec![note(
                "Shortcuts appear once the server's keybindings load.",
                palette,
            )],
            palette,
        )
    } else {
        group(
            bindings
                .iter()
                .enumerate()
                .map(|(index, binding)| {
                    let caps = row()
                        .gap(3.0)
                        .children(binding.keys.iter().map(|cap| kbd(cap, palette)));
                    row()
                        .key(format!("settings/keybinding/{index}"))
                        .w_full()
                        .px(16.0)
                        .py(8.0)
                        .gap(16.0)
                        .center_y()
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .child(
                                    text(binding.title.clone())
                                        .font(palette.ui(type_::BODY))
                                        .color(palette.foreground)
                                        .truncate(),
                                )
                                .child(
                                    text(binding.command.clone())
                                        .font(palette.ui(type_::SMALL))
                                        .color(palette.muted)
                                        .truncate(),
                                ),
                        )
                        .child(caps)
                })
                .collect(),
            palette,
        )
    };
    page(vec![section("Keybindings", Some(edit), body, palette)])
}

/// Settings → Scheduled tasks.
pub fn scheduled_tasks(app: &App, palette: &Palette) -> El {
    let empty = col()
        .key("settings/scheduled-empty")
        .w_full()
        .py(32.0)
        .gap(6.0)
        .items_center()
        .child(glyph(&icons::CALENDAR_CLOCK, 20.0, palette.icon_muted))
        .child(
            text("No scheduled tasks")
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground),
        )
        .child(
            text(format!(
                "No tasks match {} and this project selection. Ask an agent to schedule a \
                 prompt, and it runs here on time.",
                app.vm.environment_label
            ))
            .font(palette.ui(super::controls::DESCRIPTION))
            .color(palette.muted)
            .align(rune::Align::Center)
            .max_w(420.0)
            .wrap(),
        );
    page(vec![section(
        "Scheduled tasks",
        None,
        group(vec![empty], palette),
        palette,
    )])
}

/// Settings → Tools (with the Labs MCP gateway on): the MCP servers agents may use.
pub fn tools(app: &App, palette: &Palette) -> El {
    let manage = action(
        "settings/manage-mcp",
        "Manage servers",
        ButtonLook::Outline,
        palette,
    )
    .on_press(|app: &mut App| app.open_panel(Panel::Mcp));
    let servers = &app.mcp.servers;
    let body = if servers.is_empty() {
        group(
            vec![note(
                "No MCP servers. Add them under mcpServers in the server's settings.json.",
                palette,
            )],
            palette,
        )
    } else {
        group(
            servers
                .iter()
                .map(|server| {
                    let on = server.health != Health::Disabled;
                    let name = server.name.clone();
                    item(
                        format!("settings/mcp/{}", server.id),
                        &crate::view::parts::PLUG,
                        &server.name,
                        &server.endpoint,
                        vec![
                            toggle_switch(
                                &format!("settings/mcp/{}/enabled", server.id),
                                &server.name,
                                on,
                                palette,
                            )
                            .on_press(move |app: &mut App| {
                                mcp_dispatch(app, McpAction::SetEnabled(name.clone(), !on));
                            }),
                        ],
                        palette,
                    )
                })
                .collect(),
            palette,
        )
    };
    page(vec![section("MCP servers", Some(manage), body, palette)])
}
