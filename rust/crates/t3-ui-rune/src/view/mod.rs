//! The workspace shell's views: pure functions of the [`crate::app::App`] state.

pub mod sidebar;
pub mod timeline;
pub mod workspace;

use rune::{Color, El, Icon, el, icon, row, text};
use t3_client_runtime::view_model::{ProjectBadge, RowStatus};

use crate::icons;
use crate::theme::{Palette, type_};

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
