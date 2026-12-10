//! The terminal drawer: ANSI-coloured scrollback, keyboard input to the shell, clear and resize.

use rune::{Cursor, Drag, El, KeyEvent, Phase, ScrollSpec, Span, Tx, col, el, row, text};
use t3_client_runtime::ansi::{CellStyle, StyledLine};

use crate::app::App;
use crate::icons;
use crate::theme::{Palette, rgb8, type_};
use crate::view::workspace::pointer;
use crate::view::{glyph, mod_key};

/// Where a run's style puts its ink and fill, with inverse and dim applied.
fn run_colors(style: &CellStyle, palette: &Palette) -> (rune::Color, Option<rune::Color>) {
    let color = |terminal: Option<t3_client_runtime::ansi::TermColor>| {
        terminal.map(|color| rgb8(color.rgb(&palette.ansi)))
    };
    let mut ink = color(style.fg).unwrap_or(palette.foreground);
    let mut fill = color(style.bg);
    if style.inverse {
        let back = fill.unwrap_or(palette.terminal);
        fill = Some(ink);
        ink = back;
    }
    if style.dim {
        ink = ink.alpha(0.6);
    }
    (ink, fill)
}

/// One scrollback line as one text element with a span per styled run.
pub fn styled_line(line: &StyledLine, palette: &Palette) -> El {
    let mut body = String::new();
    let mut spans = Vec::new();
    for run in &line.runs {
        let start = body.len();
        body.push_str(&run.text);
        if run.style.is_plain() {
            continue;
        }
        let (ink, fill) = run_colors(&run.style, palette);
        let mut span = Span::new(start, body.len()).mono();
        span.color = Some(ink);
        span.bg = fill;
        if run.style.bold {
            span = span.bold();
        }
        if run.style.italic {
            span = span.italic();
        }
        if run.style.underline {
            span.underline = Some(ink);
        }
        spans.push(span);
    }
    if body.is_empty() {
        body.push(' ');
    }
    text(body)
        .font(type_::MONO)
        .color(palette.foreground)
        .spans(spans)
}

/// `ThreadTerminalDrawer`'s action group: hairline-split icon buttons in one outlined pill, each
/// filling with the accent under the pointer.
fn drawer_actions(palette: &Palette) -> El {
    let action = |key: &str, label: &str, tip: String, glyph_icon: &'static rune::Icon| {
        pointer(
            el().key(key.to_owned())
                .role("button")
                .label(label.to_owned())
                .help(tip)
                .size(22.0, 22.0)
                .center()
                .hover_group()
                .hover_fill(palette.accent)
                .press_fill(palette.accent)
                .child(
                    glyph(glyph_icon, 13.0, palette.foreground.alpha(0.8))
                        .group_color(palette.foreground),
                ),
        )
    };
    row()
        .h(24.0)
        .center_y()
        .radius(6.0)
        .fill(palette.background)
        .border(1.0, palette.border.alpha(0.8))
        .clip_rounded(6.0)
        .child(
            action(
                "terminal/clear",
                "Clear terminal",
                "Clear terminal".to_owned(),
                &icons::ERASER,
            )
            .on_press(App::clear_terminal),
        )
        .child(el().w(1.0).h(14.0).fill(palette.border.alpha(0.8)))
        .child(
            action(
                "terminal/close",
                "Close terminal",
                format!("Close terminal ({})", mod_key("J")),
                &icons::X,
            )
            .on_press(App::toggle_terminal),
        )
}

/// The drawer's top edge (`ThreadTerminalDrawer`'s resize handle): a strip under the
/// row-resize cursor whose rule firms on hover, dragging the drawer between
/// [`crate::view::timeline::TERMINAL_HEIGHTS`].
fn resize_handle(palette: &Palette) -> El {
    el().key("terminal/resize")
        .role("separator")
        .label("Resize terminal")
        .pin(Some(0.0), Some(0.0), Some(0.0), None)
        .h(6.0)
        .cursor(Cursor::ResizeRow)
        .hover_group()
        .on_drag(|app: &mut App, drag: &mut Drag, _: &mut Tx| {
            if drag.phase == Phase::Down {
                drag.data = app.timeline_ui.terminal_height();
            } else {
                app.timeline_ui.set_terminal_height(drag.data - drag.dy);
            }
        })
        .child(el().w_full().h(2.0).group_fill(palette.border))
}

/// The drawer, as tall as its top edge was dragged.
pub fn drawer(app: &App, palette: &Palette) -> El {
    shell(app, palette, true)
}

/// The same shell as the right split pane's Terminal surface, filling the pane.
pub fn pane(app: &App, palette: &Palette) -> El {
    shell(app, palette, false)
}

fn shell(app: &App, palette: &Palette, docked: bool) -> El {
    let terminal = app.vm.terminal.as_ref();
    let can_start = app
        .vm
        .conversation
        .as_ref()
        .is_some_and(|conversation| conversation.cwd.is_some());
    let title = terminal.map_or_else(|| "Terminal".to_owned(), |terminal| terminal.title.clone());
    let cwd = terminal
        .map(|terminal| terminal.cwd.clone())
        .unwrap_or_default();
    let running = terminal.is_some_and(|terminal| terminal.status == "running");
    let actions = drawer_actions(palette);
    let head = row()
        .h(32.0)
        .w_full()
        .pl(14.0)
        .pr(8.0)
        .gap(8.0)
        .center_y()
        .child(el().size(6.0, 6.0).radius(3.0).fill(if running {
            palette.success
        } else {
            palette.muted.alpha(0.6)
        }))
        .child(
            text(title)
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        )
        .child(
            text(cwd)
                .font(type_::MONO_SMALL)
                .color(palette.muted)
                .truncate_head()
                .shrink(),
        )
        .child(el().grow(1.0))
        .child(actions);
    let mut lines = col().w_full().px(14.0).pt(2.0).pb(10.0);
    match terminal {
        Some(terminal) => {
            for line in &terminal.lines {
                lines = lines.child(styled_line(line, palette));
            }
            if terminal.status != "running" {
                lines = lines.child(
                    text(format!("[process {}]", terminal.status))
                        .font(type_::MONO)
                        .color(palette.muted),
                );
            }
        }
        None => {
            lines = lines.child(
                text(if can_start {
                    "Starting shell…"
                } else {
                    "This thread has no working directory for a shell."
                })
                .font(type_::MONO)
                .color(palette.muted),
            );
        }
    }
    let frame = col()
        .key("terminal")
        .role("region")
        .label("Terminal")
        .w_full()
        .fill(palette.terminal);
    let frame = if docked {
        frame
            .h(app.timeline_ui.terminal_height())
            .border_sides([1.0, 0.0, 0.0, 0.0], palette.border.alpha(0.8))
            .child(resize_handle(palette))
    } else {
        frame.grow(1.0).min_h(0.0)
    };
    frame.child(head).child(
        lines
            .key("terminal/scroll")
            .role("textbox")
            .label("Terminal input")
            .focusable(true)
            .focus_on_press()
            .on_key(|app: &mut App, event: &KeyEvent, _: &mut Tx| app.terminal_key(event))
            .on_focus_change(|app: &mut App, focused: bool, _: &mut Tx| {
                app.terminal_focused = focused;
            })
            .on_layout(|app: &mut App, rect: [f32; 4]| app.terminal_resized(rect))
            .cursor(Cursor::Text)
            .scroll(ScrollSpec::stick_bottom())
            .scroll_edge_fade(14.0)
            .grow(1.0)
            .min_h(0.0),
    )
}
