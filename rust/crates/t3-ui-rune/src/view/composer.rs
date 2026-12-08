//! The composer dock: the draft, the model chip with its provider and model picker, the runtime
//! mode chip with its menu, and send / stop.

use rune::{Align, Color, El, ScrollSpec, Side, Tx, col, el, row, text};
use rune_kit::{Kit, TextArea};
use t3_client_runtime::commands::RuntimeMode;

use crate::app::{App, Overlay};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::glyph;
use crate::view::workspace::chat_column;

/// The primary action: a 36-point round send in `--message-action` (a `foreground/12` well
/// while there is nothing to send), or the 32-point destructive Stop with its filled square.
fn send_button(app: &App, palette: &Palette) -> El {
    if app.vm.composer.running {
        return el()
            .key("composer/send")
            .role("button")
            .label("Stop")
            .size(32.0, 32.0)
            .radius(16.0)
            .center()
            .fill(palette.error.alpha(0.9))
            .hover(palette.error)
            .on_press(App::interrupt)
            .child(el().size(8.0, 8.0).radius(1.5).fill(Color::WHITE));
    }
    let ready = !app.draft.text.trim().is_empty() && app.vm.composer.enabled;
    let (fill, ink) = if ready {
        (palette.primary, palette.primary_foreground)
    } else {
        (palette.foreground.alpha(0.12), palette.muted)
    };
    let mut send = el()
        .key("composer/send")
        .role("button")
        .label("Send")
        .size(36.0, 36.0)
        .radius(18.0)
        .center()
        .fill(fill)
        .on_press(App::submit)
        .child(glyph(&icons::ARROW_UP, 16.0, ink));
    if ready {
        send = send
            .hover(palette.primary.alpha(0.9))
            .shadow(1.0, 2.0, palette.primary.alpha(0.24));
    }
    send
}

fn mode_glyph(mode: RuntimeMode) -> &'static rune::Icon {
    match mode {
        RuntimeMode::ApprovalRequired => &icons::SHIELD,
        RuntimeMode::AutoAcceptEdits => &icons::FILE_PEN,
        RuntimeMode::FullAccess => &icons::ZAP,
    }
}

/// A footer control (`ComposerControl`): 28 points, no chrome until hovered or open.
fn chip(key: &str, label: &str, open: bool, palette: &Palette) -> El {
    let mut chip = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .expanded(open)
        .gap(6.0)
        .center_y()
        .px(8.0)
        .h(28.0)
        .radius(metrics::RADIUS_MD)
        .hover(palette.accent);
    if open {
        chip = chip.fill(palette.accent);
    }
    chip
}

/// `--chat-composer-outline`: black at 8% on light, white at 5% on dark.
fn outline(palette: &Palette) -> Color {
    if palette.dark {
        Color::WHITE.alpha(0.05)
    } else {
        Color::BLACK.alpha(0.08)
    }
}

/// The composer card.
pub fn composer(app: &App, kit: &Kit, palette: &Palette) -> El {
    let editor = TextArea::new(&app.draft)
        .placeholder(app.vm.composer.placeholder.clone())
        .label("Message")
        .plain()
        .width(None)
        .auto_grow(2, 8)
        .on_edit(|app: &mut App| &mut app.draft)
        .on_submit(|app: &mut App, _: &mut Tx| app.submit())
        .build(kit);
    let composer = &app.vm.composer;
    let has_thread = app.vm.conversation.is_some();
    let control_ink = palette.foreground.alpha(0.8);
    let mode = chip(
        "composer/mode",
        &format!("Runtime mode: {}", composer.runtime_mode.label()),
        app.overlay == Overlay::RuntimeMode,
        palette,
    )
    .pl(6.0)
    .child(glyph(
        mode_glyph(composer.runtime_mode),
        16.0,
        palette.muted,
    ))
    .child(
        text(composer.runtime_mode.label())
            .font(type_::BODY_MEDIUM)
            .color(control_ink),
    );
    let picked = app.ui.model_choice.is_some();
    let model = chip(
        "composer/model",
        &format!("Model: {}", composer.model_label),
        app.overlay == Overlay::ModelPicker,
        palette,
    )
    .pr(4.0)
    .child(glyph(&icons::REPLAY, 16.0, palette.warning))
    .child(
        text(composer.model_label.clone())
            .font(type_::BODY_MEDIUM)
            .color(control_ink)
            .truncate()
            .shrink(),
    )
    .child(glyph(
        &icons::CHEVRON_DOWN,
        14.0,
        if picked {
            palette.primary
        } else {
            palette.muted
        },
    ));
    let (mode, model) = if has_thread {
        (
            mode.on_press(|app: &mut App| app.toggle_overlay(Overlay::RuntimeMode)),
            model.on_press(|app: &mut App| app.toggle_overlay(Overlay::ModelPicker)),
        )
    } else {
        (mode.opacity(0.64), model)
    };
    let footer = row()
        .w_full()
        .px(8.0)
        .pb(8.0)
        .gap(8.0)
        .center_y()
        .child(crate::view::icon_button(
            "composer/attach",
            "Attach files",
            &icons::PAPERCLIP,
            palette,
        ))
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .center_y()
                .justify_end()
                .child(mode)
                .child(model),
        )
        .child(send_button(app, palette));
    let mut card = col()
        .key("composer")
        .w_full()
        .padding(1.0)
        .radius(16.0)
        .fill(palette.card)
        .border(1.0, outline(palette))
        .child(el().w_full().px(16.0).pt(16.0).pb(8.0).child(editor))
        .child(footer);
    if !palette.dark {
        card = card.shadow(1.0, 2.0, Color::BLACK.alpha(0.05));
    }
    chat_column(card).pb(20.0)
}

fn menu_row(key: String, selected: bool, palette: &Palette) -> El {
    let mut item = row()
        .key(key)
        .role("menuitemradio")
        .checked(selected)
        .w_full()
        .min_h(32.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(7.0)
        .hover(palette.row_hover);
    if selected {
        item = item.fill(palette.accent);
    }
    item
}

fn check(selected: bool, palette: &Palette) -> El {
    if selected {
        glyph(&icons::CHECK, 14.0, palette.primary)
    } else {
        el().size(14.0, 14.0)
    }
}

/// A popover panel anchored to `anchor`, dismissed by Escape or a press outside.
fn popover(
    key: &str,
    label: &str,
    anchor: &str,
    side: Side,
    align: Align,
    palette: &Palette,
) -> El {
    palette
        .popover(
            col()
                .key(key.to_owned())
                .role("menu")
                .label(label.to_owned())
                .padding(6.0)
                .gap(2.0),
        )
        .anchored_fit(anchor.to_owned(), side, align, 8.0)
        .modal(true, App::close_overlay)
}

fn group_rows(group: &t3_client_runtime::view_model::ModelGroup, palette: &Palette) -> Vec<El> {
    let ready = group.status == "ready";
    let status = if group.status.is_empty() {
        "unknown".to_owned()
    } else {
        group.status.clone()
    };
    let mut rows = vec![
        row()
            .px(10.0)
            .pt(6.0)
            .pb(4.0)
            .gap(8.0)
            .center_y()
            .child(
                text(group.label.clone())
                    .font(type_::LABEL)
                    .color(palette.muted)
                    .grow(1.0),
            )
            .child(
                row()
                    .gap(5.0)
                    .center_y()
                    .child(el().size(6.0, 6.0).radius(3.0).fill(if ready {
                        palette.success
                    } else {
                        palette.warning
                    }))
                    .child(text(status).font(type_::SMALL).color(palette.secondary)),
            ),
    ];
    if group.models.is_empty() {
        rows.push(
            text("This provider lists no models.")
                .font(type_::SMALL)
                .color(palette.secondary)
                .px(10.0)
                .py(6.0),
        );
    }
    for option in &group.models {
        let selection = option.selection.clone();
        rows.push(
            menu_row(
                format!(
                    "model/{}/{}",
                    option.selection.instance_id, option.selection.model
                ),
                option.selected,
                palette,
            )
            .label(option.name.clone())
            .on_press(move |app: &mut App| app.pick_model(selection.clone()))
            .child(glyph(&icons::REPLAY, 14.0, palette.warning))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(option.name.clone())
                            .font(type_::BODY)
                            .color(palette.foreground)
                            .truncate(),
                    )
                    .child(
                        text(option.selection.model.clone())
                            .font(type_::MONO_SMALL)
                            .color(palette.secondary)
                            .truncate(),
                    ),
            )
            .child(check(option.selected, palette)),
        );
    }
    rows
}

fn picker_footer(palette: &Palette) -> El {
    row()
        .w_full()
        .mt(4.0)
        .pt(6.0)
        .px(10.0)
        .pb(2.0)
        .gap(8.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.border)
        .child(
            text("Applies to your next message")
                .font(type_::SMALL)
                .color(palette.secondary)
                .grow(1.0),
        )
        .child(
            row()
                .key("model/refresh")
                .role("button")
                .label("Refresh providers")
                .gap(5.0)
                .h(24.0)
                .px(8.0)
                .center_y()
                .radius(6.0)
                .hover(palette.accent)
                .on_press(App::refresh_providers)
                .child(glyph(&icons::REFRESH, 12.0, palette.muted))
                .child(
                    text("Refresh")
                        .font(type_::SMALL_MEDIUM)
                        .color(palette.muted),
                ),
        )
}

/// The provider and model picker, above the model chip.
pub fn model_picker(app: &App, palette: &Palette) -> El {
    let mut list = col().w_full().gap(2.0);
    if app.vm.composer.model_groups.is_empty() {
        list = list.child(
            text("No provider is ready.")
                .font(type_::SMALL)
                .color(palette.muted)
                .padding(10.0),
        );
    }
    for group in &app.vm.composer.model_groups {
        list = list.children(group_rows(group, palette));
    }
    popover(
        "model-picker",
        "Choose a model",
        "composer/model",
        Side::Top,
        Align::End,
        palette,
    )
    .w(300.0)
    .child(
        list.scroll(ScrollSpec::default())
            .shrink()
            .min_h(0.0)
            .max_h(320.0),
    )
    .child(picker_footer(palette))
}

/// The runtime mode menu, above its chip.
pub fn mode_menu(app: &App, palette: &Palette) -> El {
    let current = app.vm.composer.runtime_mode;
    let mut menu = popover(
        "mode-menu",
        "Runtime mode",
        "composer/mode",
        Side::Top,
        Align::Start,
        palette,
    )
    .w(300.0);
    for mode in RuntimeMode::ALL {
        let detail = match mode {
            RuntimeMode::ApprovalRequired => "Ask before every command and edit",
            RuntimeMode::AutoAcceptEdits => "Edit files freely, ask before commands",
            RuntimeMode::FullAccess => "Run commands and edit without asking",
        };
        menu = menu.child(
            menu_row(format!("mode/{}", mode.as_str()), mode == current, palette)
                .label(mode.label())
                .py(6.0)
                .on_press(move |app: &mut App| app.set_runtime_mode(mode))
                .child(glyph(mode_glyph(mode), 15.0, palette.muted))
                .child(
                    col()
                        .grow(1.0)
                        .gap(1.0)
                        .child(
                            text(mode.label())
                                .font(type_::BODY_MEDIUM)
                                .color(palette.foreground),
                        )
                        .child(text(detail).font(type_::SMALL).color(palette.muted)),
                )
                .child(check(mode == current, palette)),
        );
    }
    menu
}
