//! The page an agent's `html_render` call shows above its reply (`HtmlRenderFrame.tsx`): the
//! reference its result carries (`htmlRenderFromToolItem`), the frame height
//! `packages/shared/src/htmlRender.ts` gives it, and the card the timeline draws: the page's 2x
//! snapshot with a hover-revealed expand into the live page, a calm placeholder at the frame's
//! height while it renders, and a compact Retry / Open card when it cannot be drawn inline.

use rune::{El, SurfaceFit, Tx, col, el, row, text};
use serde_json::Value;

use crate::icons;
use crate::motion;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::action_button;
use crate::view::workspace::pointer;
use crate::view::{ButtonLook, button, glyph};
use crate::webkit_render::HtmlRenderState;

/// `HTML_RENDER_TOOL_NAME`.
pub const HTML_RENDER_TOOL_NAME: &str = "html_render";
/// `HTML_RENDER_MIN_HEIGHT`.
pub const HTML_RENDER_MIN_HEIGHT: f32 = 80.0;
/// `HTML_RENDER_MAX_HEIGHT`: the tallest a page is drawn at from the agent's measurements.
pub const HTML_RENDER_MAX_HEIGHT: f32 = 2000.0;
/// `HTML_RENDER_MAX_FIT_HEIGHT`: the tallest a frame grows to fit a page measured on the client.
pub const HTML_RENDER_MAX_FIT_HEIGHT: f32 = 20_000.0;
/// `HTML_RENDER_MAX_TITLE_LENGTH`, in UTF-16 units as the web counts them.
pub const HTML_RENDER_MAX_TITLE_LENGTH: usize = 200;
/// `HTML_RENDER_COLUMN_WIDTH`: the reply column on desktop.
pub const HTML_RENDER_COLUMN_WIDTH: f32 = 728.0;
/// `MAX_MEASURED_HEIGHTS`.
const MAX_MEASURED_HEIGHTS: usize = 24;
/// OpenCode 2 Code Mode reports a script's nested T3 tool calls as one `execute` item.
const OPENCODE_CODE_MODE_TOOL_NAME: &str = "execute";
/// `T3_MCP_SERVER_ALIASES`.
const T3_SERVER_ALIASES: [&str; 5] = [
    "t3-code",
    "t3_code",
    "t3code",
    "t3-code-direct",
    "t3_code_direct",
];
/// The card's corners (`rounded-xl`).
const RADIUS: f32 = metrics::RADIUS_LG;

/// `HtmlRenderReference`: the stored page a call published, its title and the height the agent
/// (or the server, per width) measured it at.
#[derive(Debug, Clone, PartialEq)]
pub struct HtmlRenderReference {
    /// The attachment the page is stored as.
    pub attachment_id: String,
    /// Its title, trimmed and cut to [`HTML_RENDER_MAX_TITLE_LENGTH`]; `HTML` when blank.
    pub title: String,
    /// The agent's height, clamped to `[80, 2000]`.
    pub height: f32,
    /// `[width, height]` the server measured, sorted by width; each height clamped.
    pub heights: Option<Vec<(f32, f32)>>,
}

/// `clampHtmlRenderHeight`: `Math.round`ed into `[80, 2000]`.
#[must_use]
pub fn clamp_html_render_height(height: f32) -> f32 {
    (height + 0.5)
        .floor()
        .clamp(HTML_RENDER_MIN_HEIGHT, HTML_RENDER_MAX_HEIGHT)
}

/// A JSON number as the `f32` the frame math runs in.
fn number(value: &Value) -> Option<f32> {
    value
        .is_number()
        .then(|| serde_json::from_value::<f32>(value.clone()).ok())
        .flatten()
}

/// `readMeasuredHeights`: every entry an integer width in `1..=10000` and a height, or none.
fn read_measured_heights(value: Option<&Value>) -> Option<Vec<(f32, f32)>> {
    let entries = value?.as_array()?;
    if entries.is_empty() || entries.len() > MAX_MEASURED_HEIGHTS {
        return None;
    }
    let mut heights = entries
        .iter()
        .map(|entry| {
            let [width, height] = entry.as_array()?.as_slice() else {
                return None;
            };
            let whole = width
                .as_f64()
                .is_some_and(|w| w.fract() == 0.0 && (1.0..=10_000.0).contains(&w));
            whole.then_some((number(width)?, clamp_html_render_height(number(height)?)))
        })
        .collect::<Option<Vec<_>>>()?;
    heights.sort_by(|left, right| left.0.total_cmp(&right.0));
    Some(heights)
}

/// JS `String.prototype.trim`: Unicode white space and the byte-order mark.
fn js_trim(value: &str) -> &str {
    value.trim_matches(|character: char| character.is_whitespace() || character == '\u{feff}')
}

/// The longest prefix of `value` at most `max` UTF-16 units long.
fn utf16_prefix(value: &str, max: usize) -> &str {
    let mut units = 0;
    for (at, character) in value.char_indices() {
        units += character.len_utf16();
        if units > max {
            return &value[..at];
        }
    }
    value
}

/// `readHtmlRenderReference`.
#[must_use]
pub fn read_html_render_reference(value: &Value) -> Option<HtmlRenderReference> {
    let object = value.as_object()?;
    let attachment_id = object.get("attachmentId")?.as_str()?;
    let title = object.get("title")?.as_str()?;
    let height = number(object.get("height")?)?;
    if attachment_id.is_empty() || attachment_id.encode_utf16().count() > 256 {
        return None;
    }
    let title = utf16_prefix(js_trim(title), HTML_RENDER_MAX_TITLE_LENGTH);
    Some(HtmlRenderReference {
        attachment_id: attachment_id.to_owned(),
        title: if title.is_empty() { "HTML" } else { title }.to_owned(),
        height: clamp_html_render_height(height),
        heights: read_measured_heights(object.get("heights")),
    })
}

/// `measuredHeight`: the taller of the two measurements around `width`, since a breakpoint
/// between them can select either.
fn measured_height(heights: &[(f32, f32)], width: f32) -> f32 {
    let Some(above) = heights.iter().position(|(measured, _)| *measured >= width) else {
        return heights
            .last()
            .map_or(HTML_RENDER_MIN_HEIGHT, |(_, height)| *height);
    };
    let low = if heights[above].0.total_cmp(&width).is_eq() {
        above
    } else {
        above.saturating_sub(1)
    };
    heights[low].1.max(heights[above].1)
}

/// `htmlRenderFrameHeight`: a page measured on this client (`measured`) gets a frame that fits
/// it, up to [`HTML_RENDER_MAX_FIT_HEIGHT`]; otherwise the server's measurement nearest `width`,
/// capped by the agent's height when the server found the page taller at the reply column.
#[must_use]
pub fn html_render_frame_height(
    reference: &HtmlRenderReference,
    width: f32,
    measured: Option<f32>,
) -> f32 {
    if let Some(content) = measured {
        return content
            .ceil()
            .clamp(HTML_RENDER_MIN_HEIGHT, HTML_RENDER_MAX_FIT_HEIGHT);
    }
    let Some(heights) = reference
        .heights
        .as_deref()
        .filter(|heights| !heights.is_empty())
    else {
        return clamp_html_render_height(reference.height);
    };
    let cap = if measured_height(heights, HTML_RENDER_COLUMN_WIDTH) > reference.height {
        reference.height
    } else {
        HTML_RENDER_MAX_HEIGHT
    };
    clamp_html_render_height(cap.min(measured_height(heights, width)))
}

/// `parseT3McpToolName` for one tool: whether `tool_name` calls T3 Code's `html_render`.
fn is_html_render_tool(tool_name: &str) -> bool {
    let label = strip_completed_suffix(tool_name);
    if let Some((server, tool)) = mcp_tool(label) {
        return tool == HTML_RENDER_TOOL_NAME
            && T3_SERVER_ALIASES.contains(&server.to_ascii_lowercase().as_str());
    }
    if let Some(tool) = namespaced_tool(label) {
        return tool == HTML_RENDER_TOOL_NAME;
    }
    label == HTML_RENDER_TOOL_NAME
        || label
            .strip_suffix(HTML_RENDER_TOOL_NAME)
            .is_some_and(prefixes_t3_tool)
        || (starts_with_ignore_case(label, "t3-code-")
            && label.ends_with(&format!("_{HTML_RENDER_TOOL_NAME}")))
}

/// `normalizeT3McpToolLabel`: without a trailing ` complete` / ` completed`, trimmed.
fn strip_completed_suffix(value: &str) -> &str {
    let end = value.trim_end();
    let lower = end.to_ascii_lowercase();
    for suffix in ["completed", "complete"] {
        if lower.ends_with(suffix) {
            let head = &end[..end.len() - suffix.len()];
            if head.ends_with(char::is_whitespace) {
                return js_trim(head);
            }
        }
    }
    js_trim(end)
}

fn starts_with_ignore_case(value: &str, prefix: &str) -> bool {
    value
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// `/^mcp__(?<server>.+?)__(?<tool>.+)$/i`: the server and tool of an `mcp__` name.
fn mcp_tool(label: &str) -> Option<(&str, &str)> {
    if !starts_with_ignore_case(label, "mcp__") {
        return None;
    }
    let rest = &label[5..];
    let first = rest.chars().next()?.len_utf8();
    let split = rest[first..].find("__")? + first;
    let tool = &rest[split + 2..];
    (!tool.is_empty()).then(|| (&rest[..split], tool))
}

/// `/^(t3[-_]code[-_]direct|t3-code|t3_code|t3code)(?:[.:/]|\s*·\s*)(?<tool>.+)$/i`.
fn namespaced_tool(label: &str) -> Option<&str> {
    let servers = [
        "t3-code-direct",
        "t3_code_direct",
        "t3-code_direct",
        "t3_code-direct",
        "t3-code",
        "t3_code",
        "t3code",
    ];
    servers.iter().find_map(|server| {
        if !starts_with_ignore_case(label, server) {
            return None;
        }
        let rest = &label[server.len()..];
        let tool = match rest.chars().next()? {
            '.' | ':' | '/' => &rest[1..],
            _ => rest.trim_start().strip_prefix('·')?.trim_start(),
        };
        (!tool.is_empty()).then_some(tool)
    })
}

/// Whether `head` is `/^(?:mcp[-_]{1,2})?t3[-_ ]?code(?:__|[-_.:/ ])$/i`.
fn prefixes_t3_tool(head: &str) -> bool {
    let lower = head.to_ascii_lowercase();
    let mut starts = vec![lower.as_str()];
    if let Some(rest) = lower.strip_prefix("mcp") {
        for skip in [1, 2] {
            let separators = rest.as_bytes().get(..skip);
            if separators.is_some_and(|bytes| bytes.iter().all(|byte| matches!(byte, b'-' | b'_')))
            {
                starts.push(&rest[skip..]);
            }
        }
    }
    starts.into_iter().any(|start| {
        let Some(rest) = start.strip_prefix("t3") else {
            return false;
        };
        let rest = rest
            .strip_prefix(['-', '_', ' '])
            .filter(|rest| rest.starts_with("code"))
            .unwrap_or(rest);
        rest.strip_prefix("code").is_some_and(|separator| {
            separator == "__"
                || (separator.len() == 1
                    && separator
                        .bytes()
                        .all(|byte| matches!(byte, b'-' | b'_' | b'.' | b':' | b'/' | b' ')))
        })
    })
}

/// `ResultReadBudget`.
struct Budget {
    bytes: usize,
    nodes: usize,
    exceeded: bool,
}

/// `TERMINAL_OUTPUT_MARKER`: Antigravity's terminal tool wraps an `acp-mcp-call` result's stdout.
const TERMINAL_OUTPUT_MARKER: &str = "\nCommand output:\n";

/// `readResult`: walks a provider's result envelope (JSON strings, content blocks,
/// `structuredContent`, terminal output) to the object carrying the result. Answers whether it
/// found one, with that object's `htmlRender` (`Null` when it has none), and whether it failed.
fn read_result(value: Option<&Value>, budget: &mut Budget, depth: usize) -> (Option<Value>, bool) {
    if depth > 4 {
        budget.exceeded = true;
        return (None, false);
    }
    let out_of_nodes = budget.nodes == 0;
    budget.nodes = budget.nodes.saturating_sub(1);
    if out_of_nodes {
        budget.exceeded = true;
        return (None, false);
    }
    match value {
        Some(Value::String(json)) => {
            // UTF-16 length never exceeds UTF-8 length, so one byte check covers both of TS's.
            if json.len() > budget.bytes {
                budget.exceeded = true;
                return (None, false);
            }
            budget.bytes -= json.len();
            match serde_json::from_str::<Value>(json) {
                Ok(parsed) => read_result(Some(&parsed), budget, depth + 1),
                Err(_) => (None, false),
            }
        }
        Some(Value::Array(blocks)) => {
            if blocks.len() > 32 {
                budget.exceeded = true;
                return (None, false);
            }
            let (mut data, mut failed) = (None, false);
            for block in blocks {
                let text = block.as_object().and_then(|block| block.get("text"));
                let text = match text {
                    Some(Value::Object(inner)) => {
                        inner.get("text").filter(|value| !value.is_null()).or(text)
                    }
                    other => other,
                };
                let (found, block_failed) = read_result(text, budget, depth + 1);
                if data.is_none() {
                    data = found;
                }
                failed |= block_failed;
                if budget.exceeded {
                    break;
                }
            }
            (data, failed)
        }
        Some(Value::Object(object)) => {
            let failed = object.get("isError") == Some(&Value::Bool(true))
                || object.get("is_error") == Some(&Value::Bool(true))
                || object.get("_tag").and_then(Value::as_str) == Some("OrchestratorMcpFailure")
                || object.get("error").is_some_and(|error| !error.is_null());
            let present = |key: &str| object.get(key).filter(|value| !value.is_null());
            let terminal = object
                .get("output")
                .and_then(Value::as_str)
                .and_then(|output| {
                    output
                        .find(TERMINAL_OUTPUT_MARKER)
                        .map(|at| Value::String(output[at + TERMINAL_OUTPUT_MARKER.len()..].into()))
                });
            let content = present("structuredContent")
                .or_else(|| present("content"))
                .or(terminal.as_ref());
            match content {
                Some(content) => {
                    let (data, nested_failed) = read_result(Some(content), budget, depth + 1);
                    (data, failed || nested_failed)
                }
                None => (
                    Some(object.get("htmlRender").cloned().unwrap_or(Value::Null)),
                    failed,
                ),
            }
        }
        _ => (None, false),
    }
}

/// `htmlRenderFromToolItem`: the page an `html_render` call (or an OpenCode Code Mode `execute`
/// that made one) published, read from whichever envelope its provider wraps the result in; a
/// failed call published none.
#[must_use]
pub fn extract_html_render_reference(
    tool_name: &str,
    output: &Value,
) -> Option<HtmlRenderReference> {
    if tool_name != OPENCODE_CODE_MODE_TOOL_NAME && !is_html_render_tool(tool_name) {
        return None;
    }
    let mut budget = Budget {
        bytes: 16_384,
        nodes: 128,
        exceeded: false,
    };
    let (html_render, failed) = read_result(Some(output), &mut budget, 0);
    if failed || budget.exceeded {
        return None;
    }
    read_html_render_reference(&html_render?)
}

/// The card's keys (`html-render/{attachment}`), its expand control's among them.
#[must_use]
pub fn card_key(reference: &HtmlRenderReference) -> String {
    format!("html-render/{}", reference.attachment_id)
}

/// The card the timeline draws for `reference` at `width` points: the page's snapshot when
/// `state` is ready (its frame fitted to the page), a placeholder at the frame's height while it
/// renders, and a compact card offering Retry (`on_retry`) and Open (`on_expand`) otherwise.
/// `on_expand` opens the live page, as the snapshot's hover-revealed expand control does.
pub fn card<S: 'static>(
    reference: &HtmlRenderReference,
    state: &HtmlRenderState,
    width: f32,
    palette: &Palette,
    on_expand: impl Fn(&mut S, &mut Tx) + 'static,
    on_retry: impl Fn(&mut S) + 'static,
) -> El {
    let key = card_key(reference);
    match state {
        HtmlRenderState::Ready(surface) => {
            let content = surface.height_pt * width / surface.width_pt.max(1.0);
            let height = html_render_frame_height(reference, width, Some(content));
            frame(&key, width, height, palette)
                .hover_group()
                .label(reference.title.clone())
                .child(
                    el().key(format!("{key}/page"))
                        .w_full()
                        .h_full()
                        .radius(RADIUS - 1.0)
                        .pixels_fit(&surface.pixels, SurfaceFit::Fit),
                )
                .child(motion::reveal(expand_button(&key, palette, on_expand)))
        }
        HtmlRenderState::Pending => {
            let height = html_render_frame_height(reference, width, None);
            frame(&key, width, height, palette)
                .label(format!("Rendering {}", reference.title))
                .fill(palette.surface_muted.alpha(palette.surface_muted.a * 0.5))
                .center()
                .child(
                    text(reference.title.clone())
                        .font(type_::SMALL)
                        .color(palette.muted),
                )
        }
        HtmlRenderState::Failed(reason) => fallback(
            &key,
            reference,
            (
                &icons::TRIANGLE_ALERT,
                &format!("Unable to load {}", reference.title),
                reason,
            ),
            width,
            palette,
            on_expand,
            Some(on_retry),
        ),
        HtmlRenderState::Unavailable => fallback(
            &key,
            reference,
            (
                &icons::EXTERNAL_LINK,
                &reference.title,
                "Inline pages aren't drawn on this platform yet.",
            ),
            width,
            palette,
            on_expand,
            None::<fn(&mut S)>,
        ),
    }
}

/// The card's chrome (`rounded-xl`, the card fill inside a hairline), `width` by `height`.
fn frame(key: &str, width: f32, height: f32, palette: &Palette) -> El {
    col()
        .key(key.to_owned())
        .w(width)
        .h(height)
        .padding(1.0)
        .radius(RADIUS)
        .fill(palette.card)
        .border(1.0, palette.border)
        .clip_rounded(RADIUS)
}

/// The snapshot's expand control (`Maximize2` in the glass `icon-xs` button, `end-2 top-2`).
fn expand_button<S: 'static>(
    key: &str,
    palette: &Palette,
    on_expand: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    const LABEL: &str = "Expand interactive view";
    pointer(
        el().key(format!("{key}/expand"))
            .role("button")
            .label(LABEL)
            .help(LABEL)
            .pin(None, Some(8.0), Some(8.0), None)
            .size(24.0, 24.0)
            .radius(12.0)
            .center()
            .fill(palette.background.alpha(0.8))
            .backdrop_blur(12.0)
            .border(1.0, palette.border.alpha(palette.border.a * 0.6))
            .hover_border(palette.border)
            .shadow(1.0, 3.0, rune::Color::BLACK.alpha(0.1))
            .press_scale(0.97)
            .on_press_tx(on_expand)
            .child(glyph(&icons::MAXIMIZE_2, 14.0, palette.foreground)),
    )
}

/// The compact card for a page that cannot be drawn inline: its glyph, `title` and `detail`,
/// then Retry (when `on_retry` is given) and Open.
fn fallback<S: 'static>(
    key: &str,
    reference: &HtmlRenderReference,
    (glyph_icon, title, detail): (&'static rune::Icon, &str, &str),
    width: f32,
    palette: &Palette,
    on_expand: impl Fn(&mut S, &mut Tx) + 'static,
    on_retry: Option<impl Fn(&mut S) + 'static>,
) -> El {
    let mut actions = row().gap(6.0).center_y();
    if let Some(on_retry) = on_retry {
        actions = actions.child(action_button(
            &format!("{key}/retry"),
            "Retry",
            ButtonLook::Outline,
            true,
            on_retry,
            palette,
        ));
    }
    let open = button(&format!("{key}/open"), "Open", ButtonLook::Outline, palette)
        .cursor(rune::Cursor::Pointer)
        .on_press_tx(on_expand);
    row()
        .key(key.to_owned())
        .label(reference.title.clone())
        .w(width)
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .radius(RADIUS)
        .fill(palette.card)
        .border(1.0, palette.border)
        .child(glyph(glyph_icon, 16.0, palette.icon_muted))
        .child(
            col()
                .grow(1.0)
                .gap(2.0)
                .child(
                    text(title.to_owned())
                        .font(type_::BODY_MEDIUM)
                        .color(palette.foreground),
                )
                .child(
                    text(detail.to_owned())
                        .font(type_::SMALL)
                        .color(palette.muted),
                ),
        )
        .child(actions.child(open))
}

#[cfg(test)]
mod tests {
    use rune::{Cx, Env, Pixels, Runtime, col};
    use serde_json::json;

    use super::*;
    use crate::webkit_render::RenderedHtmlSurface;

    fn read(value: &Value) -> HtmlRenderReference {
        read_html_render_reference(value).expect("a valid reference")
    }

    #[test]
    fn a_reference_reads_as_the_web_reads_it() {
        let reference = read(&json!({
            "attachmentId": "a",
            "title": "  Report  ",
            "height": 420.5,
            "heights": [[1000, 700.2], [728, 350], [1144.0, 9000]],
        }));
        assert_eq!(reference.title, "Report");
        assert_eq!(reference.height, 421.0);
        assert_eq!(
            reference.heights,
            Some(vec![(728.0, 350.0), (1000.0, 700.0), (1144.0, 2000.0)]),
            "sorted by width, each height clamped"
        );
        let blank = read(&json!({ "attachmentId": "a", "title": " \n ", "height": 10 }));
        assert_eq!((blank.title.as_str(), blank.height), ("HTML", 80.0));
        let long = read(&json!({
            "attachmentId": "a",
            "title": format!("{}😀 tail", "a".repeat(199)),
            "height": 420,
        }));
        assert_eq!(
            long.title,
            "a".repeat(199),
            "never half an emoji at 200 units"
        );
    }

    #[test]
    fn measured_heights_are_all_or_nothing() {
        for heights in [
            json!([]),
            json!([[0, 10]]),
            json!([[10_001, 10]]),
            json!([[728.5, 10]]),
            json!([[728, "tall"]]),
            json!([[728]]),
            json!([[728, 10], "x"]),
            json!(vec![[728, 10]; 25]),
            json!("728"),
        ] {
            let reference = read(&json!({
                "attachmentId": "a",
                "title": "t",
                "height": 300,
                "heights": heights,
            }));
            assert_eq!(reference.heights, None, "case {heights}");
        }
    }

    #[test]
    fn malformed_references_are_refused() {
        for value in [
            json!(null),
            json!("a"),
            json!({ "title": "t", "height": 1 }),
            json!({ "attachmentId": "", "title": "t", "height": 1 }),
            json!({ "attachmentId": "x".repeat(257), "title": "t", "height": 1 }),
            json!({ "attachmentId": "a", "title": 3, "height": 1 }),
            json!({ "attachmentId": "a", "title": "t", "height": "420" }),
            json!({ "attachmentId": "a", "title": "t" }),
        ] {
            assert_eq!(read_html_render_reference(&value), None, "case {value}");
        }
    }

    #[test]
    fn the_frame_height_follows_html_render_frame_height() {
        // Expected values from `htmlRenderFrameHeight` in packages/shared.
        let responsive = read(&json!({
            "attachmentId": "a",
            "title": "Report",
            "height": 600,
            "heights": [[728, 350], [1000, 700], [1144, 250]],
        }));
        let widths = [320.0, 728.0, 729.0, 999.0, 1000.0, 1143.0, 1144.0, 1300.0];
        let heights = widths.map(|width| html_render_frame_height(&responsive, width, None));
        assert_eq!(
            heights,
            [350.0, 350.0, 700.0, 700.0, 700.0, 700.0, 250.0, 250.0]
        );
        let tall = read(&json!({
            "attachmentId": "a",
            "title": "R",
            "height": 300,
            "heights": [[320, 900], [728, 500]],
        }));
        let capped = [320.0, 500.0, 728.0, 900.0].map(|w| html_render_frame_height(&tall, w, None));
        assert_eq!(
            capped, [300.0; 4],
            "the agent's height caps a page the server found taller"
        );
        let measured = [10.0, 419.2, 25_000.0]
            .map(|content| html_render_frame_height(&responsive, 728.0, Some(content)));
        assert_eq!(measured, [80.0, 420.0, 20_000.0]);
        let plain = read(&json!({ "attachmentId": "a", "title": "t", "height": 420 }));
        assert_eq!(html_render_frame_height(&plain, 375.0, None), 420.0);
        assert_eq!(clamp_html_render_height(420.5), 421.0);
        assert_eq!(clamp_html_render_height(-3.0), 80.0);
    }

    fn result() -> Value {
        json!({
            "htmlRender": { "attachmentId": "thread-abc-123.html", "title": "Chart", "height": 420 },
            "message": "Rendered above your reply.",
        })
    }

    #[test]
    fn the_reference_is_read_from_each_providers_envelope() {
        let result = result();
        let text = result.to_string();
        let terminal = format!(
            "Created At: 2026-11-19T02:54:02Z\nCompleted At: 2026-11-19T02:54:02Z\nCommand exited with code 0.\n\nCommand output:\n{}\r\n",
            json!({ "content": [], "structuredContent": result, "isError": false })
        );
        let cases = [
            (
                "mcp__t3-code__html_render",
                json!([{ "type": "text", "text": text }]),
            ),
            (
                "t3-code.html_render",
                json!({ "structuredContent": result, "content": [] }),
            ),
            ("t3-code-thread_1_html_render", json!(text)),
            ("html_render", result.clone()),
            ("execute", json!(text)),
            (
                "t3-code.html_render",
                json!({ "output": terminal, "exit_code": 0 }),
            ),
            ("mcp__T3_Code__html_render", result.clone()),
            ("t3-code-direct · html_render", result.clone()),
            ("mcp_t3code_html_render", result.clone()),
            ("t3_code_direct:html_render", result.clone()),
            ("html_render  completed", result.clone()),
            (
                "html_render",
                json!({ "structuredContent": null, "content": [{ "text": { "text": text } }] }),
            ),
        ];
        for (tool_name, output) in cases {
            let reference = extract_html_render_reference(tool_name, &output);
            assert_eq!(
                reference.map(|reference| reference.attachment_id),
                Some("thread-abc-123.html".to_owned()),
                "case {tool_name}: {output}"
            );
        }
    }

    #[test]
    fn other_tools_and_failed_calls_carry_no_page() {
        let result = result();
        for tool_name in [
            "mcp__github__html_render",
            "html_preview",
            "Read",
            "t3-code.html_render_extra",
        ] {
            assert_eq!(
                extract_html_render_reference(tool_name, &result),
                None,
                "case {tool_name}"
            );
        }
        let padded = json!({ "htmlRender": result["htmlRender"], "pad": "x".repeat(20_000) });
        for output in [
            json!({ "isError": true, "structuredContent": result }),
            json!({ "error": "boom", "structuredContent": result }),
            json!([{ "text": result.to_string() }, { "text": r#"{"isError":true}"# }]),
            json!(padded.to_string()),
            json!(vec![json!({ "text": "{}" }); 33]),
            json!({ "htmlRender": { "attachmentId": "", "title": "t", "height": 1 } }),
        ] {
            assert_eq!(
                extract_html_render_reference("html_render", &output),
                None,
                "case {output}"
            );
        }
    }

    struct Probe {
        reference: HtmlRenderReference,
        state: HtmlRenderState,
        expanded: usize,
        retried: usize,
    }

    fn page(probe: &Probe, _: &mut Cx<Probe>) -> El {
        col().w_full().child(card(
            &probe.reference,
            &probe.state,
            640.0,
            &Palette::new(true),
            |probe: &mut Probe, _: &mut Tx| probe.expanded += 1,
            |probe: &mut Probe| probe.retried += 1,
        ))
    }

    fn runtime(state: HtmlRenderState) -> Runtime<Probe> {
        let probe = Probe {
            reference: read(&json!({ "attachmentId": "a", "title": "Chart", "height": 420 })),
            state,
            expanded: 0,
            retried: 0,
        };
        let mut runtime = Runtime::new(probe, page, (800.0, 1200.0), Env::new(true, 2.0));
        runtime.frame(0.0);
        runtime
    }

    fn height(runtime: &Runtime<Probe>, key: &str) -> f32 {
        runtime.presented(key).expect(key).0[3]
    }

    fn shows(runtime: &Runtime<Probe>, words: &str) -> bool {
        runtime
            .elements()
            .iter()
            .any(|element| element.text.as_deref() == Some(words))
    }

    #[test]
    fn a_rendering_page_holds_its_final_height() {
        let runtime = runtime(HtmlRenderState::Pending);
        assert_eq!(height(&runtime, "html-render/a"), 420.0);
        assert!(shows(&runtime, "Chart"));
        assert!(runtime.presented("html-render/a/expand").is_none());
    }

    #[test]
    fn a_drawn_page_fits_its_snapshot_and_expands_from_a_hover_control() {
        let surface = RenderedHtmlSurface {
            pixels: Pixels::from_rgba(4, 2, vec![255; 32]),
            width_pt: 2.0,
            height_pt: 1.0,
            html_path: "/tmp/page.html".into(),
        };
        let mut runtime = runtime(HtmlRenderState::Ready(surface));
        assert_eq!(height(&runtime, "html-render/a"), 320.0, "2:1 at 640 wide");
        assert!(runtime.presented("html-render/a/page").is_some());
        let expand = "html-render/a/expand";
        let ([x, y, w, h], resting) = runtime.presented(expand).expect("the expand control");
        assert!(resting < 0.01, "hidden until hovered: {resting}");
        assert_eq!((w, h), (24.0, 24.0));
        assert!(
            (x + w - (640.0 - 8.0)).abs() < 0.5 && (y - 8.0).abs() < 0.5,
            "top-right, 8 points in: {x} {y}"
        );
        let label = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(expand))
            .and_then(|element| element.label);
        assert_eq!(label.as_deref(), Some("Expand interactive view"));
        runtime.pointer_move(320.0, 160.0);
        for _ in 0..60 {
            runtime.frame(1.0 / 60.0);
        }
        let hovered = runtime.presented(expand).expect("the expand control").1;
        assert!(hovered > 0.99, "revealed under the pointer: {hovered}");
        runtime.click(expand);
        assert_eq!(runtime.state.expanded, 1);
    }

    #[test]
    fn a_failed_page_offers_retry_and_open() {
        let mut runtime = runtime(HtmlRenderState::Failed(
            "The page could not be downloaded.".into(),
        ));
        assert!(shows(&runtime, "Unable to load Chart"));
        assert!(shows(&runtime, "The page could not be downloaded."));
        assert!(height(&runtime, "html-render/a") < HTML_RENDER_MIN_HEIGHT);
        runtime.click("html-render/a/retry");
        runtime.click("html-render/a/open");
        assert_eq!((runtime.state.retried, runtime.state.expanded), (1, 1));
    }

    #[test]
    fn where_nothing_draws_pages_the_card_still_opens_one() {
        let mut runtime = runtime(HtmlRenderState::Unavailable);
        assert!(shows(&runtime, "Chart"));
        assert!(runtime.presented("html-render/a/retry").is_none());
        runtime.click("html-render/a/open");
        assert_eq!(runtime.state.expanded, 1);
    }
}
