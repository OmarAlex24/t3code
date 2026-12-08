//! The workspace shell's views: pure functions of the [`crate::app::App`] state.

pub mod composer;
pub mod diff;
pub mod git_panel;
pub mod inspector;
pub mod keybindings_panel;
pub mod mcp_panel;
pub mod model_picker;
pub mod onboarding;
pub mod overlays;
pub mod parts;
pub mod settings;
pub mod sidebar;
pub mod terminal;
pub mod timeline;
pub mod workspace;

use rune::{Anim, Color, Cursor, Curve, Cx, Easing, El, Icon, Shadow, el, icon, row, text};
use t3_client_runtime::view_model::{ProjectBadge, RowStatus};

use crate::app::{App, Overlay};
use crate::icons;
use crate::theme::{Palette, metrics, type_};

/// The window: sidebar, workspace and details panel, with the open overlay above them.
pub fn root(app: &App, cx: &mut Cx<App>) -> El {
    web_cursors(cx);
    let palette = app.palette(cx.system_dark());
    let (width, height) = cx.window_size();
    let sidebar_visible = app.sidebar_visible(width);
    let titlebar_inset = cx.titlebar_inset();
    let mut shell = row()
        .key("shell")
        .w_full()
        .h_full()
        .fill(palette.background);
    if sidebar_visible {
        shell = shell.child(sidebar::sidebar(app, &palette, titlebar_inset));
    }
    let sidebar_width = if sidebar_visible {
        crate::theme::metrics::SIDEBAR_WIDTH
    } else {
        0.0
    };
    shell = shell.child(workspace::workspace(
        app,
        &palette,
        sidebar_visible,
        titlebar_inset,
        width - sidebar_width,
    ));
    if let Some(model) = app.vm.inspector.as_ref().filter(|_| app.panel.is_none()) {
        shell = shell.child(inspector::inspector(model, &palette));
    }
    let mut layers = vec![shell];
    match app.overlay {
        Overlay::None => {}
        Overlay::Palette => layers.extend(overlays::palette(app, &palette, height)),
        Overlay::Settings => layers.extend(settings::settings(app, &palette, width)),
        Overlay::ModelPicker => layers.push(model_picker::model_picker(app, &palette)),
        Overlay::RuntimeMode => layers.push(model_picker::mode_menu(app, &palette)),
        Overlay::AddProject => layers.push(overlays::add_project(app, &palette)),
    }
    if let Some(toast) = overlays::notice(app, &palette) {
        layers.push(toast);
    }
    el().key("root").w_full().h_full().children(layers)
}

/// The web's cursors on every view: the pointing hand over anything pressable (`cursor-pointer`
/// on its controls and rows) and `not-allowed` over a disabled control. Set on every run.
pub fn web_cursors<S>(cx: &mut Cx<S>) {
    cx.press_cursor(Cursor::Pointer);
    cx.disabled_cursor(Cursor::NotAllowed);
}

/// Tailwind's default transition: 150 ms on `cubic-bezier(0.4, 0, 0.2, 1)`.
pub const TRANSITION: Curve = Curve::tween(0.15, Easing::cubic(0.4, 0.0, 0.2, 1.0));

/// A control's interaction as `ui/button.tsx` has it: hover colours land and leave at once (it
/// transitions only its shadow and scale), and the press scales to 97% and back over 150 ms.
pub fn control_feel(control: El) -> El {
    control
        .hover_motion(Anim::INSTANT, Anim::INSTANT)
        .press_scale(0.97)
        .press_motion(TRANSITION, TRANSITION)
}

/// The leading padding of a top bar that starts at the window's left edge: Rune Kit's 8 points
/// past the macOS traffic lights (`Cx::titlebar_inset`), or `base` where none are drawn there.
#[must_use]
pub fn titlebar_lead(titlebar_inset: f32, base: f32) -> f32 {
    if titlebar_inset > 0.0 {
        base.max(titlebar_inset + 8.0)
    } else {
        base
    }
}

/// A 16-point project monogram tile: the colour's ink at 14% behind the ink itself.
pub fn monogram(badge: &ProjectBadge, palette: &Palette) -> El {
    let ink = palette.project_ink(badge.color);
    el().size(16.0, 16.0)
        .radius(4.0)
        .fill(ink.alpha(0.14))
        .center()
        .child(
            text(badge.monogram.clone())
                .font(type_::MONOGRAM)
                .color(ink),
        )
}

/// An icon at `size` in `color`.
pub fn glyph(glyph: &'static Icon, size: f32, color: Color) -> El {
    icon(glyph, size).color(color)
}

/// A square, borderless icon button (the web's `ghost` `icon-sm`: 28pt, `--control-radius`).
pub fn icon_button(key: &str, label: &str, glyph_icon: &'static Icon, palette: &Palette) -> El {
    let control = el()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .size(metrics::CONTROL_HEIGHT_SM, metrics::CONTROL_HEIGHT_SM)
        .radius(metrics::CONTROL_RADIUS)
        .center()
        .child(glyph(glyph_icon, 16.0, palette.icon_muted));
    button_chrome(control, ButtonLook::Ghost, palette)
}

/// How a text button looks (`ui/button.tsx`'s variants).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonLook {
    /// `default`: the theme's action colour, with the control highlight on top.
    Primary,
    /// `outline`: the popover fill inside an `--input` hairline.
    Outline,
    /// `ghost`: no chrome until hovered.
    Ghost,
    /// `secondary`: a quiet filled button.
    Secondary,
    /// `destructive-outline`: an outlined button in the destructive ink, tinted when hovered.
    Destructive,
}

/// A text button: `size="sm"` (28pt, `--control-radius`, `text-sm` medium).
pub fn button(key: &str, label: &str, look: ButtonLook, palette: &Palette) -> El {
    let ink = match look {
        ButtonLook::Primary => palette.primary_foreground,
        ButtonLook::Destructive => palette.error,
        ButtonLook::Secondary => palette.secondary_foreground,
        ButtonLook::Outline | ButtonLook::Ghost => palette.foreground,
    };
    let button = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(metrics::CONTROL_HEIGHT_SM)
        .px(10.0)
        .gap(6.0)
        .center()
        .radius(metrics::CONTROL_RADIUS)
        .child(text(label.to_owned()).font(type_::BODY_MEDIUM).color(ink));
    button_chrome(button, look, palette)
}

/// The fill, outline and states of `look` on `control`, with the web control's feel
/// ([`control_feel`]).
pub fn button_chrome(control: El, look: ButtonLook, palette: &Palette) -> El {
    let control = control_feel(control);
    match look {
        ButtonLook::Primary => control
            .fill(palette.primary)
            .border(1.0, palette.primary)
            .hover_fill(palette.primary.alpha(0.9))
            .box_shadow(Shadow {
                y: 1.0,
                color: Color::WHITE.alpha(0.16),
                inset: true,
                ..Shadow::default()
            })
            .shadow(1.0, 2.0, palette.primary.alpha(0.24)),
        ButtonLook::Outline | ButtonLook::Destructive => {
            let fill = if palette.dark {
                palette.input.alpha(palette.input.a * 0.32)
            } else {
                palette.popover
            };
            let hover = match (look, palette.dark) {
                (ButtonLook::Destructive, _) => palette.destructive.alpha(0.04),
                (_, true) => palette.input.alpha(palette.input.a * 0.64),
                (_, false) => palette.accent.alpha(palette.accent.a * 0.5),
            };
            let control = control
                .fill(fill)
                .border(1.0, palette.input)
                .hover_fill(hover)
                .shadow(1.0, 2.0, Color::BLACK.alpha(0.05));
            if look == ButtonLook::Destructive {
                control.hover_border(palette.destructive.alpha(0.32))
            } else {
                control
            }
        }
        ButtonLook::Ghost => control
            .hover_fill(palette.accent)
            .press_fill(palette.accent),
        ButtonLook::Secondary => {
            let fill = palette.surface_secondary;
            control
                .fill(fill)
                .hover_fill(fill.alpha(fill.a * 0.9))
                .press_fill(fill.alpha(fill.a * 0.8))
        }
    }
}

/// A thread status: its glyph, colour and words, or `None` when the row shows its age.
pub fn status_style(status: RowStatus, palette: &Palette) -> Option<(&'static Icon, Color)> {
    match status {
        RowStatus::Working => Some((&icons::LOADER, palette.info)),
        RowStatus::Waiting => Some((&icons::CIRCLE_DASHED, palette.muted)),
        RowStatus::Approval => Some((&icons::SHIELD_ALERT, palette.warning)),
        RowStatus::Done => Some((&icons::CIRCLE_CHECK, palette.success)),
        RowStatus::Failed => Some((&icons::CIRCLE_X, palette.error)),
        RowStatus::Idle => None,
    }
}

/// The status slot of a row: a coloured glyph and word, or the muted age.
pub fn status_badge(status: RowStatus, meta: &str, palette: &Palette) -> El {
    match status_style(status, palette) {
        Some((glyph_icon, color)) => row()
            .gap(4.0)
            .center_y()
            .child(glyph(glyph_icon, 13.0, color))
            .child(text(meta.to_owned()).font(type_::SMALL_MEDIUM).color(color)),
        None => text(meta.to_owned())
            .font(type_::SMALL)
            .color(palette.secondary),
    }
}

/// Whether key caps read the macOS way (`⌘K`, not `Ctrl+K`).
pub const MAC: bool = cfg!(target_os = "macos");

/// A shortcut written the portable way (`Ctrl K`, `Ctrl+Shift+G`, `Mod+,`) as this platform
/// shows it (`formatShortcutLabel`): `⌘⇧G` on macOS, where `Ctrl`/`Mod` is the command key,
/// and `Ctrl+Shift+G` elsewhere. Anything that is not a chord (`Enter`, `↑↓`) passes through.
#[must_use]
pub fn shortcut_label(spec: &str, mac: bool) -> String {
    let parts: Vec<&str> = spec
        .split(|c: char| c.is_whitespace() || c == '+')
        .filter(|part| !part.is_empty())
        .collect();
    let modifier = |part: &str| {
        let lower = part.to_ascii_lowercase();
        let named = match lower.as_str() {
            "ctrl" | "control" | "mod" | "cmd" | "command" | "meta" | "⌘" => ("⌘", "Ctrl"),
            "shift" | "⇧" => ("⇧", "Shift"),
            "alt" | "option" | "opt" | "⌥" => ("⌥", "Alt"),
            _ => return None,
        };
        Some(if mac { named.0 } else { named.1 })
    };
    if parts.len() < 2 || modifier(parts[0]).is_none() {
        return spec.to_owned();
    }
    let keys: Vec<String> = parts
        .iter()
        .map(|part| {
            modifier(part).map_or_else(
                || {
                    if part.chars().count() == 1 {
                        part.to_uppercase()
                    } else {
                        (*part).to_owned()
                    }
                },
                str::to_owned,
            )
        })
        .collect();
    keys.join(if mac { "" } else { "+" })
}

/// The primary modifier with `key`: `⌘K` on macOS, `Ctrl+K` elsewhere.
#[must_use]
pub fn mod_key(key: &str) -> String {
    shortcut_label(&format!("Ctrl {key}"), MAC)
}

/// A keyboard hint chip (`ui/kbd.tsx`): 20pt, `rounded-sm`, the foreground's 7% wash. The keys
/// read as this platform writes them ([`shortcut_label`]).
pub fn kbd(keys: &str, palette: &Palette) -> El {
    el().px(4.0)
        .h(20.0)
        .min_w(20.0)
        .center()
        .radius(metrics::RADIUS_SM)
        .fill(palette.wash(0.07))
        .child(
            text(shortcut_label(keys, MAC))
                .font(type_::SMALL_MEDIUM)
                .color(palette.muted),
        )
}

#[cfg(test)]
mod tests {
    use super::shortcut_label;

    #[test]
    fn shortcuts_read_the_way_each_platform_writes_them() {
        assert_eq!(shortcut_label("Ctrl K", true), "⌘K");
        assert_eq!(shortcut_label("Ctrl K", false), "Ctrl+K");
        assert_eq!(shortcut_label("Ctrl Shift G", true), "⌘⇧G");
        assert_eq!(shortcut_label("mod+shift+n", false), "Ctrl+Shift+N");
        assert_eq!(shortcut_label("Ctrl ,", true), "⌘,");
        for plain in ["Enter", "Esc", "↑↓", "Search  Ctrl K"] {
            assert_eq!(shortcut_label(plain, true), plain);
        }
    }
}
