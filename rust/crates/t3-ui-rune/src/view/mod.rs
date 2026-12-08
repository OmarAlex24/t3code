//! The workspace shell's views: pure functions of the [`crate::app::App`] state.

pub mod composer;
pub mod diff;
pub mod git_panel;
pub mod inspector;
pub mod keybindings_panel;
pub mod mcp_panel;
pub mod onboarding;
pub mod overlays;
pub mod parts;
pub mod settings;
pub mod sidebar;
pub mod terminal;
pub mod timeline;
pub mod workspace;

use rune::{Color, Cx, El, Icon, el, icon, row, text};
use t3_client_runtime::view_model::{ProjectBadge, RowStatus};

use crate::app::{App, Overlay};
use crate::icons;
use crate::theme::{Palette, type_};

/// The window: sidebar, workspace and details panel, with the open overlay above them.
pub fn root(app: &App, cx: &mut Cx<App>) -> El {
    let palette = Palette::new(app.theme.is_dark(cx.system_dark()));
    let (width, height) = cx.window_size();
    let sidebar_visible = app.sidebar_visible(width);
    let mut shell = row()
        .key("shell")
        .w_full()
        .h_full()
        .fill(palette.background);
    if sidebar_visible {
        shell = shell.child(sidebar::sidebar(app, &palette));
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
        width - sidebar_width,
    ));
    if let Some(model) = app.vm.inspector.as_ref().filter(|_| app.panel.is_none()) {
        shell = shell.child(inspector::inspector(model, &palette));
    }
    let mut layers = vec![shell];
    match app.overlay {
        Overlay::None => {}
        Overlay::Palette => layers.extend(overlays::palette(app, &palette, height)),
        Overlay::Settings => layers.extend(settings::settings(app, &palette)),
        Overlay::ModelPicker => layers.push(composer::model_picker(app, &palette)),
        Overlay::RuntimeMode => layers.push(composer::mode_menu(app, &palette)),
        Overlay::AddProject => layers.push(overlays::add_project(app, &palette)),
    }
    if let Some(toast) = overlays::notice(app, &palette) {
        layers.push(toast);
    }
    el().key("root").w_full().h_full().children(layers)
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

/// A square, borderless icon button (the web's `ghost` `icon-sm`).
pub fn icon_button(key: &str, label: &str, glyph_icon: &'static Icon, palette: &Palette) -> El {
    el().key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .size(28.0, 28.0)
        .radius(6.0)
        .center()
        .hover(palette.accent)
        .child(glyph(glyph_icon, 16.0, palette.muted))
}

/// How a text button looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonLook {
    /// The primary action: filled with the accent.
    Primary,
    /// A secondary action: outlined.
    Outline,
    /// A quiet action: no chrome until hovered.
    Ghost,
}

/// A 30-point text button (the web's `Button size="sm"`).
pub fn button(key: &str, label: &str, look: ButtonLook, palette: &Palette) -> El {
    let (fill, ink, border) = match look {
        ButtonLook::Primary => (Some(palette.primary), palette.primary_foreground, None),
        ButtonLook::Outline => (
            None,
            palette.foreground,
            Some(if palette.dark {
                palette.input
            } else {
                palette.border
            }),
        ),
        ButtonLook::Ghost => (None, palette.muted, None),
    };
    let mut button = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(30.0)
        .px(12.0)
        .center()
        .radius(7.0)
        .child(text(label.to_owned()).font(type_::SMALL_MEDIUM).color(ink));
    if let Some(fill) = fill {
        button = button.fill(fill).hover(fill.alpha(0.88));
    } else {
        button = button.hover(palette.accent);
    }
    if let Some(border) = border {
        button = button.border(1.0, border);
    }
    button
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

/// A small keyboard hint chip (`Ctrl K`).
pub fn kbd(keys: &str, palette: &Palette) -> El {
    el().px(5.0)
        .h(18.0)
        .center()
        .radius(4.0)
        .fill(palette.foreground.alpha(0.08))
        .child(
            text(keys.to_owned())
                .font(type_::SMALL)
                .color(palette.muted),
        )
}
