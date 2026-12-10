//! Window overlays: the command palette, the Add project form, the background work dialog and
//! the notice toast.

use rune::tok::TextStyle;
use rune::{Align, Cursor, El, Key, KeyEvent, ScrollSpec, Side, Spring, Tx, col, el, row, text};
use rune_kit::TextInput;
use t3_client_runtime::store::NoticeTone;
use t3_client_runtime::view_model::background_work::BackgroundTask;
use t3_client_runtime::view_model::palette::{
    PaletteAction, PaletteAppearance, PaletteItem, PaletteSubmenu, PaletteThread,
};

use crate::app::App;
use crate::theme::{Palette, metrics, type_};
use crate::view::{ButtonLook, MAC, button, glyph, parts, shortcut_label};
use crate::{icons, motion};

/// A row's title (`text-sm`, the 20-point line of `PickerRowContent`).
const TITLE: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
/// `CommandShortcut`: `text-xs font-medium tracking-widest`.
const SHORTCUT: TextStyle = TextStyle::new(12.0, 500.0).lh(16.0).tracking(1.2);

fn action_glyph(action: &PaletteAction) -> &'static rune::Icon {
    match action {
        PaletteAction::OpenThread(_) => &icons::MESSAGE,
        PaletteAction::NewThread
        | PaletteAction::NewThreadIn(_)
        | PaletteAction::OpenSubmenu(PaletteSubmenu::NewThreadIn) => &icons::SQUARE_PEN,
        PaletteAction::AddProject => &icons::FOLDER_PLUS,
        PaletteAction::OpenSubmenu(PaletteSubmenu::Theme) | PaletteAction::SetTheme(_) => {
            &icons::PALETTE
        }
        PaletteAction::OpenSubmenu(PaletteSubmenu::Appearance)
        | PaletteAction::SetAppearance(PaletteAppearance::System) => &icons::MONITOR,
        PaletteAction::SetAppearance(PaletteAppearance::Light) => &icons::SUN,
        PaletteAction::SetAppearance(PaletteAppearance::Dark) => &icons::MOON,
        PaletteAction::ToggleSidebar => &icons::PANEL_LEFT,
        PaletteAction::ToggleTerminal => &icons::PANEL_BOTTOM,
        PaletteAction::ToggleInspector => &icons::PANEL_RIGHT,
        PaletteAction::OpenModelPicker => &icons::BOT,
        PaletteAction::SettleThread => &icons::CIRCLE_CHECK,
        PaletteAction::PinThread => &icons::PIN,
        PaletteAction::PreviousThread => &icons::ARROW_UP,
        PaletteAction::NextThread => &icons::ARROW_DOWN,
        PaletteAction::Back => &icons::ARROW_LEFT,
        PaletteAction::Forward => &icons::ARROW_RIGHT,
        PaletteAction::OpenSettings | PaletteAction::OpenSettingsAt { .. } => &icons::SETTINGS,
        PaletteAction::OpenUsage => &icons::CHART,
        PaletteAction::OpenPullRequests => &icons::GIT_PULL_REQUEST,
        PaletteAction::OpenIssues => &icons::CIRCLE_DOT,
        PaletteAction::Reconnect => &icons::REFRESH,
        PaletteAction::OpenGit => &icons::GIT_BRANCH,
        PaletteAction::OpenMcp => &parts::PLUG,
        PaletteAction::OpenKeybindings => &parts::KEYBOARD,
        PaletteAction::OpenEnvironments => &parts::LAPTOP,
    }
}

/// `muted-foreground/70`: a row's description, age and trailing words.
fn faint(palette: &Palette) -> rune::Color {
    palette.muted.alpha(palette.muted.a * 0.7)
}

/// `CommandPaletteMetaDot`.
fn meta_dot(palette: &Palette) -> El {
    text("·")
        .font(type_::SMALL)
        .color(palette.muted.alpha(palette.muted.a * 0.5))
}

/// `ThreadCommandSubtitle`: the project's icon and title · the environment · the branch (a
/// worktree's folder glyph before it) · the provider's mark · `Current thread`.
/// The project's decoded favicon is keyed `palette/<row>/favicon`, so the parity export can count
/// the rows that draw it rather than the monogram fallback.
fn thread_subtitle(app: &App, key: &str, thread: &PaletteThread, palette: &Palette) -> El {
    let ink = faint(palette);
    let mut parts: Vec<El> = Vec::new();
    let mut place = row().gap(4.0).center_y().min_w(0.0).shrink();
    if let Some(project) = &thread.project_title {
        let favicon = thread
            .workspace_root
            .as_deref()
            .zip(app.favicons.as_deref())
            .filter(|(root, cache)| cache.image(root).is_some());
        let icon = match favicon {
            Some((root, cache)) => {
                crate::favicons::project_icon(cache, root, &thread.badge, 12.0, palette)
                    .key(format!("palette/{key}/favicon"))
            }
            None => crate::view::monogram_at(&thread.badge, 12.0, palette),
        };
        place = place.child(icon).child(
            text(project.clone())
                .font(type_::SMALL)
                .color(ink)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
        place = place.child(meta_dot(palette));
    }
    parts.push(
        place.child(
            text(thread.environment_label.clone())
                .font(type_::SMALL)
                .color(ink),
        ),
    );
    if let Some(branch) = &thread.branch {
        let folder = if thread.worktree {
            &icons::FOLDER_GIT_2
        } else {
            &icons::FOLDER
        };
        parts.push(
            row()
                .gap(4.0)
                .center_y()
                .min_w(0.0)
                .shrink()
                .child(glyph(folder, 12.0, ink))
                .child(
                    text(branch.clone())
                        .font(type_::SMALL)
                        .color(ink)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                ),
        );
    }
    let provider = thread.provider_instance.as_deref().and_then(|instance| {
        app.vm
            .settings
            .providers
            .iter()
            .find(|provider| provider.instance_id == instance)
    });
    if let Some(provider) = provider {
        parts.push(
            el().opacity(0.7)
                .child(crate::provider_icons::provider_mark(
                    provider, 12.0, palette,
                )),
        );
    }
    if thread.current {
        parts.push(text("Current thread").font(type_::SMALL).color(ink));
    }
    let mut line = row().w_full().h(16.0).gap(4.0).center_y().min_w(0.0);
    for (index, part) in parts.into_iter().enumerate() {
        if index > 0 {
            line = line.child(meta_dot(palette));
        }
        line = line.child(part);
    }
    line
}

/// `ThemePreviewCircle`s at `size-3`: the theme in each appearance it has.
fn theme_dots(app: &App, id: &str) -> El {
    let theme =
        crate::theme::ThemePreset::from_id(id).filter(|_| app.themes().all(|theme| theme.id != id));
    let modes: Vec<bool> = match app.themes().find(|theme| theme.id == id) {
        Some(custom) => [false, true]
            .into_iter()
            .filter(|dark| {
                if *dark {
                    custom.dark.is_some()
                } else {
                    custom.light.is_some()
                }
            })
            .collect(),
        None => vec![false, true],
    };
    row()
        .gap(4.0)
        .center_y()
        .a11y_hidden()
        .children(modes.into_iter().map(|dark| {
            let colors = crate::theme::resolve(id, dark, app.themes());
            crate::view::settings::appearance::preview_disc(theme, &colors, 12.0, false)
        }))
}

fn palette_row(app: &App, index: usize, item: &PaletteItem, active: bool, palette: &Palette) -> El {
    let action = item.action.clone();
    let title_line = row().w_full().h(20.0).gap(6.0).center_y().min_w(0.0).child(
        text(item.title.clone())
            .font(TITLE)
            .color(if active {
                palette.accent_foreground
            } else {
                palette.foreground
            })
            .truncate()
            .min_w(0.0)
            .shrink(),
    );
    let mut body = col().grow(1.0).min_w(0.0);
    if let Some(thread) = &item.thread {
        body = body
            .child(title_line)
            .child(thread_subtitle(app, &item.key, thread, palette));
    } else {
        body = body.child(title_line);
        if !item.detail.is_empty() {
            body = body.child(
                text(item.detail.clone())
                    .font(type_::SMALL)
                    .color(faint(palette))
                    .truncate()
                    .min_w(0.0),
            );
        }
    }
    let mut entry = row()
        .key(format!("palette/{}", item.key))
        .role("option")
        .label(item.title.clone())
        .checked(active)
        .w_full()
        .min_h(28.0)
        .px(8.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |app: &mut App, tx: &mut Tx| {
            app.palette_index = index;
            app.run_palette_action(&action, tx);
        })
        .child(
            row()
                .gap(8.0)
                .grow(1.0)
                .min_w(0.0)
                .child(el().h(20.0).center().child(glyph(
                    action_glyph(&item.action),
                    16.0,
                    palette.icon_muted,
                )))
                .child(body),
        );
    if item.current {
        entry = entry.child(
            text("Current")
                .key(format!("palette/{}/current", item.key))
                .font(type_::SMALL)
                .color(faint(palette)),
        );
    }
    if let PaletteAction::SetTheme(id) = &item.action {
        entry = entry.child(theme_dots(app, id));
    }
    if let Some(thread) = &item.thread {
        entry = entry.child(
            text(thread.age.clone())
                .key(format!("palette/{}/age", item.key))
                .font(type_::SMALL)
                .color(faint(palette))
                .align(Align::End)
                .min_w(48.0),
        );
    }
    if let Some(shortcut) = item.shortcut {
        entry = entry.child(
            text(shortcut_label(shortcut, MAC))
                .key(format!("palette/{}/shortcut", item.key))
                .font(SHORTCUT)
                .color(palette.secondary),
        );
    }
    if item.opens_submenu() {
        entry = entry.child(
            glyph(&icons::CHEVRON_RIGHT, 16.0, faint(palette))
                .key(format!("palette/{}/submenu", item.key))
                .mr(-2.0),
        );
    }
    if active {
        motion::hover_surface(entry.fill(palette.accent), palette.accent)
    } else {
        motion::hover_surface(entry, palette.wash(0.09))
    }
}

fn palette_keys(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    match event.key {
        Key::Down | Key::Up => {
            app.palette_move(if event.key == Key::Down { 1 } else { -1 });
            if let Some(key) = app.palette_highlight_key() {
                tx.scroll_into_view_in("palette/results", key);
            }
        }
        Key::Enter => app.palette_activate(tx),
        Key::Backspace
            if app.palette_query.text.is_empty()
                && !(event.mods.cmd || event.mods.ctrl || event.mods.alt || event.mods.shift) =>
        {
            return app.palette_back();
        }
        _ => return false,
    }
    true
}

/// The highlight follows the arrow keys at once, as the web's `data-highlighted` row does.
fn palette_results(app: &App, palette: &Palette) -> El {
    let mut results = col()
        .key("palette/results")
        .role("listbox")
        .label("Results")
        .w_full()
        .padding(8.0)
        .motion(Spring::NONE);
    let mut section = None;
    for (index, item) in app.palette_items.iter().enumerate() {
        if section != Some(item.section) {
            section = Some(item.section);
            results = results.child(
                text(item.section.label())
                    .font(type_::SMALL_MEDIUM)
                    .color(palette.muted)
                    .px(8.0)
                    .py(6.0)
                    .mt(if index == 0 { 0.0 } else { 6.0 }),
            );
        }
        results = results.child(palette_row(
            app,
            index,
            item,
            index == app.palette_index,
            palette,
        ));
    }
    if app.palette_items.is_empty() {
        results = results.child(
            text("No matching commands, projects, or threads.")
                .key("palette/empty")
                .font(TITLE)
                .color(palette.muted)
                .align(Align::Center)
                .w_full()
                .py(32.0),
        );
    }
    results
}

/// The footer's keycaps (`CommandFooter`): the foreground's 8% wash, foreground ink.
fn footer_key(child: El, palette: &Palette) -> El {
    el().px(4.0)
        .h(20.0)
        .min_w(20.0)
        .center()
        .radius(metrics::RADIUS_SM)
        .fill(palette.wash(0.08))
        .child(child)
}

fn footer_word(keys: &str, palette: &Palette) -> El {
    footer_key(
        text(keys.to_owned())
            .font(type_::SMALL_MEDIUM)
            .color(palette.foreground),
        palette,
    )
}

fn hint(keys: Vec<El>, words: &str, palette: &Palette) -> El {
    row().gap(4.0).center_y().children(keys).child(
        text(words.to_owned())
            .font(type_::BODY_MEDIUM)
            .color(palette.muted)
            .ml(2.0),
    )
}

/// `CommandFooter`: ↑ ↓ Navigate, Backspace Back inside a submenu, Esc Close.
fn palette_footer(app: &App, palette: &Palette) -> El {
    let arrow =
        |icon: &'static rune::Icon| footer_key(glyph(icon, 12.0, palette.foreground), palette);
    let mut footer = row()
        .key("palette/footer")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .fill(palette.wash(0.025))
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.wash(0.07))
        .child(hint(
            vec![arrow(&icons::ARROW_UP), arrow(&icons::ARROW_DOWN)],
            "Navigate",
            palette,
        ));
    if app.palette_submenu.is_some() {
        footer = footer.child(hint(
            vec![footer_word("Backspace", palette)],
            "Back",
            palette,
        ));
    }
    footer.child(hint(vec![footer_word("Esc", palette)], "Close", palette))
}

/// The search row (`CommandInput`): the search glyph, or a Back arrow inside a submenu.
fn search_row(app: &App, palette: &Palette) -> El {
    let kit = palette.kit();
    let placeholder = if app.palette_submenu.is_some() {
        "Search..."
    } else {
        "Search commands, projects, and threads..."
    };
    let search = TextInput::new(&app.palette_query)
        .placeholder(placeholder)
        .label("Command palette search")
        .plain()
        .width(None)
        .autofocus()
        .on_edit(|app: &mut App| &mut app.palette_query)
        .on_change(|app: &mut App, _: &mut Tx| app.palette_edited())
        .on_submit(|app: &mut App, tx: &mut Tx| app.palette_activate(tx))
        .build(&kit);
    let addon = if app.palette_submenu.is_some() {
        el().key("palette/back")
            .role("button")
            .label("Back")
            .size(16.0, 16.0)
            .center()
            .cursor(Cursor::Pointer)
            .on_press(|app: &mut App| {
                app.palette_back();
            })
            .child(glyph(&icons::ARROW_LEFT, 16.0, palette.icon_muted))
    } else {
        glyph(&icons::SEARCH, 16.0, palette.icon_muted)
    };
    row().w_full().px(8.0).py(6.0).child(
        row()
            .w_full()
            .h(34.0)
            .px(12.0)
            .gap(5.0)
            .center_y()
            .child(addon)
            .child(el().grow(1.0).min_w(0.0).child(search)),
    )
}

/// The command palette (`ui/command.tsx`): the glass dialog a quarter of the way down
/// (`CommandDialogViewport`: `max(min(25vh, 90vh - 26.25rem), 10vh)`), a borderless search
/// field, grouped results under a scroll fade and the keycap footer. Its layer wraps the dialog,
/// so the dialog's scale-in pivots on the dialog's own centre.
pub fn palette(app: &App, palette: &Palette, window_height: f32) -> Vec<El> {
    let (width, height) = metrics::PALETTE_SIZE;
    let panel = palette
        .dialog(
            col()
                .key("palette")
                .role("dialog")
                .label("Command palette")
                .w_full()
                .max_w(width)
                .max_h(height)
                .clip_rounded(metrics::RADIUS_DIALOG),
        )
        .modal(true, App::close_overlay)
        .on_key_preview(palette_keys)
        .child(search_row(app, palette))
        .child(
            palette_results(app, palette)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(24.0)
                .shrink()
                .min_h(0.0),
        )
        .child(palette_footer(app, palette));
    let top = (window_height * 0.25)
        .min(window_height * 0.9 - 420.0)
        .max(window_height * 0.1);
    vec![
        motion::dialog_backdrop(palette.backdrop("palette/scrim")),
        motion::dialog_surface(
            col()
                .key("palette/layer")
                .absolute(0.0, top)
                .w_full()
                .items_center()
                .px(16.0)
                .child(panel),
        ),
    ]
}

/// The Add project form, under its sidebar button.
pub fn add_project(app: &App, palette: &Palette) -> El {
    let (side, align) = (Side::Bottom, Align::Start);
    let kit = palette.kit();
    let field = TextInput::new(&app.project_path)
        .placeholder("/home/you/code/project")
        .label("Project folder")
        .invalid(app.project_error.is_some())
        .autofocus()
        .on_edit(|app: &mut App| &mut app.project_path)
        .on_submit(|app: &mut App, _: &mut Tx| app.submit_project())
        .build(&kit);
    let mut form = palette
        .popover(
            col()
                .key("add-project")
                .role("dialog")
                .label("Add project")
                .w(340.0)
                .padding(16.0)
                .gap(8.0),
        )
        .anchored_fit("sidebar/add-project", side, align, 8.0)
        .modal(true, App::close_overlay)
        .child(
            text("Add project")
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        )
        .child(
            text("A folder on the server this window is connected to.")
                .font(type_::SMALL)
                .color(palette.muted)
                .wrap(),
        )
        .child(el().w_full().mt(4.0).child(field));
    if let Some(error) = &app.project_error {
        form = form.child(
            text(error.clone())
                .key("add-project/error")
                .role("alert")
                .font(type_::SMALL)
                .color(palette.error)
                .wrap(),
        );
    }
    let form = form.child(
        row()
            .w_full()
            .gap(8.0)
            .mt(4.0)
            .justify_end()
            .child(
                button("add-project/cancel", "Cancel", ButtonLook::Outline, palette)
                    .on_press(App::close_overlay),
            )
            .child(
                button(
                    "add-project/submit",
                    "Add project",
                    ButtonLook::Primary,
                    palette,
                )
                .on_press(App::submit_project),
            ),
    );
    motion::popover_surface(form, side, align)
}

/// `DialogTitle`: `text-xl font-semibold leading-snug`.
pub(crate) const DIALOG_TITLE: TextStyle = TextStyle::new(20.0, 600.0).lh(27.5);

/// One task of the background work dialog: its heading and status, its command, and "Open
/// subagent" when its subagent runs in a local thread.
fn background_task(app: &App, task: &BackgroundTask, palette: &Palette) -> El {
    let key = format!("background-work/{}", task.task_id);
    let mut section = col().key(key.clone()).w_full().gap(8.0).child(
        row()
            .w_full()
            .gap(12.0)
            .child(
                text(task.title.clone())
                    .key(format!("{key}/title"))
                    .font(type_::BODY_MEDIUM)
                    .color(palette.foreground)
                    .wrap_anywhere()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                text(if task.holds { "Waiting" } else { "Running" })
                    .key(format!("{key}/status"))
                    .font(type_::SMALL)
                    .color(palette.muted),
            ),
    );
    if let Some(command) = &task.command {
        section = section.child(
            el().key(format!("{key}/command"))
                .w_full()
                .padding(12.0)
                .radius(metrics::RADIUS_MD)
                .border(1.0, palette.border)
                .fill(palette.surface_muted.alpha(palette.surface_muted.a * 0.2))
                .child(
                    text(command.clone())
                        .font(type_::MONO)
                        .color(palette.foreground)
                        .wrap_anywhere()
                        .selectable(true)
                        .cursor(Cursor::Text)
                        .w_full(),
                ),
        );
    }
    if let Some(child) = task.child_thread_id.clone().filter(|child| {
        app.store
            .read(|state| state.thread_or_archived(child).is_some())
    }) {
        section = section.child(
            row().child(
                button(
                    &format!("{key}/open"),
                    "Open subagent",
                    ButtonLook::Outline,
                    palette,
                )
                .on_press(move |app: &mut App| {
                    app.close_overlay();
                    app.select_thread(&child);
                }),
            ),
        );
    }
    section
}

/// `BackgroundWorkDetails`' dialog: "Background work", then each task (its description, else
/// `Command` or its kind) with whether it holds the run (`Waiting`) or only runs, the command it
/// runs, and "Open subagent" for a subagent in a local thread. Escape, a press outside or the
/// close button closes it.
pub fn background_work(app: &App, palette: &Palette, window_height: f32) -> Vec<El> {
    let Some(work) = app
        .vm
        .conversation
        .as_ref()
        .and_then(|conversation| conversation.background_work.as_ref())
    else {
        return Vec::new();
    };
    let sections = work
        .tasks
        .iter()
        .map(|task| background_task(app, task, palette));
    let dialog = palette
        .dialog(
            col()
                .key("background-work")
                .role("dialog")
                .label("Background work")
                .w_full()
                .max_w(512.0)
                .max_h((window_height - 32.0).max(0.0))
                .clip_rounded(metrics::RADIUS_DIALOG),
        )
        .modal(true, App::close_overlay)
        .child(
            row()
                .key("background-work/header")
                .w_full()
                .px(24.0)
                .pt(24.0)
                .pb(12.0)
                .child(
                    text("Background work")
                        .key("background-work/title")
                        .font(DIALOG_TITLE)
                        .color(palette.foreground)
                        .wrap_anywhere()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        )
        .child(
            col()
                .key("background-work/panel")
                .w_full()
                .px(24.0)
                .pt(4.0)
                .pb(24.0)
                .gap(20.0)
                .scroll(ScrollSpec::default())
                .shrink()
                .min_h(0.0)
                .children(sections),
        )
        .child(
            crate::view::icon_button("background-work/close", "Close", &icons::X, palette)
                .pin(None, Some(8.0), Some(8.0), None)
                .on_press(App::close_overlay),
        );
    vec![
        motion::dialog_backdrop(palette.backdrop("background-work/scrim")),
        motion::dialog_surface(
            col()
                .key("background-work/layer")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .padding(16.0)
                .child(dialog),
        ),
    ]
}

/// The notice toast at the bottom right, while there is one.
pub fn notice(app: &App, palette: &Palette) -> Option<El> {
    let notice = app.vm.notice.as_ref()?;
    let (glyph_icon, ink) = match notice.tone {
        NoticeTone::Info => (&icons::CIRCLE_CHECK, palette.success),
        NoticeTone::Error => (&icons::CIRCLE_X, palette.error),
    };
    let toast = palette
        .popover(
            row()
                .key("notice")
                .role(if notice.tone == NoticeTone::Error {
                    "alert"
                } else {
                    "status"
                })
                .label(notice.text.clone())
                .max_w(420.0)
                .pl(12.0)
                .pr(4.0)
                .py(6.0)
                .gap(10.0)
                .center_y(),
        )
        .child(glyph(glyph_icon, 15.0, ink))
        .child(
            text(notice.text.clone())
                .font(type_::SMALL)
                .color(palette.foreground)
                .wrap()
                .shrink(),
        )
        .child(
            crate::view::icon_button("notice/dismiss", "Dismiss", &icons::X, palette)
                .on_press(App::dismiss_notice),
        );
    let inset = 20.0;
    Some(motion::toast_surface(
        toast.pin(None, None, Some(inset), Some(inset)),
        inset,
    ))
}
