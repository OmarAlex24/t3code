//! The thread details panel: the checkout, its branch and upstream, the changed files and the
//! diff this thread's edits recorded for the selected one.

use rune::{Cursor, Drag, El, Phase, ScrollSpec, Tx, col, el, row, text};
use t3_client_runtime::view_model::{InspectorFile, InspectorModel};

use crate::app::App;
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::diff::diff_block;
use crate::view::workspace::pointer;
use crate::view::{glyph, mod_key};

fn field(label: &str, value: El, palette: &Palette) -> El {
    row()
        .w_full()
        .min_h(26.0)
        .gap(10.0)
        .center_y()
        .child(
            text(label.to_owned())
                .font(type_::SMALL)
                .color(palette.muted)
                .w(86.0),
        )
        .child(value.grow(1.0).min_w(0.0))
}

fn section_title(title: &str, palette: &Palette) -> El {
    text(title.to_owned())
        .font(type_::LABEL)
        .color(palette.muted)
        .pt(14.0)
        .pb(6.0)
}

fn counts(insertions: u64, deletions: u64) -> (String, String) {
    (format!("+{insertions}"), format!("-{deletions}"))
}

fn file_row(file: &InspectorFile, palette: &Palette) -> El {
    let path = file.path.clone();
    let (name, folder) = match file.path.rsplit_once('/') {
        Some((folder, name)) => (name.to_owned(), format!("{folder}/")),
        None => (file.path.clone(), String::new()),
    };
    let (plus, minus) = counts(file.insertions, file.deletions);
    let mut item = row()
        .key(format!("inspector/file/{}", file.path))
        .role("button")
        .label(file.path.clone())
        .help(file.path.clone())
        .expanded(file.selected)
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .hover_group()
        .hover_fill(if file.selected {
            palette.accent
        } else {
            palette.row_hover
        })
        .press_fill(palette.row_active)
        .on_press(move |app: &mut App| app.select_inspector_file(&path))
        .child(
            glyph(
                &icons::FILE_DIFF,
                14.0,
                if file.selected {
                    palette.foreground
                } else {
                    palette.muted
                },
            )
            .group_color(palette.foreground),
        )
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(name)
                        .font(type_::SMALL_MEDIUM)
                        .color(palette.foreground)
                        .shrink(),
                )
                .child(
                    text(folder)
                        .font(type_::SMALL)
                        .color(palette.secondary)
                        .group_color(palette.muted)
                        .ml(6.0)
                        .truncate_head()
                        .shrink(),
                ),
        )
        .child(muted_count(
            plus,
            file.insertions,
            palette.addition,
            palette,
        ))
        .child(muted_count(
            minus,
            file.deletions,
            palette.deletion,
            palette,
        ));
    if file.selected {
        item = item.fill(palette.accent);
    }
    pointer(item)
}

fn muted_count(text_value: String, count: u64, ink: rune::Color, palette: &Palette) -> El {
    text(text_value)
        .font(type_::MONO_SMALL)
        .color(if count > 0 { ink } else { palette.secondary })
}

fn checkout(model: &InspectorModel, palette: &Palette) -> El {
    col()
        .w_full()
        .child(section_title("Checkout", palette))
        .child(field(
            "Path",
            text(
                model
                    .cwd
                    .clone()
                    .unwrap_or_else(|| "No working directory".into()),
            )
            .font(type_::MONO_SMALL)
            .color(palette.foreground)
            .truncate_head()
            .selectable(true)
            .cursor(rune::Cursor::Text)
            .shrink(),
            palette,
        ))
        .child(field(
            "Worktree",
            text(if model.worktree {
                "Own worktree"
            } else {
                "Project checkout"
            })
            .font(type_::SMALL)
            .color(palette.foreground),
            palette,
        ))
}

fn upstream(model: &InspectorModel, palette: &Palette) -> El {
    col()
        .w_full()
        .child(field(
            "Branch",
            row()
                .gap(6.0)
                .center_y()
                .child(glyph(&icons::GIT_BRANCH, 13.0, palette.muted))
                .child(
                    text(model.branch.clone().unwrap_or_else(|| "detached".into()))
                        .font(type_::SMALL_MEDIUM)
                        .color(palette.foreground)
                        .truncate()
                        .shrink(),
                ),
            palette,
        ))
        .child(field(
            "Upstream",
            row()
                .gap(10.0)
                .center_y()
                .child(
                    text(format!("↑ {} ahead", model.ahead))
                        .font(type_::SMALL)
                        .color(if model.ahead > 0 {
                            palette.foreground
                        } else {
                            palette.muted
                        }),
                )
                .child(
                    text(format!("↓ {} behind", model.behind))
                        .font(type_::SMALL)
                        .color(if model.behind > 0 {
                            palette.warning
                        } else {
                            palette.muted
                        }),
                ),
            palette,
        ))
}

fn changed_files(model: &InspectorModel, palette: &Palette) -> El {
    let (plus, minus) = counts(model.insertions, model.deletions);
    let mut files = col().w_full().gap(1.0).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                section_title(&format!("Changed files · {}", model.files.len()), palette).grow(1.0),
            )
            .child(muted_count(plus, model.insertions, palette.addition, palette).pt(8.0))
            .child(muted_count(minus, model.deletions, palette.deletion, palette).pt(8.0)),
    );
    if model.files.is_empty() {
        files = files.child(
            text("The working tree is clean.")
                .font(type_::SMALL)
                .color(palette.muted),
        );
    }
    for file in &model.files {
        files = files.child(file_row(file, palette));
    }
    files
}

fn status_line(words: &str, loading: bool, palette: &Palette) -> El {
    let mut line = row().gap(6.0).center_y().pt(10.0);
    if loading {
        line = line.child(glyph(&icons::LOADER, 13.0, palette.muted));
    }
    line.child(
        text(words.to_owned())
            .font(type_::SMALL)
            .color(palette.muted),
    )
}

/// The panel's titlebar: its name and a ghost close control, on the topbar's 52-point line.
fn header(palette: &Palette) -> El {
    row()
        .h(metrics::TOPBAR_HEIGHT)
        .w_full()
        .pl(16.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .window_drag()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(
            text("Thread details")
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground)
                .grow(1.0),
        )
        .child(pointer(
            el().key("inspector/close")
                .role("button")
                .label("Close details")
                .help(format!("Close details ({})", mod_key("I")))
                .size(28.0, 28.0)
                .radius(metrics::RADIUS_MD)
                .center()
                .hover_group()
                .hover_fill(palette.accent)
                .press_fill(palette.accent)
                .press_scale(0.97)
                .on_press(App::toggle_inspector)
                .child(
                    glyph(&icons::X, 16.0, palette.foreground.alpha(0.8))
                        .group_color(palette.foreground),
                ),
        ))
}

/// The panel's left edge (`SidebarRail`): a strip under the column-resize cursor whose 2-point
/// rule shows on hover, dragging the panel between [`crate::view::timeline::INSPECTOR_WIDTHS`].
fn resize_handle(palette: &Palette) -> El {
    el().key("inspector/resize")
        .role("separator")
        .label("Resize thread details")
        .pin(Some(0.0), Some(0.0), None, Some(0.0))
        .w(8.0)
        .cursor(Cursor::ResizeColumn)
        .hover_group()
        .on_drag(|app: &mut App, drag: &mut Drag, _: &mut Tx| {
            if drag.phase == Phase::Down {
                drag.data = app.timeline_ui.inspector_width();
            } else {
                app.timeline_ui.set_inspector_width(drag.data - drag.dx);
            }
        })
        .child(el().w(2.0).h_full().group_fill(palette.border))
}

/// The panel, `width` points wide (where its edge was dragged) at the right of the workspace.
pub fn inspector(model: &InspectorModel, palette: &Palette, width: f32) -> El {
    let mut body = col()
        .w_full()
        .px(16.0)
        .pb(16.0)
        .child(checkout(model, palette));
    body = if !model.loaded {
        body.child(status_line("Reading git status…", true, palette))
    } else if model.is_repo {
        body.child(upstream(model, palette))
            .child(changed_files(model, palette))
    } else {
        body.child(status_line("Not a git repository.", false, palette))
    };
    if let Some((path, diff)) = &model.diff {
        body = body.child(section_title(path, palette)).child(match diff {
            Some(diff) => diff_block("inspector/diff", diff, Some(path), palette),
            None => {
                text("This thread recorded no edit of this file; its change came from elsewhere.")
                    .key("inspector/diff")
                    .font(type_::SMALL)
                    .color(palette.muted)
                    .wrap()
            }
        });
    }
    col()
        .key("inspector")
        .role("complementary")
        .label("Thread details")
        .w(width)
        .h_full()
        .fill(palette.sidebar)
        .border_sides([0.0, 0.0, 0.0, 1.0], palette.border)
        .child(header(palette))
        .child(
            col()
                .key("inspector/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(body),
        )
        .child(resize_handle(palette))
}
