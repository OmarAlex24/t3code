//! Window overlays: the command palette, the Add project form and the notice toast.

use rune::{Align, El, Key, KeyEvent, ScrollSpec, Side, Tx, col, el, row, text};
use rune_kit::TextInput;
use t3_client_runtime::store::NoticeTone;
use t3_client_runtime::view_model::palette::{PaletteAction, PaletteItem};

use crate::app::App;
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::{ButtonLook, button, glyph, kbd, parts};

fn action_glyph(action: &PaletteAction) -> &'static rune::Icon {
    match action {
        PaletteAction::OpenThread(_) => &icons::MESSAGE,
        PaletteAction::NewThread | PaletteAction::NewThreadIn(_) => &icons::SQUARE_PEN,
        PaletteAction::AddProject => &icons::FOLDER_PLUS,
        PaletteAction::ToggleTheme => &icons::SUN_MOON,
        PaletteAction::ToggleTerminal => &icons::PANEL_BOTTOM,
        PaletteAction::ToggleInspector => &icons::PANEL_RIGHT,
        PaletteAction::OpenSettings => &icons::SETTINGS,
        PaletteAction::Reconnect => &icons::REFRESH,
        PaletteAction::OpenGit => &icons::GIT_BRANCH,
        PaletteAction::OpenMcp => &parts::PLUG,
        PaletteAction::OpenKeybindings => &parts::KEYBOARD,
        PaletteAction::OpenEnvironments => &parts::LAPTOP,
    }
}

fn palette_row(index: usize, item: &PaletteItem, active: bool, palette: &Palette) -> El {
    let action = item.action.clone();
    let mut entry = row()
        .key(format!("palette/{}", item.key))
        .role("option")
        .label(item.title.clone())
        .checked(active)
        .w_full()
        .h(36.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .hover(palette.row_hover)
        .on_press(move |app: &mut App| {
            app.palette_index = index;
            app.run_palette_action(&action);
        })
        .child(glyph(action_glyph(&item.action), 15.0, palette.muted))
        .child(
            text(item.title.clone())
                .font(type_::BODY)
                .color(palette.foreground)
                .truncate()
                .shrink(),
        );
    if !item.detail.is_empty() {
        entry = entry.child(
            text(item.detail.clone())
                .font(type_::SMALL)
                .color(palette.secondary)
                .truncate()
                .shrink(),
        );
    }
    entry = entry.child(el().grow(1.0));
    if let Some(shortcut) = item.shortcut {
        entry = entry.child(kbd(shortcut, palette));
    }
    if active {
        entry = entry.fill(palette.accent);
    }
    entry
}

fn palette_keys(app: &mut App, event: &KeyEvent, _: &mut Tx) -> bool {
    match event.key {
        Key::Down => app.palette_move(1),
        Key::Up => app.palette_move(-1),
        Key::Enter => app.palette_activate(),
        _ => return false,
    }
    true
}

fn palette_results(app: &App, palette: &Palette) -> El {
    let mut results = col()
        .key("palette/results")
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(1.0);
    let mut section = None;
    for (index, item) in app.palette_items.iter().enumerate() {
        if section != Some(item.section) {
            section = Some(item.section);
            results = results.child(
                text(item.section.label())
                    .font(type_::LABEL)
                    .color(palette.muted)
                    .px(10.0)
                    .pt(if index == 0 { 4.0 } else { 10.0 })
                    .pb(4.0),
            );
        }
        results = results.child(palette_row(
            index,
            item,
            index == app.palette_index,
            palette,
        ));
    }
    if app.palette_items.is_empty() {
        results = results.child(
            text("Nothing matches.")
                .key("palette/empty")
                .font(type_::BODY)
                .color(palette.muted)
                .px(10.0)
                .py(18.0),
        );
    }
    results
}

fn hint(keys: &str, words: &str, palette: &Palette) -> El {
    row().gap(6.0).center_y().child(kbd(keys, palette)).child(
        text(words.to_owned())
            .font(type_::SMALL)
            .color(palette.muted),
    )
}

fn palette_footer(palette: &Palette) -> El {
    row()
        .w_full()
        .h(40.0)
        .px(16.0)
        .gap(14.0)
        .center_y()
        .fill(palette.foreground.alpha(0.025))
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.foreground.alpha(0.07))
        .child(hint("↑↓", "Navigate", palette))
        .child(hint("Enter", "Open", palette))
        .child(el().grow(1.0))
        .child(hint("Esc", "Close", palette))
}

/// The command palette: a dimmed window with the search panel a quarter of the way down
/// (`CommandDialogViewport`: `max(min(25vh, 90vh - 26.25rem), 10vh)`).
pub fn palette(app: &App, palette: &Palette, window_height: f32) -> Vec<El> {
    let kit = palette.kit();
    let search = TextInput::new(&app.palette_query)
        .placeholder("Search threads, projects and actions")
        .label("Command palette search")
        .plain()
        .width(None)
        .autofocus()
        .on_edit(|app: &mut App| &mut app.palette_query)
        .on_change(|app: &mut App, _: &mut Tx| app.palette_edited())
        .on_submit(|app: &mut App, _: &mut Tx| app.palette_activate())
        .build(&kit);
    let (width, height) = metrics::PALETTE_SIZE;
    let panel = palette
        .popover(
            col()
                .key("palette")
                .role("dialog")
                .label("Command palette")
                .w_full()
                .max_w(width)
                .max_h(height)
                .clip_rounded(metrics::RADIUS_LG + 4.0),
        )
        .radius(metrics::RADIUS_LG + 4.0)
        .modal(true, App::close_overlay)
        .on_key_preview(palette_keys)
        .child(
            row()
                .w_full()
                .h(52.0)
                .px(16.0)
                .gap(10.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
                .child(glyph(&icons::SEARCH, 16.0, palette.muted))
                .child(el().grow(1.0).min_w(0.0).child(search)),
        )
        .child(
            palette_results(app, palette)
                .scroll(ScrollSpec::default())
                .shrink()
                .min_h(0.0),
        )
        .child(palette_footer(palette));
    vec![
        el().key("palette/scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(palette.scrim)
            .a11y_hidden(),
        col()
            .key("palette/layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .items_center()
            .px(16.0)
            .pt((window_height * 0.25)
                .min(window_height * 0.9 - height)
                .max(window_height * 0.1))
            .child(panel),
    ]
}

/// The Add project form, under its sidebar button.
pub fn add_project(app: &App, palette: &Palette) -> El {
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
                .padding(14.0)
                .gap(10.0),
        )
        .anchored_fit("sidebar/add-project", Side::Bottom, Align::Start, 8.0)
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
        .child(field);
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
    form.child(
        row()
            .w_full()
            .gap(8.0)
            .justify_end()
            .child(
                button("add-project/cancel", "Cancel", ButtonLook::Ghost, palette)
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
    )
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
    Some(toast.pin(None, None, Some(20.0), Some(20.0)))
}
