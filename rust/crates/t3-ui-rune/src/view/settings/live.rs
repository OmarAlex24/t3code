//! The settings pages that list what the window and the server hold: projects, access,
//! maintenance, about, the archive, keybindings, scheduled tasks and MCP tools, and the
//! environment rows Settings → Environments lists. Each offers the action that page is for
//! (refresh, add, pair, disconnect, edit).

use rune::tok::TextStyle;
use rune::{Cursor, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::TextInput;
use serde_json::{Map, Value};
use t3_client_runtime::project_scripts::run_command;
use t3_client_runtime::view_model::{ProjectBadge, ProjectColor, resolve_project_scripts};
use t3_contracts::orchestration_v2::projections::OrchestrationProjectShell;

use super::controls::{
    action, group, grouped, icon_action, mono_chip, note, page, row_with, section, server_pending,
    status_pill, value_text,
};
use super::sections::{ACCESS, PROVIDER_UPDATES, server_rows};
use crate::app::{App, Overlay, Panel, UiCommand, env_dispatch, mcp_dispatch};
use crate::icons;
use crate::motion;
use crate::theme::{Palette, metrics, type_};
use crate::view::mcp_panel::{Health, McpAction};
use crate::view::onboarding::{Connection, EnvironmentAction, LiveServer};
use crate::view::parts::{self, toggle_switch};
use crate::view::project_script::{self, ProjectScriptForm};
use crate::view::{ButtonLook, glyph, kbd, monogram_at};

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

/// The environment scope's words while a page spans every environment.
pub const ALL_ENVIRONMENTS: &str = "All environments";

/// The scratch project's title (`SCRATCH_PROJECT_TITLE`), which reads as no project at all.
const NO_PROJECT: &str = "No project";

/// One project as Settings → Projects lists it.
#[derive(Debug, Clone)]
struct ProjectEntry {
    id: String,
    title: String,
    /// How lists name it: its repository (`owner/name`) unless renamed, else its title.
    label: String,
    root: String,
    scratch: bool,
    archived: bool,
    pinned: bool,
    icon: Option<Map<String, Value>>,
    favicon_path: Option<String>,
    /// The worktrees its threads run in, each with its branch.
    worktrees: Vec<(String, Option<String>)>,
}

/// `deriveProjectGroupLabel` for one project: a title the user chose, else its repository's
/// name (the fork's own when it has an origin), else its title.
fn project_label(project: &OrchestrationProjectShell) -> String {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    let renamed = project.has_custom_title.flatten() == Some(true);
    project
        .repository_identity
        .as_ref()
        .and_then(Option::as_ref)
        .filter(|_| !renamed)
        .and_then(
            |identity| match identity.get("origin").and_then(Value::as_object) {
                Some(origin) => {
                    text(origin.get("displayName")).or_else(|| text(origin.get("canonicalKey")))
                }
                None => text(identity.get("displayName")).or_else(|| {
                    let owner = text(identity.get("owner"))?;
                    let name = text(identity.get("name"))?;
                    Some(format!("{owner}/{name}"))
                }),
            },
        )
        .unwrap_or_else(|| project.title.to_string())
}

/// Every project on the server, pinned first and archived last, as project pickers order them.
fn project_entries(app: &App) -> Vec<ProjectEntry> {
    let mut entries = app.store.read(|state| {
        let scratch_root = state
            .config()
            .and_then(|config| config.scratch_workspace_root.as_ref())
            .map(ToString::to_string);
        state
            .projects()
            .iter()
            .map(|project| {
                let id = project.id.to_string();
                let threads: Vec<_> = state
                    .threads()
                    .iter()
                    .filter(|thread| thread.project_id.to_string() == id)
                    .collect();
                let mut worktrees: Vec<(String, Option<String>)> = Vec::new();
                for thread in &threads {
                    let Some(path) = &thread.worktree_path else {
                        continue;
                    };
                    if !worktrees
                        .iter()
                        .any(|(seen, _)| seen.as_str() == path.as_ref())
                    {
                        worktrees.push((
                            path.to_string(),
                            thread.branch.as_ref().map(ToString::to_string),
                        ));
                    }
                }
                let title = project.title.to_string();
                let root = project.workspace_root.to_string();
                ProjectEntry {
                    label: project_label(project),
                    scratch: title == NO_PROJECT || scratch_root.as_deref() == Some(root.as_str()),
                    archived: project.archived_at.clone().flatten().is_some(),
                    pinned: project.pinned_at.clone().flatten().is_some(),
                    icon: project.project_icon.clone().flatten(),
                    favicon_path: project
                        .favicon_path
                        .clone()
                        .flatten()
                        .map(|path| path.to_string()),
                    worktrees,
                    id,
                    title,
                    root,
                }
            })
            .collect::<Vec<_>>()
    });
    entries.sort_by_key(|entry| (entry.archived, !entry.pinned));
    entries
}

/// A colour name of the project icon picker (`ProjectIconColor`).
fn icon_color(name: &str) -> Option<ProjectColor> {
    ProjectColor::ALL
        .into_iter()
        .find(|color| format!("{color:?}").eq_ignore_ascii_case(name))
}

/// `ProjectFavicon` at `size` points: a dashed square for the scratch project, the chosen emoji or
/// monogram (`ProjectMonogram`, the colour's ink at 14% behind it), else the project's own
/// favicon once served, else its name's monogram.
fn project_monogram(app: &App, project: &ProjectEntry, size: f32, palette: &Palette) -> El {
    if project.scratch {
        return crate::favicons::no_project_icon(size, palette);
    }
    let field = |key: &str| {
        project
            .icon
            .as_ref()
            .and_then(|icon| icon.get(key))
            .and_then(Value::as_str)
    };
    let named = ProjectBadge::for_name(&project.title);
    let color = field("color").and_then(icon_color).unwrap_or(named.color);
    match field("kind") {
        Some("emoji") => {
            return el().size(size, size).center().child(
                text(field("emoji").unwrap_or_default().to_owned())
                    .font(palette.ui(TextStyle::new(size * 0.8, 400.0).lh(size))),
            );
        }
        Some("monogram") => {
            let badge = ProjectBadge {
                monogram: field("text").map_or(named.monogram, str::to_owned),
                color,
            };
            return monogram_at(&badge, size, palette);
        }
        _ => {}
    }
    let badge = ProjectBadge { color, ..named };
    match app.favicons.as_deref() {
        Some(cache) => crate::favicons::project_icon(cache, &project.root, &badge, size, palette),
        None => monogram_at(&badge, size, palette),
    }
}

/// The project the scope names, while it is still on the server.
fn scoped_project(app: &App) -> Option<Result<ProjectEntry, String>> {
    let id = app.settings_ui.providers.scope_project.clone()?;
    Some(
        project_entries(app)
            .into_iter()
            .find(|entry| entry.id == id)
            .ok_or(id),
    )
}

/// The scoped project's name, for the breadcrumb (`Settings / Projects / <name>`).
#[must_use]
pub fn scoped_project_label(app: &App) -> Option<String> {
    scoped_project(app)?.ok().map(|entry| entry.label)
}

/// Back to the project list (`Settings / Projects`).
pub fn leave_project(app: &mut App) {
    app.settings_ui.providers.scope_project = None;
    app.settings_ui.menu = None;
}

/// The open thread's project, which Add Action writes to (`project_script::open`).
fn open_thread_project(app: &App) -> Option<String> {
    let thread_id = app.ui.selected_thread.as_deref()?;
    app.store.read(|state| {
        state
            .thread_or_archived(thread_id)
            .map(|thread| thread.project_id.to_string())
    })
}

/// Opens `Add Action` (`script_id` `None`) or `Edit Action` for project `project_id`'s scripts.
fn open_action(app: &mut App, project_id: &str, script_id: Option<&str>) {
    if open_thread_project(app).as_deref() == Some(project_id) {
        project_script::open(app, script_id);
        return;
    }
    let mut form = ProjectScriptForm {
        project_id: project_id.to_owned(),
        icon: "play".to_owned(),
        ..ProjectScriptForm::default()
    };
    if let Some(script_id) = script_id {
        let Some(script) = app.store.read(|state| {
            resolve_project_scripts(state, project_id)
                .into_iter()
                .find(|script| script.get("id").and_then(Value::as_str) == Some(script_id))
        }) else {
            return;
        };
        let words = |key: &str| {
            script
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let flag = |key: &str| script.get(key).and_then(Value::as_bool) == Some(true);
        form.script_id = Some(script_id.to_owned());
        form.name = TextEdit::new(words("name"));
        form.command = TextEdit::new(words("command"));
        form.preview_url = TextEdit::new(words("previewUrl"));
        form.icon = Some(words("icon"))
            .filter(|icon| !icon.is_empty())
            .unwrap_or(form.icon);
        form.run_on_worktree_create = flag("runOnWorktreeCreate");
        form.wait_for_setup = form.run_on_worktree_create
            && script.get("async").and_then(Value::as_bool) == Some(false);
        form.run_on_settle = flag("runOnSettle");
        form.stop_on_settle = flag("stopOnSettle");
        form.auto_open_preview = flag("autoOpenPreview");
    }
    app.script_form = Some(form);
    app.open_overlay(Overlay::ProjectScript);
}

/// A quiet outlined tag beside an action's name (`setup`, `on settle`, `preview`).
fn action_tag(words: &str, palette: &Palette) -> El {
    text(words.to_owned())
        .font(palette.ui(type_::MICRO))
        .color(palette.muted)
        .px(6.0)
        .radius(metrics::RADIUS_SM)
        .border(1.0, palette.border.alpha(0.6))
}

/// `ProjectActionsList`: each action's icon, name, roles and command, its shortcut, and Edit
/// (`project` names the project it edits; `None` lists without editing).
fn action_rows(app: &App, scripts: &[Value], project: Option<&str>, palette: &Palette) -> Vec<El> {
    if scripts.is_empty() {
        return vec![note("No actions configured.", palette)];
    }
    scripts
        .iter()
        .enumerate()
        .map(|(index, script)| {
            let words = |key: &str| script.get(key).and_then(Value::as_str).unwrap_or_default();
            let flag = |key: &str| script.get(key).and_then(Value::as_bool) == Some(true);
            let id = words("id").to_owned();
            let name = words("name");
            let mut title = row()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(glyph(
                    project_script::script_icon(words("icon")),
                    16.0,
                    palette.icon_muted,
                ))
                .child(
                    text(name.to_owned())
                        .font(palette.ui(type_::BODY_MEDIUM))
                        .color(palette.foreground)
                        .truncate()
                        .min_w(0.0),
                );
            if flag("runOnWorktreeCreate") {
                title = title.child(action_tag("setup", palette));
            }
            if flag("runOnSettle") {
                title = title.child(action_tag("on settle", palette));
            }
            if !words("previewUrl").is_empty() {
                title = title.child(action_tag("preview · desktop only", palette));
            }
            let command = run_command(&id);
            let shortcut = app
                .keys
                .bindings
                .iter()
                .find(|binding| binding.command == command && !binding.keys.is_empty())
                .map(|binding| binding.keys.join(""));
            let edit = project.map(|project| {
                let (project, script) = (project.to_owned(), id.clone());
                crate::view::icon_button(
                    &format!("settings/action/{index}/edit"),
                    &format!("Edit {name}"),
                    &icons::SETTINGS,
                    palette,
                )
                .cursor(Cursor::Pointer)
                .on_press(move |app: &mut App| open_action(app, &project, Some(&script)))
            });
            row()
                .key(format!("settings/action/{index}"))
                .w_full()
                .px(16.0)
                .py(8.0)
                .gap(16.0)
                .center_y()
                .child(
                    col().grow(1.0).min_w(0.0).gap(2.0).child(title).child(
                        text(words("command").to_owned())
                            .font(palette.ui(type_::MONO))
                            .color(palette.muted)
                            .truncate(),
                    ),
                )
                .children(shortcut.map(|keys| value_text(keys, palette)))
                .children(edit)
        })
        .collect()
}

/// `ProjectActionsSettings`: the actions of `project` (the open thread's on the project list),
/// with `+ Add action`.
fn actions_section(app: &App, project: Option<&str>, palette: &Palette) -> El {
    let scripts = app.store.read(|state| match project {
        Some(project) => resolve_project_scripts(state, project),
        None => state
            .config()
            .and_then(|config| config.settings.get("defaultProjectScripts"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    });
    let add = project.map(|project| {
        let project = project.to_owned();
        icon_action(
            "settings/add-action",
            "Add action",
            &icons::PLUS,
            ButtonLook::Outline,
            palette,
        )
        .on_press(move |app: &mut App| {
            if open_thread_project(app).as_deref() == Some(project.as_str()) {
                project_script::open(app, None);
            } else {
                open_action(app, &project, None);
            }
        })
    });
    let mut rows = vec![row_with(
        "settings/row/project-actions".to_owned(),
        "Actions",
        "Commands that run in this project's checkout or its worktree, with optional shortcuts.",
        add,
        palette,
    )];
    rows.extend(action_rows(app, &scripts, project, palette));
    section("Actions", None, group(rows, palette), palette)
}

/// A project's row on the list (`SettingsScopeNotice`'s choice): its icon, name, path and a
/// chevron; pressing it opens [`project_detail`].
fn project_choice(app: &App, project: &ProjectEntry, palette: &Palette) -> El {
    let id = project.id.clone();
    let secondary = if project.archived {
        format!("Archived · {}", project.root)
    } else {
        project.root.clone()
    };
    let choice = row()
        .key(format!("settings/project/{}", project.id))
        .role("button")
        .label(project.label.clone())
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .on_press(move |app: &mut App| {
            app.settings_ui.providers.scope_project = Some(id.clone());
            app.settings_ui.menu = None;
        })
        .child(project_monogram(app, project, 16.0, palette))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(project.label.clone())
                        .font(palette.ui(type_::BODY_MEDIUM))
                        .color(palette.foreground)
                        .truncate(),
                )
                .child(
                    text(secondary)
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted)
                        .truncate(),
                ),
        )
        .child(glyph(&icons::CHEVRON_RIGHT, 16.0, palette.icon_muted));
    motion::hover_surface(choice, palette.accent.alpha(palette.accent.a * 0.5))
}

/// `Import projects and their threads`: the band over the page, naming the environment.
fn import_band(app: &App, palette: &Palette) -> El {
    group(
        vec![row_with(
            "settings/row/import-projects".to_owned(),
            "Import projects and their threads",
            &app.vm.environment_label,
            Some(
                action(
                    "settings/import-projects",
                    "Open",
                    ButtonLook::Outline,
                    palette,
                )
                .label("Import projects")
                .on_press(|app: &mut App| app.open_overlay(Overlay::AddProject)),
            ),
            palette,
        )],
        palette,
    )
}

/// Settings → Projects (`ProjectsSettings`): Import projects, the scope sentence, then the
/// Actions and the projects to choose from, or the chosen project's [`project_detail`].
pub fn projects(app: &App, palette: &Palette) -> El {
    let scope = super::providers::scope_sentence(app, palette);
    match scoped_project(app) {
        Some(Ok(project)) => {
            return page(vec![
                import_band(app, palette),
                scope,
                project_detail(app, &project, palette),
            ]);
        }
        Some(Err(_)) => {
            let back = action(
                "settings/projects/show-all",
                "Show all projects",
                ButtonLook::Outline,
                palette,
            )
            .on_press(leave_project);
            return page(vec![
                import_band(app, palette),
                scope,
                group(
                    vec![row_with(
                        "settings/row/project-missing".to_owned(),
                        "This project is no longer available.",
                        "It was removed from this environment.",
                        Some(back),
                        palette,
                    )],
                    palette,
                ),
            ]);
        }
        None => {}
    }
    let projects = project_entries(app);
    let list = if projects.is_empty() {
        group(
            vec![note(
                "Add a project from the sidebar to configure it here.",
                palette,
            )],
            palette,
        )
    } else {
        group(
            projects
                .iter()
                .map(|project| project_choice(app, project, palette))
                .collect(),
            palette,
        )
    };
    let add = icon_action(
        "settings/add-project",
        "Add project",
        &icons::FOLDER_PLUS,
        ButtonLook::Outline,
        palette,
    )
    .on_press(|app: &mut App| app.open_overlay(Overlay::AddProject));
    page(vec![
        import_band(app, palette),
        scope,
        actions_section(app, open_thread_project(app).as_deref(), palette),
        col()
            .key("settings/projects")
            .w_full()
            .gap(12.0)
            .child(
                row()
                    .w_full()
                    .px(16.0)
                    .gap(16.0)
                    .center_y()
                    .child(
                        text("Choose a project to manage its name, icon, checkouts and actions.")
                            .key("settings/projects/notice")
                            .role("status")
                            .font(palette.ui(type_::BODY))
                            .color(palette.muted)
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(add),
            )
            .child(list),
    ])
}

/// What a project's icon is (`Project icon`'s description).
fn icon_words(project: &ProjectEntry) -> String {
    let field = |key: &str| {
        project
            .icon
            .as_ref()
            .and_then(|icon| icon.get(key))
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    match field("kind") {
        "lucide" => format!("{} · {}", field("name"), field("color")),
        "monogram" => format!("{} · {}", field("text"), field("color")),
        "emoji" => field("emoji").to_owned(),
        _ => project
            .favicon_path
            .clone()
            .unwrap_or_else(|| "Automatic".to_owned()),
    }
}

/// `ProjectSettingsPanel` for `project`: its name, icon and state, its Actions, its checkouts
/// (the project's folder and the worktrees its threads run in) and `New thread`.
fn project_detail(app: &App, project: &ProjectEntry, palette: &Palette) -> El {
    let id = project.id.clone();
    let new_thread = icon_action(
        "settings/project/new-thread",
        "New thread",
        &icons::SQUARE_PEN,
        ButtonLook::Outline,
        palette,
    )
    .on_press(move |app: &mut App| app.new_thread_in(&id));
    let back = icon_action(
        "settings/project/back",
        "All projects",
        &icons::ARROW_LEFT,
        ButtonLook::Ghost,
        palette,
    )
    .on_press(leave_project);
    let overview = vec![
        row_with(
            "settings/row/project-name".to_owned(),
            "Name",
            "The shared name for this project group in the sidebar and thread lists.",
            Some(value_text(project.label.clone(), palette)),
            palette,
        ),
        row_with(
            "settings/row/project-icon".to_owned(),
            "Project icon",
            &icon_words(project),
            Some(project_monogram(app, project, 24.0, palette)),
            palette,
        ),
        row_with(
            "settings/row/project-pin".to_owned(),
            "Pin",
            "Pinned projects come first in project pickers.",
            Some(value_text(
                if project.pinned {
                    "Pinned"
                } else {
                    "Not pinned"
                },
                palette,
            )),
            palette,
        ),
        row_with(
            "settings/row/project-archive".to_owned(),
            "Archive",
            if project.archived {
                "Hidden from project pickers. Threads and files are kept."
            } else {
                "Shown in project pickers."
            },
            Some(value_text(
                if project.archived {
                    "Archived"
                } else {
                    "Not archived"
                },
                palette,
            )),
            palette,
        ),
    ];
    let mut checkouts = vec![row_with(
        "settings/row/project-checkout".to_owned(),
        &app.vm.environment_label,
        &project.root,
        Some(mono_chip("Checkout", palette)),
        palette,
    )];
    checkouts.extend(
        project
            .worktrees
            .iter()
            .enumerate()
            .map(|(index, (path, branch))| {
                row_with(
                    format!("settings/row/project-worktree/{index}"),
                    branch.as_deref().unwrap_or("Worktree"),
                    path,
                    Some(mono_chip("Worktree", palette)),
                    palette,
                )
            }),
    );
    col()
        .key(format!("settings/project-detail/{}", project.id))
        .w_full()
        .gap(32.0)
        .child(section(
            &project.label,
            Some(row().gap(8.0).center_y().child(back).child(new_thread)),
            group(overview, palette),
            palette,
        ))
        .child(actions_section(app, Some(&project.id), palette))
        .child(grouped("Checkouts", checkouts, palette))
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
pub(crate) fn environment_row(
    environment: &crate::view::onboarding::Environment,
    palette: &Palette,
) -> El {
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

/// The live `~/.t3` server's row, with Pair (it fills the pairing form with its origin).
pub(crate) fn live_server_row(live: &LiveServer, palette: &Palette) -> El {
    let origin = live.origin.clone();
    item(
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
    )
}

/// What the connected server answers to and how it signs clients in.
struct ServerIdentity {
    origin: Option<String>,
    policy: Option<String>,
    host: Option<String>,
    /// How a device first signs in (`bootstrapMethods`), in words.
    pairing: Vec<&'static str>,
    /// How a signed-in client proves its session (`sessionMethods`), in words.
    sessions: Vec<&'static str>,
}

fn server_identity(app: &App) -> ServerIdentity {
    use t3_contracts::auth::{ServerAuthBootstrapMethod, ServerAuthSessionMethod};
    app.store.read(|state| {
        let config = state.config();
        ServerIdentity {
            origin: state.server_link().map(|link| link.origin.clone()),
            policy: config.map(|config| {
                serde_json::to_value(config.auth.policy)
                    .ok()
                    .and_then(|value| value.as_str().map(str::to_owned))
                    .unwrap_or_default()
            }),
            host: config.and_then(|config| config.hostname.clone()),
            pairing: config
                .map(|config| {
                    config
                        .auth
                        .bootstrap_methods
                        .iter()
                        .map(|method| match method {
                            ServerAuthBootstrapMethod::DesktopBootstrap => "the desktop app",
                            ServerAuthBootstrapMethod::OneTimeToken => "one-time pairing links",
                        })
                        .collect()
                })
                .unwrap_or_default(),
            sessions: config
                .map(|config| {
                    config
                        .auth
                        .session_methods
                        .iter()
                        .map(|method| match method {
                            ServerAuthSessionMethod::BrowserSessionCookie => "browser sessions",
                            ServerAuthSessionMethod::BearerAccessToken => "access tokens",
                            ServerAuthSessionMethod::DpopAccessToken => "device-bound tokens",
                        })
                        .collect()
                })
                .unwrap_or_default(),
        }
    })
}

/// `["a", "b", "c"]` → `a, b and c`.
fn listed(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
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
    let ServerIdentity {
        origin,
        policy,
        host,
        pairing,
        sessions,
    } = server_identity(app);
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
    let mut clients = Vec::new();
    if let Some(current) = app
        .environments
        .environments
        .iter()
        .find(|environment| environment.current)
    {
        clients.push(row_with(
            "settings/row/this-client".to_owned(),
            "This window",
            &format!(
                "Signed in to {} with {}.",
                current.name,
                current.access.label().to_lowercase()
            ),
            Some(connection_pill(current.connection, palette)),
            palette,
        ));
    }
    if !pairing.is_empty() || !sessions.is_empty() {
        let mut detail = Vec::new();
        if !pairing.is_empty() {
            detail.push(format!("New devices pair through {}.", listed(&pairing)));
        }
        if !sessions.is_empty() {
            detail.push(format!("Signed-in clients use {}.", listed(&sessions)));
        }
        clients.push(row_with(
            "settings/row/authorized-clients".to_owned(),
            "Authorized clients",
            &detail.join(" "),
            None,
            palette,
        ));
    }
    let mut sections = vec![grouped("Access", vec![endpoint, scope, guide], palette)];
    if !clients.is_empty() {
        sections.push(grouped("Clients", clients, palette));
    }
    sections.push(section(
        "Previews",
        None,
        server_rows(app, &ACCESS, palette),
        palette,
    ));
    page(sections)
}

/// Settings → Maintenance: provider updates, the server's connection, storage and the actions
/// that fix things.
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
        section(
            "Updates",
            None,
            server_rows(app, &PROVIDER_UPDATES, palette),
            palette,
        ),
        grouped("Server", vec![connection, reload], palette),
        grouped("Storage", storage, palette),
    ])
}

/// The attribution `TRADEMARK.md` asks a derived client to carry, prominent and in plain text.
pub const UNOFFICIAL_NOTICE: &str = "R3 — An unofficial native Rust client derived from the T3 \
     Code source code. Not affiliated with, endorsed by, or maintained by T3 Tools, Inc.";

/// [`UNOFFICIAL_NOTICE`] in a row led by the info mark, first on About.
fn unofficial_notice(palette: &Palette) -> El {
    row()
        .key("settings/about/unofficial")
        .role("note")
        .label(UNOFFICIAL_NOTICE)
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .child(glyph(&icons::INFO, 16.0, palette.icon_muted))
        .child(
            text(UNOFFICIAL_NOTICE)
                .font(palette.ui(type_::BODY))
                .color(palette.foreground)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// Settings → About: R3's unofficial attribution, the app, the server and the protocol between
/// them.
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
                format!("R3 {}", env!("CARGO_PKG_VERSION")),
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
        grouped("R3", vec![unofficial_notice(palette)], palette),
        grouped("App", app_rows, palette),
        grouped(
            "Legal",
            vec![
                row_with(
                    "settings/row/open-source-licenses".to_owned(),
                    "Open source licenses",
                    "Notices for dependencies, assets, and optional tools used by R3.",
                    Some(value_text("MIT", palette)),
                    palette,
                ),
                row_with(
                    "settings/row/privacy-policy".to_owned(),
                    "Privacy policy",
                    "R3 runs on your machines; your threads stay on your servers.",
                    None,
                    palette,
                ),
            ],
            palette,
        ),
    ])
}

/// A page's list search (`KeybindingsSearchInput`), bound to [`super::SettingsModalState::filter`];
/// Escape clears it.
fn filter_field(key: &str, placeholder: &str, app: &App, palette: &Palette) -> El {
    let input = TextInput::new(&app.settings_ui.filter)
        .placeholder(placeholder)
        .label(placeholder)
        .leading_icon(&icons::SEARCH)
        .width(Some(240.0))
        .height(metrics::CONTROL_HEIGHT_SM)
        .spellcheck(false)
        .on_edit(|app: &mut App| &mut app.settings_ui.filter)
        .on_key(|app: &mut App, event: &KeyEvent, _: &mut Tx| {
            if event.key == Key::Escape && !app.settings_ui.filter.text.is_empty() {
                app.settings_ui.filter.clear();
                return true;
            }
            false
        })
        .build(&palette.kit());
    el().key(key.to_owned()).child(input)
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
        Some(threads) => {
            let needle = parts::query(&app.settings_ui.filter);
            let threads: Vec<(String, String)> = threads
                .into_iter()
                .filter(|(id, title)| parts::matches(&needle, &[title, id]))
                .collect();
            if threads.is_empty() {
                group(
                    vec![note(
                        format!(
                            "No archived threads match “{}”.",
                            app.settings_ui.filter.text.trim()
                        ),
                        palette,
                    )],
                    palette,
                )
            } else {
                archived_rows(threads, palette)
            }
        }
    };
    page(vec![section(
        &format!("Archived threads · {count}"),
        Some(filter_field(
            "settings/archive/search",
            "Search archived threads",
            app,
            palette,
        )),
        body,
        palette,
    )])
}

/// The archived threads' rows: Open and Unarchive.
fn archived_rows(threads: Vec<(String, String)>, palette: &Palette) -> El {
    group(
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
    )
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
    let needle = parts::query(&app.settings_ui.filter);
    let bindings: Vec<(usize, &crate::view::keybindings_panel::Keybinding)> = app
        .keys
        .bindings
        .iter()
        .enumerate()
        .filter(|(_, binding)| {
            parts::matches(
                &needle,
                &[&binding.title, &binding.command, &binding.chord()],
            )
        })
        .collect();
    let body = if app.keys.bindings.is_empty() {
        group(
            vec![note(
                "Shortcuts appear once the server's keybindings load.",
                palette,
            )],
            palette,
        )
    } else if bindings.is_empty() {
        group(
            vec![note(
                format!(
                    "No shortcuts match “{}”.",
                    app.settings_ui.filter.text.trim()
                ),
                palette,
            )],
            palette,
        )
    } else {
        group(
            bindings
                .into_iter()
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
    let actions = row()
        .gap(8.0)
        .center_y()
        .child(filter_field(
            "settings/keybindings/search",
            "Search keybindings",
            app,
            palette,
        ))
        .child(edit);
    page(vec![section("Keybindings", Some(actions), body, palette)])
}

/// How a scheduled task last ran (`ScheduledTaskRunStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    /// It has not run yet.
    Never,
    /// A run is in flight.
    Running,
    /// The last run succeeded.
    Succeeded,
    /// The last run failed.
    Failed,
}

/// One scheduled task, as Settings → Scheduled tasks lists it (`ScheduledTask`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledTaskRow {
    /// Its id.
    pub id: String,
    /// Its title.
    pub title: String,
    /// The prompt it sends.
    pub prompt: String,
    /// Whether it runs on its schedule.
    pub enabled: bool,
    /// When it runs (`scheduleLabel`): `Every 30 min`, `Weekdays at 9:00 AM`, `On webhook`.
    pub schedule: String,
    /// Whether it runs on webhook requests instead of a clock.
    pub webhook: bool,
    /// The project it runs in.
    pub project_id: String,
    /// The model it runs on.
    pub model: Option<String>,
    /// Its next run, in Unix milliseconds.
    pub next_run_ms: Option<i64>,
    /// How it last ran.
    pub last_run: RunStatus,
    /// Why the last run failed.
    pub last_error: Option<String>,
    /// Why an administrator's policy keeps it from running.
    pub blocked_by_policy: Option<String>,
}

fn epoch_ms(value: Option<&Value>) -> Option<i64> {
    value
        .and_then(Value::as_str)
        .and_then(|raw| t3_contracts::datetime::DateTimeUtc::parse(raw).ok())
        .map(t3_contracts::datetime::DateTimeUtc::epoch_millis)
}

/// `formatTimeOfDay` on a 12-hour clock: `09:00` → `9:00 AM`.
fn time_of_day(raw: &str) -> String {
    let Some((hour, minute)) = raw.split_once(':') else {
        return raw.to_owned();
    };
    let (Ok(hour), Ok(minute)) = (hour.parse::<u32>(), minute.parse::<u32>()) else {
        return raw.to_owned();
    };
    let twelve = match hour % 12 {
        0 => 12,
        hour => hour,
    };
    format!(
        "{twelve}:{minute:02} {}",
        if hour < 12 { "AM" } else { "PM" }
    )
}

/// `weekdayShortLabel`, Sunday first.
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// `scheduleLabel`: when a schedule runs, in words.
fn schedule_label(schedule: &Value, now_ms: i64) -> String {
    match schedule.get("type").and_then(Value::as_str) {
        Some("webhook") => "On webhook".to_owned(),
        Some("once") => epoch_ms(schedule.get("runAt")).map_or_else(
            || "Once".to_owned(),
            |at| {
                format!(
                    "Once, {}",
                    crate::view::timeline::clock_label(at, now_ms, None)
                )
            },
        ),
        Some("interval") => {
            let every = schedule
                .get("everyMs")
                .and_then(Value::as_i64)
                .unwrap_or_default();
            if every % 60_000 == 0 {
                format!("Every {} min", every / 60_000)
            } else {
                format!("Every {} sec", (every + 500) / 1_000)
            }
        }
        _ => {
            let time = time_of_day(
                schedule
                    .get("timeOfDay")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            );
            let mut days: Vec<usize> = schedule
                .get("weekdays")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .filter_map(|day| usize::try_from(day).ok())
                .filter(|day| *day < WEEKDAYS.len())
                .collect();
            days.sort_unstable();
            days.dedup();
            if days.is_empty() || days.len() == 7 {
                format!("Daily at {time}")
            } else if days == [1, 2, 3, 4, 5] {
                format!("Weekdays at {time}")
            } else {
                let names: Vec<&str> = days.iter().map(|day| WEEKDAYS[*day]).collect();
                format!("{} at {time}", names.join(", "))
            }
        }
    }
}

/// Decodes `scheduledTasks` (a `ScheduledTaskListResult`, or its bare `tasks` list) entry by
/// entry, as `ForwardCompatibleArray` does: an entry this client cannot read is left out.
#[must_use]
pub fn decode_scheduled_tasks(value: &Value, now_ms: i64) -> Vec<ScheduledTaskRow> {
    let tasks = value
        .get("tasks")
        .unwrap_or(value)
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    tasks
        .iter()
        .filter_map(|task| {
            let words = |key: &str| {
                task.get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|words| !words.is_empty())
                    .map(str::to_owned)
            };
            let schedule = task.get("schedule")?;
            Some(ScheduledTaskRow {
                id: words("id")?,
                title: words("title")?,
                prompt: words("prompt").unwrap_or_default(),
                enabled: task.get("enabled").and_then(Value::as_bool)?,
                schedule: schedule_label(schedule, now_ms),
                webhook: schedule.get("type").and_then(Value::as_str) == Some("webhook"),
                project_id: words("projectId")?,
                model: task
                    .get("modelSelection")
                    .and_then(|model| model.get("model"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                next_run_ms: epoch_ms(task.get("nextRunAt")),
                last_run: match task.get("lastRunStatus").and_then(Value::as_str) {
                    Some("running") => RunStatus::Running,
                    Some("succeeded") => RunStatus::Succeeded,
                    Some("failed") => RunStatus::Failed,
                    _ => RunStatus::Never,
                },
                last_error: words("lastRunError"),
                blocked_by_policy: words("blockedByPolicy"),
            })
        })
        .collect()
}

/// The server's scheduled tasks as this window holds them (`scheduledTasks`): as last saved
/// from here, else as its config carries them; `None` until they arrive.
fn scheduled_tasks_value(app: &App) -> Option<Value> {
    app.settings_ui
        .server
        .get("scheduledTasks")
        .cloned()
        .or_else(|| {
            app.store.read(|state| {
                state
                    .config()
                    .and_then(|config| config.settings.get("scheduledTasks").cloned())
            })
        })
        .filter(|value| !value.is_null())
}

/// Whether and when a task runs next: its policy block, `Paused`, `Listening` for a webhook, else
/// its next run.
fn next_run_words(task: &ScheduledTaskRow, now_ms: i64) -> String {
    if let Some(policy) = &task.blocked_by_policy {
        policy.clone()
    } else if !task.enabled {
        "Paused".to_owned()
    } else if task.webhook {
        "Listening".to_owned()
    } else {
        task.next_run_ms.map_or_else(
            || "Not scheduled".to_owned(),
            |at| {
                let wait = at - now_ms;
                if wait <= 0 {
                    "Next run now".to_owned()
                } else {
                    format!(
                        "Next run in {}",
                        t3_client_runtime::view_model::age_label(wait)
                    )
                }
            },
        )
    }
}

/// `ScheduledTaskRow`: the title over the prompt, when it runs and how it last ran, and the
/// project and model it runs with.
fn scheduled_task_row(app: &App, task: &ScheduledTaskRow, palette: &Palette) -> El {
    let when = next_run_words(task, app.now_ms);
    let project = app.store.read(|state| {
        state
            .project(&task.project_id)
            .map(|project| project.title.to_string())
    });
    let target: Vec<&str> = [project.as_deref(), task.model.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let mut status = row().gap(8.0).center_y().child(
        text(format!("{} · {when}", task.schedule))
            .font(palette.ui(type_::SMALL))
            .color(palette.muted),
    );
    let badge = match task.last_run {
        RunStatus::Never => None,
        RunStatus::Running => Some(("Running", palette.info)),
        RunStatus::Succeeded => Some(("Succeeded", palette.success)),
        RunStatus::Failed => Some(("Failed", palette.error)),
    };
    if let Some((words, ink)) = badge {
        status = status.child(parts::badge(
            Some(format!("settings/scheduled-task/{}/status", task.id)),
            words,
            parts::Badge::Tint(ink),
            palette,
        ));
    }
    if let Some(error) = &task.last_error {
        status = status.child(
            text(error.clone())
                .font(palette.ui(type_::SMALL))
                .color(palette.error)
                .truncate()
                .min_w(0.0),
        );
    }
    let mut words = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(task.title.clone())
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground)
                .truncate(),
        )
        .child(
            text(task.prompt.clone())
                .font(palette.ui(super::controls::DESCRIPTION))
                .color(palette.muted)
                .max_lines(2)
                .wrap(),
        )
        .child(status);
    if !target.is_empty() {
        words = words.child(
            text(target.join(" · "))
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .truncate(),
        );
    }
    row()
        .key(format!("settings/scheduled-task/{}", task.id))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .child(words)
        .child(status_pill(
            if task.enabled { "On" } else { "Off" },
            if task.enabled {
                palette.success
            } else {
                palette.muted
            },
            palette,
        ))
}

/// Settings → Scheduled tasks (`ScheduledTasksSettings`): the scope sentence, then the window's
/// environment's tasks in the chosen project, each with when it runs and how it last ran.
pub fn scheduled_tasks(app: &App, palette: &Palette) -> El {
    let scope = app.settings_ui.providers.scope_project.clone();
    let body = if app.vm.connection.can_reconnect() {
        group(
            vec![row_with(
                "settings/scheduled-disconnected".to_owned(),
                "Environment disconnected",
                &format!(
                    "Reconnect {} to view its scheduled tasks.",
                    app.vm.environment_label
                ),
                Some(
                    action("settings/retry", "Retry", ButtonLook::Outline, palette)
                        .on_press(App::reconnect),
                ),
                palette,
            )],
            palette,
        )
    } else {
        match scheduled_tasks_value(app) {
            None => group(
                vec![row_with(
                    "settings/scheduled-unavailable".to_owned(),
                    "Scheduled tasks not loaded",
                    &format!(
                        "{} has not sent its scheduled tasks to this window. Agents can still \
                         list, schedule and run them with the scheduled task tools.",
                        app.vm.environment_label
                    ),
                    None,
                    palette,
                )],
                palette,
            ),
            Some(value) => {
                let tasks: Vec<ScheduledTaskRow> = decode_scheduled_tasks(&value, app.now_ms)
                    .into_iter()
                    .filter(|task| {
                        scope
                            .as_ref()
                            .is_none_or(|project| *project == task.project_id)
                    })
                    .collect();
                if tasks.is_empty() {
                    group(
                        vec![row_with(
                            "settings/scheduled-empty".to_owned(),
                            "No scheduled tasks",
                            "No tasks match this environment and project selection.",
                            None,
                            palette,
                        )],
                        palette,
                    )
                } else {
                    group(
                        tasks
                            .iter()
                            .map(|task| scheduled_task_row(app, task, palette))
                            .collect(),
                        palette,
                    )
                }
            }
        }
    };
    page(vec![
        super::providers::scope_sentence(app, palette),
        section(
            "Scheduled tasks",
            None,
            body.key("settings/row/scheduled-tasks"),
            palette,
        ),
    ])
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

#[cfg(test)]
mod tests {
    use rune::Runtime;
    use serde_json::json;

    use super::{RunStatus, UNOFFICIAL_NOTICE, decode_scheduled_tasks};
    use crate::app::App;
    use crate::view::settings::SettingsSection;
    use crate::view::settings::providers::tests::open;

    const NOW: i64 = 1_796_810_430_000; // 2026-12-09T10:00:30Z

    fn settle(runtime: &mut Runtime<App>) {
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
    }

    fn on(section: SettingsSection) -> Runtime<App> {
        let (mut runtime, _commands) = open((1440.0, 900.0), false);
        runtime.update(move |app, _| app.open_settings_section(section));
        settle(&mut runtime);
        runtime
    }

    #[test]
    fn projects_drill_into_a_project_and_the_breadcrumb_leads_back() {
        let mut runtime = on(SettingsSection::Projects);
        for key in [
            "settings/row/import-projects",
            "settings/scope",
            "settings/row/project-actions",
            "settings/projects/notice",
        ] {
            assert!(runtime.presented(key).is_some(), "{key}");
        }
        assert!(runtime.presented("settings/breadcrumb/projects").is_none());
        runtime.click("settings/project/p1");
        settle(&mut runtime);
        assert_eq!(
            runtime.state.settings_ui.providers.scope_project.as_deref(),
            Some("p1")
        );
        for key in [
            "settings/project-detail/p1",
            "settings/row/project-icon",
            "settings/row/project-checkout",
            "settings/add-action",
            "settings/project/new-thread",
            "settings/breadcrumb/projects",
        ] {
            assert!(runtime.presented(key).is_some(), "{key}");
        }
        assert!(
            runtime.presented("settings/project/p1").is_none(),
            "the list gives way to the project"
        );
        runtime.click("settings/breadcrumb/projects");
        settle(&mut runtime);
        assert_eq!(runtime.state.settings_ui.providers.scope_project, None);
        assert!(runtime.presented("settings/project/p1").is_some());
    }

    #[test]
    fn scheduled_tasks_decode_each_schedule_and_skip_what_they_cannot_read() {
        let task = |id: &str, schedule: serde_json::Value| {
            json!({
                "id": id, "title": format!("Task {id}"), "prompt": "Summarize the day",
                "enabled": true, "schedule": schedule, "projectId": "p1", "threadId": null,
                "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
                "nextRunAt": "2026-12-09T10:30:30.000Z", "lastRunAt": null,
                "lastRunStatus": "succeeded", "lastRunError": null, "runCount": 1,
            })
        };
        let mut paused = task("d", json!({ "type": "webhook", "signature": null }));
        paused["enabled"] = json!(false);
        paused["lastRunStatus"] = json!("failed");
        paused["lastRunError"] = json!("Provider unavailable");
        let listed = json!({
            "tasks": [
                task("a", json!({ "type": "interval", "everyMs": 1_800_000 })),
                task("b", json!({ "type": "fixed_time", "timeOfDay": "09:00", "weekdays": [5, 1, 2, 3, 4] })),
                task("c", json!({ "type": "fixed_time", "timeOfDay": "18:30", "weekdays": [3, 1] })),
                paused,
                { "id": "broken", "title": "No schedule" },
            ],
            "timeZone": "Europe/Madrid",
        });
        let tasks = decode_scheduled_tasks(&listed, NOW);
        let labels: Vec<&str> = tasks.iter().map(|task| task.schedule.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Every 30 min",
                "Weekdays at 9:00 AM",
                "Mon, Wed at 6:30 PM",
                "On webhook"
            ],
            "the entry without a schedule is left out"
        );
        assert_eq!(tasks[0].next_run_ms, Some(NOW + 1_800_000));
        assert_eq!(tasks[0].model.as_deref(), Some("gpt-5.5"));
        assert_eq!(tasks[0].last_run, RunStatus::Succeeded);
        assert!(!tasks[3].enabled && tasks[3].webhook);
        assert_eq!(tasks[3].last_error.as_deref(), Some("Provider unavailable"));
        let bare = json!([task("a", json!({ "type": "interval", "everyMs": 90_000 }))]);
        assert_eq!(
            decode_scheduled_tasks(&bare, NOW)[0].schedule,
            "Every 90 sec"
        );
    }

    #[test]
    fn scheduled_tasks_list_what_the_server_sent_and_say_when_nothing_arrived() {
        let mut runtime = on(SettingsSection::ScheduledTasks);
        assert!(
            runtime
                .presented("settings/scheduled-unavailable")
                .is_some(),
            "no scheduledTasks yet is not an empty list"
        );
        runtime.update(|app, _| {
            app.settings_ui
                .server
                .insert("scheduledTasks".to_owned(), json!({ "tasks": [] }));
        });
        settle(&mut runtime);
        assert!(runtime.presented("settings/scheduled-empty").is_some());
        runtime.update(|app, _| {
            app.settings_ui.server.insert(
                "scheduledTasks".to_owned(),
                json!({ "tasks": [{
                    "id": "nightly", "title": "Nightly triage", "prompt": "Triage new issues",
                    "enabled": true, "schedule": { "type": "interval", "everyMs": 3_600_000 },
                    "projectId": "p1", "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
                    "nextRunAt": null, "lastRunStatus": "failed", "lastRunError": "Timed out",
                }] }),
            );
        });
        settle(&mut runtime);
        assert!(
            runtime
                .presented("settings/scheduled-task/nightly")
                .is_some()
        );
        assert!(
            runtime
                .presented("settings/scheduled-task/nightly/status")
                .is_some()
        );
        runtime.update(|app, _| app.settings_ui.providers.scope_project = Some("p2".into()));
        settle(&mut runtime);
        assert!(
            runtime.presented("settings/scheduled-empty").is_some(),
            "another project's tasks are filtered out"
        );
    }

    #[test]
    fn about_carries_the_unofficial_r3_attribution() {
        let runtime = on(SettingsSection::About);
        assert!(runtime.presented("settings/about/unofficial").is_some());
        assert!(UNOFFICIAL_NOTICE.starts_with("R3 — An unofficial native Rust client"));
        assert!(UNOFFICIAL_NOTICE.contains("derived from the T3 Code source code"));
        assert!(
            UNOFFICIAL_NOTICE
                .ends_with("Not affiliated with, endorsed by, or maintained by T3 Tools, Inc.")
        );
    }

    #[test]
    fn keybindings_and_archive_filter_their_lists() {
        use crate::view::keybindings_panel::{Category, Keybinding};
        let mut runtime = on(SettingsSection::Keybindings);
        runtime.update(|app, _| {
            let binding = |command: &str, title: &str, keys: &[&str]| Keybinding {
                command: command.to_owned(),
                title: title.to_owned(),
                category: Category::Navigation,
                keys: keys.iter().map(|key| (*key).to_owned()).collect(),
                default_keys: Vec::new(),
                when: None,
            };
            app.keys.bindings = vec![
                binding("settings.open", "Open settings", &["⌘", ","]),
                binding("thread.new", "New thread", &["⌘", "N"]),
            ];
        });
        settle(&mut runtime);
        assert!(runtime.presented("settings/keybindings/search").is_some());
        runtime.update(|app, _| app.settings_ui.filter = rune::TextEdit::new("zz-no-such-command"));
        settle(&mut runtime);
        let shown = |runtime: &Runtime<App>| {
            (0..runtime.state.keys.bindings.len())
                .filter(|index| {
                    runtime
                        .presented(&format!("settings/keybinding/{index}"))
                        .is_some()
                })
                .count()
        };
        assert_eq!(shown(&runtime), 0, "nothing matches");
        runtime.update(|app, _| app.settings_ui.filter = rune::TextEdit::new("settings"));
        settle(&mut runtime);
        let matching = runtime
            .state
            .keys
            .bindings
            .iter()
            .filter(|binding| {
                format!("{} {}", binding.title, binding.command)
                    .to_lowercase()
                    .contains("settings")
            })
            .count();
        assert_eq!(matching, 1);
        assert_eq!(shown(&runtime), matching, "only the matching shortcut");
        runtime.update(|app, _| app.open_settings_section(SettingsSection::Archive));
        settle(&mut runtime);
        assert!(
            runtime.state.settings_ui.filter.text.is_empty(),
            "another page starts unfiltered"
        );
        assert!(runtime.presented("settings/archive/search").is_some());
    }
}
