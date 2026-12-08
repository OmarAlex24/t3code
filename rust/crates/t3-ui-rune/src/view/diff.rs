//! A unified diff: line numbers, `+`/`-` markers and the web client's addition and deletion
//! tints, in both appearances.

use rune::{Color, Cursor, El, col, el, row, text};
use t3_client_runtime::view_model::diff::{DiffLineKind, DiffModel};

use crate::theme::{Palette, metrics, type_};

/// One line-number cell; changed lines tint their gutter a step deeper than the code.
fn number(value: Option<u32>, gutter: Option<Color>, palette: &Palette) -> El {
    let mut cell = el()
        .w(36.0)
        .pr(8.0)
        .min_h(17.0)
        .justify_end()
        .center_y()
        .child(
            text(value.map(|line| line.to_string()).unwrap_or_default())
                .font(type_::MONO_SMALL)
                .color(palette.muted.alpha(0.7)),
        );
    if let Some(gutter) = gutter {
        cell = cell.fill(gutter);
    }
    cell
}

/// The diff's lines, `key` naming the block. The code reads as selectable text under the I-beam;
/// a line the pointer rests on takes a faint wash, as the web's diff viewer marks it.
pub fn diff_block(key: &str, diff: &DiffModel, palette: &Palette) -> El {
    let mut lines = col().w_full().py(4.0);
    for line in &diff.lines {
        let (marker, ink, fill, gutter) = match line.kind {
            DiffLineKind::Addition => (
                "+",
                palette.addition,
                Some(palette.addition_fill()),
                Some(palette.addition.alpha(0.1)),
            ),
            DiffLineKind::Deletion => (
                "-",
                palette.deletion,
                Some(palette.deletion_fill()),
                Some(palette.deletion.alpha(0.1)),
            ),
            DiffLineKind::Context => (" ", palette.foreground.alpha(0.82), None, None),
            DiffLineKind::Hunk => (
                "",
                palette.muted,
                Some(palette.foreground.alpha(0.035)),
                None,
            ),
            DiffLineKind::Meta => ("", palette.muted, None, None),
        };
        let mut row_el = row()
            .w_full()
            .min_h(17.0)
            .center_y()
            .hover(palette.wash(0.04));
        if let Some(fill) = fill {
            row_el = row_el.fill(fill);
        }
        if matches!(line.kind, DiffLineKind::Hunk | DiffLineKind::Meta) {
            row_el = row_el.pl(12.0).py(2.0).child(
                text(line.text.clone())
                    .font(type_::MONO_SMALL)
                    .color(ink)
                    .truncate()
                    .shrink(),
            );
        } else {
            row_el = row_el
                .child(number(line.old, gutter, palette))
                .child(number(line.new, gutter, palette))
                .child(
                    el().w(16.0)
                        .pl(4.0)
                        .child(text(marker).font(type_::MONO_SMALL).color(ink)),
                )
                .child(
                    text(if line.text.is_empty() {
                        " ".to_owned()
                    } else {
                        line.text.clone()
                    })
                    .font(type_::MONO_SMALL)
                    .color(if line.kind == DiffLineKind::Context {
                        ink
                    } else {
                        palette.foreground
                    })
                    .truncate()
                    .selectable(true)
                    .cursor(Cursor::Text)
                    .shrink(),
                );
        }
        lines = lines.child(row_el);
    }
    if diff.hidden > 0 {
        lines = lines.child(
            text(format!("{} more lines", diff.hidden))
                .font(type_::SMALL)
                .color(palette.muted)
                .px(10.0)
                .py(4.0),
        );
    }
    col()
        .key(key.to_owned())
        .w_full()
        .radius(metrics::RADIUS_MD)
        .fill(palette.code)
        .border(1.0, palette.border)
        .clip_rounded(metrics::RADIUS_MD)
        .child(lines)
}
