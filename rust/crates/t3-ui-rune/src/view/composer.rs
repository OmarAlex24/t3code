//! The composer dock: the images the next message carries, the draft with its `@` / `$` / `/`
//! suggestions and the inline chips naming its images, the model trigger with its picker, the
//! permissions chip with its menu, and send / stop.

use std::collections::HashMap;
use std::sync::PoisonError;

use rune::{
    Color, Cursor, El, Key, KeyEvent, PillStyle, Pixels, SurfaceFit, TextStyle, Tx, col, el, row,
    text,
};
use rune_kit::{Kit, TextArea, TextAreaMetrics};
use t3_client_runtime::commands::{DispatchMode, RuntimeMode};

use crate::app::{App, Overlay, StopPhase};
use crate::attachments::{ComposerImage, THUMBNAIL};
use crate::icons;
use crate::motion::TRANSITION;
use crate::theme::{Palette, metrics, type_};
use crate::view::workspace::chat_column;
use crate::view::{composer_mentions, glyph, model_picker};

/// `StopGenerationButton`: the 32-point destructive circle with its filled 8-point square. Once
/// pressed it shows disabled as "Stopping" until its run ends, or for at most ten seconds.
fn stop_button(phase: StopPhase, palette: &Palette) -> El {
    let pending = phase == StopPhase::Pending;
    let stop = el()
        .key("composer/stop")
        .role("button")
        .label(if pending {
            "Stopping"
        } else {
            "Stop generation"
        })
        .help(if pending { "Stopping…" } else { "Interrupt" })
        .size(32.0, 32.0)
        .radius(16.0)
        .center()
        .fill(palette.destructive.alpha(0.9))
        .shadow(1.0, 2.0, palette.destructive.alpha(0.24))
        .child(el().size(8.0, 8.0).radius(1.5).fill(Color::WHITE));
    if pending {
        return stop.disabled(true).opacity(0.64);
    }
    stop.cursor(Cursor::Pointer)
        .hover_fill(palette.destructive)
        .hover_motion(TRANSITION, TRANSITION)
        .on_press(App::interrupt)
}

/// The send button (`ComposerPrimaryActions`' submit): a 32-point round `--message-action`
/// (a `foreground/12` well while there is nothing to send). While a run goes it steers it
/// (`CornerUpRight`) or queues behind it (`ListPlus`), as Settings → Follow-up behavior says.
fn send_button(app: &App, palette: &Palette) -> El {
    let mode = app.dispatch_mode(false);
    let (label, glyph_icon) = match mode {
        DispatchMode::Auto => ("Submit message", &icons::ARROW_UP),
        DispatchMode::Steer => ("Steer message", &icons::CORNER_UP_RIGHT),
        DispatchMode::Queue => ("Queue message", &icons::LIST_PLUS),
    };
    // The other way is `⌘`/`Ctrl`+Enter here: a press carries no modifiers.
    let other = crate::view::shortcut_label("Mod+Enter", app.mac);
    let help = match (mode, app.vm.composer.can_steer) {
        (DispatchMode::Steer, true) => format!("Click to steer, {other} to queue"),
        (DispatchMode::Queue, true) => format!("Click to queue, {other} to steer"),
        _ => label.to_owned(),
    };
    let send = el()
        .key("composer/send")
        .role("button")
        .label(label)
        .help(help)
        .size(32.0, 32.0)
        .radius(16.0)
        .center();
    let enabled = app.can_send();
    let send = round_action(send, enabled, glyph_icon, palette);
    if enabled {
        send.on_press(App::submit)
    } else {
        send
    }
}

/// A round primary action's chrome (`--message-action`): the primary fill while it can act,
/// else a disabled `foreground/12` well.
pub(crate) fn round_action(
    control: El,
    enabled: bool,
    glyph_icon: &'static rune::Icon,
    palette: &Palette,
) -> El {
    if !enabled {
        return control
            .fill(palette.foreground.alpha(0.12))
            .disabled(true)
            .cursor(Cursor::NotAllowed)
            .child(glyph(glyph_icon, 16.0, palette.muted));
    }
    control
        .fill(palette.primary)
        .hover_fill(palette.primary_hover)
        .hover_motion(TRANSITION, TRANSITION)
        .press_scale(0.97)
        .press_motion(TRANSITION, TRANSITION)
        .shadow(1.0, 2.0, palette.primary.alpha(0.24))
        .cursor(Cursor::Pointer)
        .child(glyph(glyph_icon, 16.0, palette.primary_foreground))
}

/// `ComposerSpeechButton` before Send: a ghost `icon-sm` Lucide `mic`. This client records no
/// voice yet, so a press says so instead of starting dictation.
fn mic_button(palette: &Palette) -> El {
    crate::view::icon_button("composer/mic", "Start voice input", &icons::MIC, palette)
        .help("Start voice input")
        .hit()
        .cursor(Cursor::Pointer)
        .on_press(|app: &mut App| {
            app.store.update(|state| {
                state.push_notice(
                    t3_client_runtime::store::NoticeTone::Info,
                    "Voice input is not available in this client yet.",
                );
            });
        })
}

/// `ComposerPrimaryActions`: Stop alone while a run can be stopped and nothing is typed; else
/// send, with Stop kept at the right edge while a stop is still settling.
fn primary_actions(app: &App, palette: &Palette) -> Vec<El> {
    let phase = app.stop_phase();
    let composer = &app.vm.composer;
    let can_interrupt = composer.running && composer.run_id.is_some();
    let stopping = phase != StopPhase::Idle;
    if (can_interrupt || stopping) && !app.has_sendable_content() {
        return vec![stop_button(phase, palette)];
    }
    let mut actions = vec![send_button(app, palette)];
    if stopping {
        actions.push(stop_button(phase, palette));
    }
    actions
}

/// `⌘`/`Ctrl`+Enter sends the other way while a run goes: a queue where Enter steers.
fn alternate_submit(app: &mut App, event: &KeyEvent) -> bool {
    let held = if app.mac {
        event.mods.cmd
    } else {
        event.mods.ctrl
    };
    if event.key != Key::Enter || !held || event.mods.shift || app.draft.is_composing() {
        return false;
    }
    app.submit_as(true);
    true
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
                .font(palette.ui(type_::BODY_MEDIUM))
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

/// One attached image (`ComposerAttachmentMediaRow`'s tile): a 64-point rounded thumbnail in an
/// `--border` hairline, with the `media-close` remove button in its top-right corner.
fn thumbnail(image: &ComposerImage, palette: &Palette) -> El {
    let key = image.key;
    let name = &image.attachment.name;
    let remove = el()
        .key(format!("composer/attachment/{key}/remove"))
        .role("button")
        .label(format!("Remove {name}"))
        .size(20.0, 20.0)
        .radius(10.0)
        .center()
        .cursor(Cursor::Pointer)
        .fill(Color::BLACK.alpha(0.65))
        .hover_fill(Color::BLACK.alpha(0.8))
        .hover_motion(TRANSITION, TRANSITION)
        .border(1.0, Color::WHITE.alpha(0.2))
        .shadow(1.0, 2.0, Color::BLACK.alpha(0.12))
        .on_press_tx(move |app: &mut App, tx: &mut Tx| {
            tx.instant();
            app.remove_image(key);
        })
        .child(glyph(&icons::X, 12.0, Color::WHITE));
    el().key(format!("composer/attachment/{key}"))
        .label(name.clone())
        .size(THUMBNAIL, THUMBNAIL)
        .radius(8.0)
        .fill(palette.background)
        .border(1.0, palette.border.alpha(0.8))
        .pixels_fit(image.thumbnail.pixels(), SurfaceFit::Fill)
        .child(remove.pin(None, Some(4.0), Some(4.0), None))
}

/// The row of attached images above the draft.
fn attachment_strip(app: &App, palette: &Palette) -> Option<El> {
    if app.attachments.is_empty() {
        return None;
    }
    Some(
        row()
            .key("composer/attachments")
            .w_full()
            .px(16.0)
            .pt(16.0)
            .gap(8.0)
            .flex_wrap()
            .children(
                app.attachments
                    .images
                    .iter()
                    .map(|image| thumbnail(image, palette)),
            ),
    )
}

/// `--chat-composer-outline`: black at 8% on light, white at 5% on dark.
pub(crate) fn outline(palette: &Palette) -> Color {
    if palette.dark {
        Color::WHITE.alpha(0.05)
    } else {
        Color::BLACK.alpha(0.08)
    }
}

/// The thumbnails of the draft's image chips, by chip id, once each has decoded.
fn chip_thumbnails(app: &App) -> HashMap<String, Pixels> {
    let mut thumbnails = app
        .chip_thumbnails
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    app.attachments
        .images
        .iter()
        .filter_map(|image| {
            let id = image.attachment.context_id();
            let pixels = thumbnails.get(&id, &image.thumbnail)?;
            Some((id, pixels))
        })
        .collect()
}

/// An image chip in the draft (`ImageChipButton` in the composer): no chip of its own, its
/// thumbnail and label in `--context-chip-image` ink, set in the line like a word.
fn chip_style(ink: Color) -> PillStyle {
    PillStyle::new()
        .bg(Color::TRANSPARENT)
        .fg(ink)
        .radius(2.0)
        .pad_x(0.0)
        .margin_x(0.0)
}

/// Whether a draft chip cites a response (`response_<messageId>`), not an image.
fn is_reply_chip(id: &str) -> bool {
    id.starts_with("response")
}

/// The prompt's type (`ComposerPromptEditor`): `--font-size-prompt` (`text-sm`) at
/// `leading-relaxed` in `--font-composer`, where Rune Kit's field would set 13 on a 17.5 line.
const PROMPT: TextStyle = TextStyle::new(14.0, 400.0).lh(22.75);

/// `kit` with its text area set in the prompt's type.
fn prompt_kit(kit: &Kit, palette: &Palette) -> Kit {
    let mut kit = kit.clone();
    kit.metrics.text_area = Some(TextAreaMetrics {
        style: palette.composer(PROMPT),
        ..TextAreaMetrics::kit(&kit)
    });
    kit
}

/// The composer card.
/// `lane` is the chat column's end inset ([`chat_column`]).
pub fn composer(app: &App, kit: &Kit, palette: &Palette, lane: f32) -> El {
    let kit = &prompt_kit(kit, palette);
    let chip_ink = crate::view::links::image_ink(palette);
    let reply_ink = palette.muted;
    let thumbnails = chip_thumbnails(app);
    let editor = TextArea::new(&app.draft)
        .placeholder(app.vm.composer.placeholder.clone())
        .label("Message")
        .plain()
        .width(None)
        .auto_grow(2, 8)
        .animate_edit_layout()
        .on_edit(|app: &mut App| &mut app.draft)
        .on_change(|app: &mut App, _: &mut Tx| app.composer_edited())
        .on_key_preview(|app: &mut App, event: &KeyEvent, tx: &mut Tx| {
            composer_mentions::keys(app, event, tx) || alternate_submit(app, event)
        })
        .on_submit(|app: &mut App, _: &mut Tx| app.submit())
        .on_input_paste(|app: &mut App, content, tx: &mut Tx| {
            // The web composer grows at once and the tile simply appears. The read lands a frame
            // after the keystroke, whose commit springs unless its motion is none: the card then
            // slid up under the strip, which covered the draft for a dozen frames.
            let pasted = app.paste_images(content);
            if pasted {
                tx.motion(rune::Spring::NONE);
            }
            pasted
        })
        .pill_style(move |id| {
            chip_style(if is_reply_chip(id) {
                reply_ink
            } else {
                chip_ink
            })
        })
        .pill_image(move |id| thumbnails.get(id).cloned())
        .pill_icon(|id| {
            Some(if is_reply_chip(id) {
                &icons::REPLY
            } else {
                &icons::IMAGE
            })
        })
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
            .cursor(Cursor::Pointer)
            .on_press(|app: &mut App| app.attachments.pick()),
        )
        .child(controls)
        .child(mic_button(palette))
        .children(primary_actions(app, palette));
    let mut card = col()
        .key("composer")
        .w_full()
        .padding(1.0)
        .radius(16.0)
        .fill(palette.card)
        .border(1.0, outline(palette))
        .children(attachment_strip(app, palette))
        .child(
            el().key("composer/editor")
                .w_full()
                .px(16.0)
                .pt(if app.attachments.is_empty() {
                    16.0
                } else {
                    12.0
                })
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
    chat_column(col().w_full().child(strip).child(card), palette, lane).pb(20.0)
}
