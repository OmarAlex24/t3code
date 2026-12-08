//! The terminal drawer: ANSI-coloured scrollback, keyboard input to the shell, clear and resize.

use rune::{El, KeyEvent, ScrollSpec, Span, Tx, col, el, row, text};
use t3_client_runtime::ansi::{CellStyle, StyledLine};

use crate::app::App;
use crate::icons;
use crate::theme::{Palette, metrics, rgb8, type_};
use crate::view::{glyph, icon_button};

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

/// The drawer.
pub fn drawer(app: &App, palette: &Palette) -> El {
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
    let head = row()
        .h(36.0)
        .w_full()
        .px(12.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(glyph(&icons::TERMINAL, 14.0, palette.muted))
        .child(
            text(title)
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        )
        .child(el().size(6.0, 6.0).radius(3.0).fill(if running {
            palette.success
        } else {
            palette.muted
        }))
        .child(
            text(cwd)
                .font(type_::MONO)
                .color(palette.secondary)
                .truncate()
                .shrink(),
        )
        .child(el().grow(1.0))
        .child(
            icon_button("terminal/clear", "Clear terminal", &icons::ERASER, palette)
                .on_press(App::clear_terminal),
        )
        .child(
            icon_button("terminal/close", "Close terminal", &icons::X, palette)
                .on_press(App::toggle_terminal),
        );
    let mut lines = col().w_full().px(14.0).py(10.0);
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
    col()
        .key("terminal")
        .role("region")
        .label("Terminal")
        .w_full()
        .h(metrics::TERMINAL_HEIGHT)
        .fill(palette.terminal)
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.border)
        .child(head)
        .child(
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
                .scroll(ScrollSpec::stick_bottom())
                .scroll_edge_fade(14.0)
                .grow(1.0)
                .min_h(0.0),
        )
}
