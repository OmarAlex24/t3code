//! The thread details panel (`ThreadDetailsPanel`), as sections parted by hairlines: where the
//! thread runs, its git (branch, Commit, push & PR, and the changed files with the diff this
//! thread's edits recorded), and the subagents it started.

use rune::{Color, Cursor, Drag, El, Icon, Phase, ScrollSpec, Tx, col, el, row, text};
use t3_client_runtime::view_model::{InspectorAgent, InspectorFile, InspectorModel};

use crate::app::{App, Panel};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::diff::diff_block;
use crate::view::sidebar::{machine_icon, visible_rows};
use crate::view::workspace::pointer;
use crate::view::{glyph, mod_key};

/// The disclosure that lists the thread's agents, in the timeline's open set.
const LINEAGE: &str = "inspector/lineage";

/// `THREAD_DETAILS_PANEL_HOVER_SURFACE_CLASS`: black at 3.5%, white at 8% in the dark.
fn hover_surface(palette: &Palette) -> Color {
    if palette.dark {
        Color::WHITE.alpha(0.08)
    } else {
        Color::BLACK.alpha(0.035)
    }
}

/// `THREAD_DETAILS_PANEL_ROW_CLASS`: a 32-point row, its 16-point glyph muted, its label in the
/// foreground at 80%, `trailing` at its end.
fn panel_row(
    key: &str,
    glyph_icon: &'static Icon,
    label: El,
    trailing: Vec<El>,
    palette: &Palette,
) -> El {
    row()
        .key(key.to_owned())
        .w_full()
        .h(32.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(metrics::RADIUS_LG)
        .child(glyph(glyph_icon, 16.0, palette.muted))
        .child(label.grow(1.0).min_w(0.0))
        .children(trailing)
}

/// A [`panel_row`] that does something when pressed.
fn panel_button(
    key: &str,
    glyph_icon: &'static Icon,
    words: &str,
    trailing: Vec<El>,
    palette: &Palette,
) -> El {
    pointer(
        panel_row(
            key,
            glyph_icon,
            row_label(words, palette),
            trailing,
            palette,
        )
        .role("button")
        .label(words.to_owned())
        .hover_fill(hover_surface(palette))
        .press_fill(hover_surface(palette)),
    )
}

fn row_label(words: &str, palette: &Palette) -> El {
    text(words.to_owned())
        .font(type_::BODY_MEDIUM)
        .color(palette.foreground.alpha(0.8))
        .truncate()
}

/// A section of the panel (`data-thread-details-unit`), parted from the one above by a hairline.
fn unit(key: &str, first: bool, palette: &Palette) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .padding(8.0)
        .gap(2.0)
        .border_sides(
            [if first { 0.0 } else { 1.0 }, 0.0, 0.0, 0.0],
            palette.border.alpha(palette.border.a * 0.65),
        )
}

fn counts(insertions: u64, deletions: u64, palette: &Palette) -> Vec<El> {
    let count = |words: String, count: u64, ink: Color| {
        text(words)
            .font(type_::MONO_SMALL)
            .color(if count > 0 { ink } else { palette.secondary })
    };
    vec![
        count(format!("+{insertions}"), insertions, palette.addition),
        count(format!("-{deletions}"), deletions, palette.deletion),
    ]
}

fn file_row(file: &InspectorFile, palette: &Palette) -> El {
    let path = file.path.clone();
    let (name, folder) = match file.path.rsplit_once('/') {
        Some((folder, name)) => (name.to_owned(), format!("{folder}/")),
        None => (file.path.clone(), String::new()),
    };
    let mut item = row()
        .key(format!("inspector/file/{}", file.path))
        .role("button")
        .label(file.path.clone())
        .help(file.path.clone())
        .expanded(file.selected)
        .w_full()
        .h(28.0)
        .pl(36.0)
        .pr(10.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .hover_group()
        .hover_fill(if file.selected {
            palette.accent
        } else {
            hover_surface(palette)
        })
        .press_fill(hover_surface(palette))
        .on_press(move |app: &mut App| app.select_inspector_file(&path))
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
        .children(counts(file.insertions, file.deletions, palette));
    if file.selected {
        item = item.fill(palette.accent);
    }
    pointer(item)
}

/// Where the thread runs: the machine and its name, then the checkout and whether it is the
/// thread's own worktree.
fn host(app: &App, model: &InspectorModel, palette: &Palette) -> El {
    let row_of_thread = visible_rows(&app.vm.sidebar).find(|(item, _)| item.selected);
    let (label, machine) = row_of_thread.map_or_else(
        || (app.vm.environment_label.clone(), None),
        |(item, _)| (item.environment_label.clone(), item.environment_machine),
    );
    let checkout = model
        .cwd
        .clone()
        .unwrap_or_else(|| "No working directory".into());
    unit("inspector/host", true, palette)
        .child(panel_row(
            "inspector/host/machine",
            machine_icon(machine),
            row_label(&label, palette),
            Vec::new(),
            palette,
        ))
        .child(panel_row(
            "inspector/host/checkout",
            &icons::FOLDER,
            text(checkout)
                .font(type_::MONO_SMALL)
                .color(palette.foreground.alpha(0.8))
                .truncate_head()
                .selectable(true)
                .cursor(Cursor::Text),
            vec![
                text(if model.worktree { "Worktree" } else { "Local" })
                    .font(type_::SMALL)
                    .color(palette.muted),
            ],
            palette,
        ))
}

/// The branch with its ahead and behind counts, Commit, push & PR, and the changed files.
fn git(model: &InspectorModel, palette: &Palette) -> El {
    let mut section = unit("inspector/git", false, palette);
    if !model.loaded {
        return section.child(status_line("Reading git status…", true, palette));
    }
    if !model.is_repo {
        return section.child(status_line("Not a git repository.", false, palette));
    }
    let mut upstream = Vec::new();
    if model.ahead > 0 {
        upstream.push(
            text(format!("↑{}", model.ahead))
                .key("inspector/branch/ahead")
                .font(type_::SMALL)
                .color(palette.muted),
        );
    }
    if model.behind > 0 {
        upstream.push(
            text(format!("↓{}", model.behind))
                .key("inspector/branch/behind")
                .font(type_::SMALL)
                .color(palette.warning),
        );
    }
    let branch = model.branch.clone().unwrap_or_else(|| "detached".into());
    section = section
        .child(
            panel_button(
                "inspector/branch",
                &icons::GIT_BRANCH,
                &branch,
                upstream,
                palette,
            )
            .help(format!("Branch {branch}"))
            .on_press(|app: &mut App| app.open_panel(Panel::Git)),
        )
        .child(
            panel_button(
                "inspector/commit",
                &icons::GIT_COMMIT,
                "Commit, push & PR",
                Vec::new(),
                palette,
            )
            .on_press(|app: &mut App| app.open_panel(Panel::Git)),
        )
        .child(panel_row(
            "inspector/changes",
            &icons::FILE_DIFF,
            row_label(&format!("Changes · {}", model.files.len()), palette),
            counts(model.insertions, model.deletions, palette),
            palette,
        ));
    if model.files.is_empty() {
        section = section.child(
            text("The working tree is clean.")
                .font(type_::SMALL)
                .color(palette.muted)
                .pl(36.0)
                .py(4.0),
        );
    }
    section.children(model.files.iter().map(|file| file_row(file, palette)))
}

/// The subagents the thread started (`ThreadRelationshipsPanel`): the ones still running, then
/// `Previous agents  N  ›`, which opens onto the list; a press on one opens its thread.
fn lineage(app: &App, agents: &[InspectorAgent], palette: &Palette) -> Option<El> {
    if agents.is_empty() {
        return None;
    }
    let open = app.timeline_ui.is_expanded(LINEAGE);
    let agent_row = |agent: &InspectorAgent| {
        let thread_id = agent.thread_id.clone();
        panel_button(
            &format!("inspector/agent/{}", agent.thread_id),
            if agent.running {
                &icons::LOADER
            } else {
                &icons::BOT
            },
            &agent.title,
            Vec::new(),
            palette,
        )
        .on_press(move |app: &mut App| app.select_thread(&thread_id))
    };
    let previous: Vec<&InspectorAgent> = agents.iter().filter(|agent| !agent.running).collect();
    let mut section = unit("inspector/lineage", false, palette)
        .children(agents.iter().filter(|agent| agent.running).map(agent_row));
    if !previous.is_empty() {
        section = section.child(
            panel_button(
                "inspector/lineage/previous",
                &icons::WORKFLOW,
                "Previous agents",
                vec![
                    text(previous.len().to_string())
                        .font(type_::SMALL)
                        .color(palette.muted),
                    glyph(&icons::CHEVRON_RIGHT, 14.0, palette.muted)
                        .rotate(if open {
                            std::f32::consts::FRAC_PI_2
                        } else {
                            0.0
                        })
                        .rotate_motion(crate::view::timeline::FOLD),
                ],
                palette,
            )
            .expanded(open)
            .on_press(|app: &mut App| app.timeline_ui.toggle(LINEAGE)),
        );
        if open {
            section = section.children(previous.into_iter().map(agent_row));
        }
    }
    Some(section)
}

fn status_line(words: &str, loading: bool, palette: &Palette) -> El {
    let mut line = row().gap(6.0).center_y().px(10.0).py(6.0);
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
pub fn inspector(app: &App, model: &InspectorModel, palette: &Palette, width: f32) -> El {
    let mut body = col()
        .w_full()
        .pb(16.0)
        .child(host(app, model, palette))
        .child(git(model, palette))
        .children(lineage(app, &model.agents, palette));
    if let Some((path, diff)) = &model.diff {
        body = body.child(
            col()
                .w_full()
                .px(16.0)
                .gap(6.0)
                .child(
                    text(path.clone())
                        .font(type_::LABEL)
                        .color(palette.muted)
                        .truncate_head()
                        .pt(8.0),
                )
                .child(match diff {
                    Some(diff) => diff_block("inspector/diff", diff, Some(path), palette),
                    None => text(
                        "This thread recorded no edit of this file; its change came from elsewhere.",
                    )
                    .key("inspector/diff")
                    .font(type_::SMALL)
                    .color(palette.muted)
                    .wrap(),
                }),
        );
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
                .scroll_edge_fade(16.0)
                .child(body),
        )
        .child(resize_handle(palette))
}
