//! A unified diff: line numbers, `+`/`-` markers, the web client's addition and deletion
//! tints and its code colours, in both appearances.

use rune::{Color, Cursor, El, Span, col, el, row, text};
use t3_client_runtime::view_model::diff::{DiffLineKind, DiffModel};

use crate::theme::{Palette, metrics, type_};
use crate::view::syntax::{Lang, line_spans};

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

/// The language of the file a diff changes: `path`'s, else the one its `+++`/`diff --git`
/// header names.
fn diff_lang(diff: &DiffModel, path: Option<&str>) -> Option<Lang> {
    path.and_then(Lang::for_path).or_else(|| {
        diff.lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Meta)
            .find_map(|line| {
                let named = line
                    .text
                    .strip_prefix("+++ ")
                    .or_else(|| line.text.strip_prefix("diff --git "))?;
                Lang::for_path(named.split_whitespace().last()?)
            })
    })
}

/// Each line's code colours: the new side (context and additions) and the old side (deletions)
/// each read as one document, as the web's diff highlights both files.
fn code_spans(diff: &DiffModel, lang: Option<Lang>, dark: bool) -> Vec<Vec<Span>> {
    let mut spans = vec![Vec::new(); diff.lines.len()];
    let Some(lang) = lang else {
        return spans;
    };
    for old_side in [false, true] {
        let (at, lines): (Vec<usize>, Vec<&str>) = diff
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| match line.kind {
                DiffLineKind::Context | DiffLineKind::Addition => !old_side,
                DiffLineKind::Deletion => old_side,
                DiffLineKind::Hunk | DiffLineKind::Meta => false,
            })
            .map(|(index, line)| (index, line.text.as_str()))
            .unzip();
        for (index, line) in at.into_iter().zip(line_spans(lang, &lines, dark)) {
            spans[index] = line;
        }
    }
    spans
}

/// The diff's lines, `key` naming the block and `path` the file it changes (for its code
/// colours). The code reads as selectable text under the I-beam; a line the pointer rests on
/// takes a faint wash, as the web's diff viewer marks it.
pub fn diff_block(key: &str, diff: &DiffModel, path: Option<&str>, palette: &Palette) -> El {
    let mut code = code_spans(diff, diff_lang(diff, path), palette.dark).into_iter();
    let mut lines = col().w_full().py(4.0);
    for line in &diff.lines {
        let spans = code.next().unwrap_or_default();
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
                    .spans(spans)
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
