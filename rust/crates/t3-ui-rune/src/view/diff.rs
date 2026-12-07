//! A unified diff: line numbers, `+`/`-` markers and the web client's addition and deletion
//! tints, in both appearances.

use rune::{El, col, el, row, text};
use t3_client_runtime::view_model::diff::{DiffLineKind, DiffModel};

use crate::theme::{Palette, type_};

fn number(value: Option<u32>, palette: &Palette) -> El {
    el().w(34.0).pr(6.0).justify_end().child(
        text(value.map(|line| line.to_string()).unwrap_or_default())
            .font(type_::MONO_SMALL)
            .color(palette.secondary.alpha(0.8)),
    )
}

/// The diff's lines, `key` naming the block; `note` says what an empty diff means.
pub fn diff_block(key: &str, diff: &DiffModel, palette: &Palette) -> El {
    let mut lines = col().w_full().py(4.0);
    for line in &diff.lines {
        let (marker, ink, fill) = match line.kind {
            DiffLineKind::Addition => ("+", palette.addition, Some(palette.addition_fill())),
            DiffLineKind::Deletion => ("-", palette.deletion, Some(palette.deletion_fill())),
            DiffLineKind::Context => (" ", palette.foreground.alpha(0.82), None),
            DiffLineKind::Hunk => ("", palette.info, Some(palette.info.alpha(0.06))),
            DiffLineKind::Meta => ("", palette.muted, None),
        };
        let mut row_el = row().w_full().min_h(17.0).center_y();
        if let Some(fill) = fill {
            row_el = row_el.fill(fill);
        }
        if matches!(line.kind, DiffLineKind::Hunk | DiffLineKind::Meta) {
            row_el = row_el.pl(10.0).child(
                text(line.text.clone())
                    .font(type_::MONO_SMALL)
                    .color(ink)
                    .truncate()
                    .shrink(),
            );
        } else {
            row_el = row_el
                .child(number(line.old, palette))
                .child(number(line.new, palette))
                .child(
                    el().w(14.0)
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
        .radius(8.0)
        .fill(palette.code)
        .border(1.0, palette.border)
        .clip_rounded(8.0)
        .child(lines)
}
