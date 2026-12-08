//! Window overlays: the command palette, the Add project form and the notice toast.

use rune::{Align, El, Key, KeyEvent, ScrollSpec, Side, Spring, Tx, col, el, row, text};
use rune_kit::TextInput;
use t3_client_runtime::store::NoticeTone;
use t3_client_runtime::view_model::palette::{PaletteAction, PaletteItem};

use crate::app::App;
use crate::theme::{Palette, metrics, type_};
use crate::view::{ButtonLook, MAC, button, glyph, parts, shortcut_label};
use crate::{icons, motion};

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
        .min_h(32.0)
        .px(8.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
        .on_press(move |app: &mut App| {
            app.palette_index = index;
            app.run_palette_action(&action);
        })
        .child(glyph(action_glyph(&item.action), 16.0, palette.icon_muted))
        .child(
            text(item.title.clone())
                .font(type_::BODY)
                .color(if active {
                    palette.accent_foreground
                } else {
                    palette.foreground
                })
                .truncate()
                .shrink(),
        );
    if !item.detail.is_empty() {
        entry = entry.child(
            text(item.detail.clone())
                .font(type_::SMALL)
                .color(palette.muted.alpha(0.7))
                .truncate()
                .shrink(),
        );
    }
    entry = entry.child(el().grow(1.0));
    if let Some(shortcut) = item.shortcut {
        entry = entry.child(
            text(shortcut_label(shortcut, MAC))
                .font(type_::SMALL_MEDIUM)
                .color(palette.secondary),
        );
    }
    if active {
        motion::hover_surface(entry.fill(palette.accent), palette.accent)
    } else {
        motion::hover_surface(entry, palette.wash(0.09))
    }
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

/// The highlight follows the arrow keys at once, as the web's `data-highlighted` row does.
fn palette_results(app: &App, palette: &Palette) -> El {
    let mut results = col()
        .key("palette/results")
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
                    .mt(if index == 0 { 0.0 } else { 4.0 }),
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
            text("No matching commands, threads or projects.")
                .key("palette/empty")
                .font(type_::BODY)
                .color(palette.muted)
                .align(Align::Center)
                .w_full()
                .py(24.0),
        );
    }
    results
}

/// The footer's keycaps (`CommandFooter`): the foreground's 8% wash, foreground ink.
fn footer_key(keys: &str, palette: &Palette) -> El {
    el().px(4.0)
        .h(20.0)
        .min_w(20.0)
        .center()
        .radius(metrics::RADIUS_SM)
        .fill(palette.wash(0.08))
        .child(
            text(keys.to_owned())
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        )
}

fn hint(keys: &[&str], words: &str, palette: &Palette) -> El {
    row()
        .gap(4.0)
        .center_y()
        .children(keys.iter().map(|key| footer_key(key, palette)))
        .child(
            text(words.to_owned())
                .font(type_::BODY_MEDIUM)
                .color(palette.muted)
                .ml(2.0),
        )
}

fn palette_footer(palette: &Palette) -> El {
    row()
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .fill(palette.wash(0.025))
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.wash(0.07))
        .child(hint(&["↑", "↓"], "Navigate", palette))
        .child(hint(&["Enter"], "Open", palette))
        .child(hint(&["Esc"], "Close", palette))
}

/// The command palette (`ui/command.tsx`): the glass dialog a quarter of the way down
/// (`CommandDialogViewport`: `max(min(25vh, 90vh - 26.25rem), 10vh)`), a borderless search
/// field, grouped results and the keycap footer. Its layer wraps the dialog, so the dialog's
/// scale-in pivots on the dialog's own centre.
pub fn palette(app: &App, palette: &Palette, window_height: f32) -> Vec<El> {
    let kit = palette.kit();
    let search = TextInput::new(&app.palette_query)
        .placeholder("Search commands, threads and projects…")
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
        .child(
            row().w_full().px(8.0).py(6.0).child(
                row()
                    .w_full()
                    .h(34.0)
                    .px(12.0)
                    .gap(10.0)
                    .center_y()
                    .child(glyph(&icons::SEARCH, 16.0, palette.icon_muted))
                    .child(el().grow(1.0).min_w(0.0).child(search)),
            ),
        )
        .child(
            palette_results(app, palette)
                .scroll(ScrollSpec::default())
                .shrink()
                .min_h(0.0),
        )
        .child(palette_footer(palette));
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
