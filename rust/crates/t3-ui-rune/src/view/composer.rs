//! The composer dock: the draft with its `@` / `$` / `/` suggestions, the model trigger with its
//! picker, the permissions chip with its menu, and send / stop.

use rune::{Color, Cursor, El, Tx, col, el, row, text};
use rune_kit::{Kit, TextArea};
use t3_client_runtime::commands::RuntimeMode;

use crate::app::{App, Overlay};
use crate::icons;
use crate::motion::TRANSITION;
use crate::theme::{Palette, metrics, type_};
use crate::view::workspace::chat_column;
use crate::view::{composer_mentions, glyph, model_picker};

/// The primary action (`ComposerPrimaryActions`): a 32-point round send in `--message-action`
/// (a `foreground/12` well while there is nothing to send), or the 32-point destructive Stop
/// with its filled square.
fn send_button(app: &App, palette: &Palette) -> El {
    if app.vm.composer.running {
        return el()
            .key("composer/send")
            .role("button")
            .label("Stop generation")
            .size(32.0, 32.0)
            .radius(16.0)
            .center()
            .cursor(Cursor::Pointer)
            .fill(palette.error.alpha(0.9))
            .hover_fill(palette.error)
            .hover_motion(TRANSITION, TRANSITION)
            .shadow(1.0, 2.0, palette.error.alpha(0.24))
            .on_press(App::interrupt)
            .child(el().size(8.0, 8.0).radius(1.5).fill(Color::WHITE));
    }
    let ready = !app.draft.text.trim().is_empty() && app.vm.composer.enabled;
    let send = el()
        .key("composer/send")
        .role("button")
        .label("Send")
        .size(32.0, 32.0)
        .radius(16.0)
        .center();
    if !ready {
        return send
            .fill(palette.foreground.alpha(0.12))
            .disabled(true)
            .cursor(Cursor::NotAllowed)
            .child(glyph(&icons::ARROW_UP, 16.0, palette.muted));
    }
    send.fill(palette.primary)
        .hover_fill(palette.primary_hover)
        .hover_motion(TRANSITION, TRANSITION)
        .press_scale(0.97)
        .press_motion(TRANSITION, TRANSITION)
        .shadow(1.0, 2.0, palette.primary.alpha(0.24))
        .cursor(Cursor::Pointer)
        .on_press(App::submit)
        .child(glyph(&icons::ARROW_UP, 16.0, palette.primary_foreground))
}

/// The permissions chip (`ComposerFooterModeControls`): shown while the thread's mode differs
/// from the default one, its glyph in the label's ink then.
fn mode_chip(app: &App, palette: &Palette) -> Option<El> {
    let providers = &app.vm.settings.providers;
    let provider = app.vm.composer.model.as_ref().and_then(|model| {
        providers
            .iter()
            .find(|provider| provider.instance_id == model.instance_id)
    });
    let (_, mode) = model_picker::compatible_modes(provider, app.vm.composer.runtime_mode);
    let default = app.store.read(|state| {
        state
            .settings()
            .and_then(|settings| RuntimeMode::parse(&settings.default_runtime_mode))
    });
    if default == Some(mode) {
        return None;
    }
    let open = app.overlay == Overlay::RuntimeMode;
    let ink = palette.foreground.alpha(0.8);
    let mut chip = row()
        .key("composer/mode")
        .role("button")
        .label(format!("Permissions: {}", mode.label()))
        .expanded(open)
        .h(metrics::CONTROL_HEIGHT_SM)
        .pl(6.0)
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
        .hover_group()
        .child(glyph(model_picker::mode_icon(mode), 16.0, ink).group_color(palette.foreground))
        .child(
            text(mode.label())
                .font(type_::BODY_MEDIUM)
                .color(ink)
                .group_color(palette.foreground),
        );
    if app.vm.conversation.is_none() {
        return Some(chip.opacity(0.64).disabled(true).cursor(Cursor::NotAllowed));
    }
    chip = chip
        .cursor(Cursor::Pointer)
        .hover_fill(palette.accent)
        .press_fill(palette.accent)
        .on_press(|app: &mut App| app.toggle_overlay(Overlay::RuntimeMode));
    if open {
        chip = chip.fill(palette.accent);
    }
    Some(chip)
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
        .animate_edit_layout()
        .on_edit(|app: &mut App| &mut app.draft)
        .on_change(|app: &mut App, _: &mut Tx| app.composer_edited())
        .on_key_preview(composer_mentions::keys)
        .on_submit(|app: &mut App, _: &mut Tx| app.submit())
        .build(kit);
    let has_thread = app.vm.conversation.is_some();
    let controls = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .center_y()
        .justify_end()
        .child(model_picker::trigger(app, has_thread, palette))
        .children(mode_chip(app, palette));
    let footer = row()
        .w_full()
        .px(8.0)
        .pb(8.0)
        .gap(8.0)
        .center_y()
        .child(
            crate::view::icon_button(
                "composer/attach",
                "Attach files",
                &icons::PAPERCLIP,
                palette,
            )
            .hit()
            .cursor(Cursor::Pointer),
        )
        .child(controls)
        .child(send_button(app, palette));
    let mut card = col()
        .key("composer")
        .w_full()
        .padding(1.0)
        .radius(16.0)
        .fill(palette.card)
        .border(1.0, outline(palette))
        .child(
            el().key("composer/editor")
                .w_full()
                .px(16.0)
                .pt(16.0)
                .pb(8.0)
                .child(editor),
        )
        .child(footer);
    if !palette.dark {
        card = card.shadow(1.0, 2.0, Color::BLACK.alpha(0.05));
    }
    // The drawer hangs from a zero-height strip above the card, so it floats over the timeline
    // and the card, later in the tree, paints over its tucked-in bottom.
    let strip = el()
        .w_full()
        .h(0.0)
        .children(composer_mentions::drawer(app, palette));
    chat_column(col().w_full().child(strip).child(card), palette).pb(20.0)
}
