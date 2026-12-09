//! Links in chat Markdown (`ChatMarkdown`'s anchors): thread links drawn as
//! `MarkdownThreadLink`'s chip, file links as `MarkdownFileLink`'s, a prompt's inline context
//! references as `UserMessageContextReferenceChip`s, and web links that open in the browser.
//!
//! Rune Kit draws an icon only before `http(s)` links, so thread links are written in the hosted
//! form Nightly also reads as a thread link (`https://app.t3.codes/threads/<env>/<id>`), which
//! gives them their project's favicon (or T3's) ahead of the title, and image chips on a reserved
//! host ([`IMAGE_CHIP_LINKS`]) that gives them their thumbnail.

use std::borrow::Cow;
use std::fmt::Write as _;

use rune::{Color, oklch};
use t3_client_runtime::context_references::{
    collect_message_context_references, format_attachment_size,
};
use t3_client_runtime::view_model::MessageImage;

use crate::theme::Palette;

/// `DEFAULT_HOSTED_APP_URL`'s thread route (`HOSTED_PREFIX`).
pub const HOSTED_THREADS: &str = "https://app.t3.codes/threads/";
const V1: &str = "t3-thread://v1/";
const V2: &str = "t3-thread://v2/";

/// `CONTEXT_CHIP_ACCENTS.thread`.
const THREAD_ACCENT: (f32, f32, f32) = (0.62, 0.12, 190.0);
/// `CONTEXT_CHIP_ACCENTS.mention`, the ink of a file chip without a document kind.
const FILE_ACCENT: (f32, f32, f32) = (0.62, 0.11, 215.0);
/// `CONTEXT_CHIP_ACCENTS.image`.
const IMAGE_ACCENT: (f32, f32, f32) = (0.62, 0.136, 237.0);
/// Where an image chip's name links, by the image's attachment id: an `https` form on a
/// reserved host no browser reaches, so Rune Kit draws the thumbnail ahead of it.
pub const IMAGE_CHIP_LINKS: &str = "https://t3-context.invalid/image/";
/// Where a chip whose context is gone links (`UnresolvedChip`), by its context id.
pub const UNRESOLVED_CHIP_LINKS: &str = "https://t3-context.invalid/unresolved/";
/// What a context reference's own link starts with: an image chip's size links there, which
/// takes no icon.
pub const CONTEXT_LINKS: &str = "t3-context://";
/// `UnresolvedChip`'s tooltip.
pub const UNRESOLVED_HELP: &str = "This context is no longer available.";
/// `CONTEXT_CHIP_CONTRAST`.
const CHIP_CONTRAST: f32 = 5.0;

/// A thread a link names (`ThreadLink`): `environment_id` is `None` for a v1 link, which
/// names a thread of the message's own environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadLink {
    /// The environment, when the link names one.
    pub environment_id: Option<String>,
    /// The thread.
    pub thread_id: String,
}

/// `parseThreadLinkHref`: a `t3-thread://v1/<id>`, `t3-thread://v2/<env>/<id>` or hosted
/// `https://app.t3.codes/threads/<env>/<id>` link.
#[must_use]
pub fn parse_thread_link(href: &str) -> Option<ThreadLink> {
    let id = |text: &str| (!text.is_empty() && !text.contains('/')).then(|| text.to_owned());
    if let Some(path) = href.strip_prefix(HOSTED_THREADS) {
        let (environment, thread) = path.split_once('/')?;
        if !hosted_segment(environment) || !hosted_segment(thread) {
            return None;
        }
        return Some(ThreadLink {
            environment_id: Some(id(&percent_decode(environment)?)?),
            thread_id: id(&percent_decode(thread)?)?,
        });
    }
    if let Some(thread) = href.strip_prefix(V1) {
        return Some(ThreadLink {
            environment_id: None,
            thread_id: id(thread)?,
        });
    }
    let (environment, thread) = href.strip_prefix(V2)?.split_once('/')?;
    Some(ThreadLink {
        environment_id: Some(id(environment)?),
        thread_id: id(thread)?,
    })
}

/// `HOSTED_SEGMENT`: `[A-Za-z0-9_%-]+` runs joined by dots.
fn hosted_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.split('.').filter(|run| !run.is_empty()).count() > 0
        && !segment.starts_with('.')
        && !segment.ends_with('.')
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'%' | b'-' | b'.'))
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `hostedSegment`: `encodeURIComponent` that also escapes `.!~*'()`, so a sentence's closing
/// period never reads as part of an id.
fn hosted_escape(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// `hostedThreadLink`: the link that opens `thread_id` of `environment_id` from anywhere.
#[must_use]
pub fn hosted_thread_url(environment_id: &str, thread_id: &str) -> String {
    format!(
        "{HOSTED_THREADS}{}/{}",
        hosted_escape(environment_id),
        hosted_escape(thread_id)
    )
}

/// Where a link starts that [`normalize_thread_links`] rewrites.
fn thread_link_start(text: &str) -> Option<usize> {
    [V1, V2, HOSTED_THREADS]
        .iter()
        .filter_map(|prefix| text.find(prefix))
        .min()
}

/// A bare link's end: whitespace or an angle bracket, less trailing sentence punctuation
/// (GFM's autolink rule).
fn bare_link_end(text: &str) -> usize {
    let end = text
        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`'))
        .unwrap_or(text.len());
    let mut cut = &text[..end];
    while let Some(trimmed) = cut.strip_suffix(['.', ',', ':', ';', '!', '?', ')', ']', '*', '_']) {
        cut = trimmed;
    }
    cut.len()
}

/// Escapes the brackets and backslashes a link label cannot hold as written.
fn label_text(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    for c in title.chars() {
        if matches!(c, '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `markdown` with every thread link outside code written in its hosted form: a link's target
/// rewritten in place, and a bare or `<…>` link as `[title](hosted)` with `title(link)` (the
/// thread's current title) or "Thread". `environment_id` is the message's own, for v1 links.
pub fn normalize_thread_links<'a>(
    markdown: &'a str,
    environment_id: &str,
    title: &dyn Fn(&ThreadLink) -> Option<String>,
) -> Cow<'a, str> {
    if !markdown.contains("t3-thread://v") && !markdown.contains(HOSTED_THREADS) {
        return Cow::Borrowed(markdown);
    }
    let mut out = String::with_capacity(markdown.len() + 64);
    let mut fence: Option<(char, usize)> = None;
    for line in markdown.split_inclusive('\n') {
        let lead = line.trim_start_matches([' ', '\t', '>']);
        let marker = lead.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = marker.map_or(0, |marker| {
            lead.chars().take_while(|c| *c == marker).count()
        });
        match (fence, marker) {
            (Some((open, length)), Some(marker))
                if marker == open && run >= length && lead[run..].trim().is_empty() =>
            {
                fence = None;
                out.push_str(line);
                continue;
            }
            (Some(_), _) => {
                out.push_str(line);
                continue;
            }
            (None, Some(marker)) if run >= 3 => {
                fence = Some((marker, run));
                out.push_str(line);
                continue;
            }
            (None, _) => {}
        }
        rewrite_line(line, environment_id, title, &mut out);
    }
    Cow::Owned(out)
}

/// [`normalize_thread_links`] over `segment`, a line outside a fence, skipping inline code
/// spans.
fn rewrite_line(
    segment: &str,
    environment_id: &str,
    title: &dyn Fn(&ThreadLink) -> Option<String>,
    out: &mut String,
) {
    let mut rest = segment;
    loop {
        let tick = rest.find('`');
        let next = thread_link_start(rest);
        match (tick, next) {
            (Some(tick), next) if next.is_none_or(|next| tick < next) => {
                let ticks = rest[tick..].chars().take_while(|c| *c == '`').count();
                let fence = "`".repeat(ticks);
                let after = &rest[tick + ticks..];
                let close = after
                    .find(fence.as_str())
                    .map_or(tick + ticks, |close| tick + ticks + close + ticks);
                out.push_str(&rest[..close]);
                rest = &rest[close..];
            }
            (_, Some(start)) => {
                let before = &rest[..start];
                let tail = &rest[start..];
                let destination = before.ends_with("](");
                let angled = before.ends_with('<');
                let end = if destination {
                    tail.find([')', ' ', '\n']).unwrap_or(tail.len())
                } else if angled {
                    tail.find('>').unwrap_or_else(|| bare_link_end(tail))
                } else {
                    bare_link_end(tail)
                };
                let href = &tail[..end];
                let Some(named) = parse_thread_link(href) else {
                    out.push_str(&rest[..start + end.max(1)]);
                    rest = &rest[start + end.max(1)..];
                    continue;
                };
                let environment = named.environment_id.as_deref().unwrap_or(environment_id);
                let hosted = hosted_thread_url(environment, &named.thread_id);
                if destination {
                    out.push_str(before);
                    out.push_str(&hosted);
                    rest = &tail[end..];
                    continue;
                }
                let label = title(&named).unwrap_or_else(|| "Thread".to_owned());
                let (before, after) = if angled && tail[end..].starts_with('>') {
                    (&before[..before.len() - 1], &tail[end + 1..])
                } else {
                    (before, &tail[end..])
                };
                out.push_str(before);
                out.push('[');
                out.push_str(&label_text(&label));
                out.push_str("](");
                out.push_str(&hosted);
                out.push(')');
                rest = after;
            }
            _ => {
                out.push_str(rest);
                return;
            }
        }
    }
}

/// `resolveMarkdownFileLinkMeta` for what this client can open: a `file://` URL or an
/// absolute path, as the path it names (a `#L12` fragment dropped).
#[must_use]
pub fn file_link_path(href: &str) -> Option<String> {
    let path = if let Some(rest) = href.strip_prefix("file://") {
        percent_decode(rest.strip_prefix("localhost").unwrap_or(rest))?
    } else if href.starts_with('/') && !href.starts_with("//") {
        href.to_owned()
    } else {
        return None;
    };
    let path = path.split('#').next().unwrap_or_default();
    (path.starts_with('/') && path.len() > 1).then(|| path.to_owned())
}

/// The last segment of `path`: a file chip's label when its link has none.
#[must_use]
pub fn file_name(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

/// `contextChipVariables`' ink for one accent: its lightness moved, only away from the
/// canvas, until it reads at 5:1 on every surface a chip sits on.
fn chip_ink(palette: &Palette, (lightness, chroma, hue): (f32, f32, f32)) -> Color {
    let mut surfaces = vec![palette.background, palette.card, palette.popover];
    if message_matches_canvas(palette) {
        surfaces.push(palette.message);
    }
    let contrast = |ink: Color| {
        surfaces
            .iter()
            .map(|surface| {
                let (a, b) = (ink.luminance() + 0.05, surface.luminance() + 0.05);
                a.max(b) / a.min(b)
            })
            .fold(f32::INFINITY, f32::min)
    };
    let (black, white) = (contrast(Color::BLACK), contrast(Color::WHITE));
    let lighter = white > black;
    let minimum = CHIP_CONTRAST.min(black.max(white));
    let base = oklch(lightness, chroma, hue);
    if contrast(base) >= minimum {
        return base;
    }
    let (mut low, mut high) = if lighter {
        (lightness, 1.0)
    } else {
        (0.0, lightness)
    };
    for _ in 0..18 {
        let mid = f32::midpoint(low, high);
        if (contrast(oklch(mid, chroma, hue)) >= minimum) == lighter {
            high = mid;
        } else {
            low = mid;
        }
    }
    oklch(if lighter { high } else { low }, chroma, hue)
}

/// `--context-chip-thread` in `palette`.
#[must_use]
pub fn thread_ink(palette: &Palette) -> Color {
    chip_ink(palette, THREAD_ACCENT)
}

/// `--context-chip-mention`, a file chip's ink, in `palette`.
#[must_use]
pub fn file_ink(palette: &Palette) -> Color {
    chip_ink(palette, FILE_ACCENT)
}

/// `--context-chip-image`, an image chip's ink, in `palette`.
#[must_use]
pub fn image_ink(palette: &Palette) -> Color {
    chip_ink(palette, IMAGE_ACCENT)
}

/// Whether the message bubble is as dark as the canvas, as `contextChipVariables` measures it.
fn message_matches_canvas(palette: &Palette) -> bool {
    (palette.message.luminance() < 0.179) == (palette.background.luminance() < 0.179)
}

/// A chip's ink inside a user's message (`--context-chip-message-ink`): the message's own where
/// its bubble is the canvas's opposite, else the chip's `ink`.
#[must_use]
pub fn message_chip_ink(palette: &Palette, ink: Color) -> Color {
    if message_matches_canvas(palette) {
        ink
    } else {
        palette.message_foreground
    }
}

/// `text` escaped to read as itself in Markdown: every ASCII punctuation mark backslashed.
fn markdown_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for character in text.chars() {
        if character.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(character);
    }
    out
}

/// Byte ranges of `markdown`'s inline code spans, where a reference stays as written.
fn code_spans(markdown: &str) -> Vec<std::ops::Range<usize>> {
    let mut spans = Vec::new();
    let mut at = 0;
    while let Some(tick) = markdown[at..].find('`').map(|tick| at + tick) {
        let ticks = markdown[tick..]
            .bytes()
            .take_while(|byte| *byte == b'`')
            .count();
        let fence = &markdown[tick..tick + ticks];
        let Some(close) = markdown[tick + ticks..].find(fence) else {
            at = tick + ticks;
            continue;
        };
        let end = tick + ticks + close + ticks;
        spans.push(tick..end);
        at = end;
    }
    spans
}

/// A user's `markdown` with each inline context reference (Nightly's `t3-context` link, or the
/// provider's `[Image: …; ref=…]`) outside code drawn as `UserMessageContextReferenceChip` does:
/// an image one of `images` is bound to as its name linked to [`IMAGE_CHIP_LINKS`] (its
/// thumbnail ahead) and its size in small type linked to [`CONTEXT_LINKS`]; an image whose
/// attachment is gone as an unresolved chip; and another kind as its label.
#[must_use]
pub fn context_chip_markdown<'a>(markdown: &'a str, images: &[MessageImage]) -> Cow<'a, str> {
    let references = collect_message_context_references(markdown);
    if references.is_empty() {
        return Cow::Borrowed(markdown);
    }
    let code = code_spans(markdown);
    let mut out = String::with_capacity(markdown.len() + 64);
    let mut at = 0;
    for reference in references {
        if code
            .iter()
            .any(|span| span.start <= reference.start && reference.end <= span.end)
        {
            continue;
        }
        out.push_str(&markdown[at..reference.start]);
        at = reference.end;
        if reference.kind != "image" {
            out.push_str(&markdown_text(&reference.label));
            continue;
        }
        let bound = images
            .iter()
            .find(|image| image.context_id.as_deref() == Some(reference.context_id.as_str()));
        let Some(image) = bound else {
            let _ = write!(
                out,
                "[{}]({UNRESOLVED_CHIP_LINKS}{})",
                markdown_text(&reference.label),
                hosted_escape(&reference.context_id)
            );
            continue;
        };
        let _ = write!(
            out,
            "[{}]({IMAGE_CHIP_LINKS}{})",
            markdown_text(&crate::attachments::middle_truncate_name(&image.name, 36)),
            hosted_escape(&image.id)
        );
        if let Some(size) = image.size_bytes {
            let _ = write!(
                out,
                "\u{a0}[{}]({CONTEXT_LINKS}v1/image/{})",
                markdown_text(&format_attachment_size(size)),
                reference.context_id
            );
        }
    }
    out.push_str(&markdown[at..]);
    Cow::Owned(out)
}

/// The attachment an image chip's name link shows.
#[must_use]
pub fn image_chip_attachment(url: &str) -> Option<String> {
    percent_decode(url.strip_prefix(IMAGE_CHIP_LINKS)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titled(link: &ThreadLink) -> Option<String> {
        (link.thread_id == "t-2").then(|| "Fix [CI] flake".to_owned())
    }

    #[test]
    fn thread_links_parse_in_every_written_form() {
        let v2 = parse_thread_link("t3-thread://v2/env-1/t-2").expect("v2");
        assert_eq!(
            (v2.environment_id.as_deref(), v2.thread_id.as_str()),
            (Some("env-1"), "t-2")
        );
        let v1 = parse_thread_link("t3-thread://v1/t-2").expect("v1");
        assert_eq!((v1.environment_id, v1.thread_id.as_str()), (None, "t-2"));
        let hosted = parse_thread_link(&hosted_thread_url("env 1", "t.2")).expect("hosted");
        assert_eq!(
            (hosted.environment_id.as_deref(), hosted.thread_id.as_str()),
            (Some("env 1"), "t.2"),
            "hosted segments escape and decode their own punctuation"
        );
        for broken in [
            "t3-thread://v2/env-1",
            "t3-thread://v2//t",
            "t3-thread://v3/a/b",
            "https://example.com/threads/a/b",
        ] {
            assert_eq!(parse_thread_link(broken), None, "{broken}");
        }
    }

    #[test]
    fn thread_links_take_their_hosted_form_outside_code() {
        let markdown = "See t3-thread://v2/env-1/t-2. Or [the old one](t3-thread://v1/t-9) \
            and <t3-thread://v2/env-1/t-3>, not `t3-thread://v2/env-1/t-2`.\n\
            ```sh\necho t3-thread://v2/env-1/t-2\n```\n";
        let written = normalize_thread_links(markdown, "env-1", &titled);
        assert_eq!(
            written,
            "See [Fix \\[CI\\] flake](https://app.t3.codes/threads/env-1/t-2). Or \
             [the old one](https://app.t3.codes/threads/env-1/t-9) and \
             [Thread](https://app.t3.codes/threads/env-1/t-3), not \
             `t3-thread://v2/env-1/t-2`.\n```sh\necho t3-thread://v2/env-1/t-2\n```\n"
        );
        assert!(matches!(
            normalize_thread_links("no links here", "env-1", &titled),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn file_links_name_absolute_paths() {
        assert_eq!(
            file_link_path("file:///w/postplan/src/links%20v2.ts#L4").as_deref(),
            Some("/w/postplan/src/links v2.ts")
        );
        assert_eq!(
            file_link_path("/w/postplan/README.md").as_deref(),
            Some("/w/postplan/README.md")
        );
        assert_eq!(file_link_path("https://t3.codes"), None);
        assert_eq!(file_link_path("src/lib.rs"), None);
        assert_eq!(file_name("/w/postplan/src/links.ts"), "links.ts");
    }

    #[test]
    fn a_prompts_references_become_chip_links_without_their_ids() {
        let image = MessageImage {
            id: "att 1".into(),
            name: "shot_1.png".into(),
            mime_type: "image/png".into(),
            size_bytes: Some(168_000),
            context_id: Some("image_l1".into()),
        };
        let markdown = "See ![shot_1.png](t3-context://v1/image/image_l1) and \
            [Image: old.png; ref=image_old], [notes](t3-context://v1/file/file_1), not \
            `![x](t3-context://v1/image/image_l1)`.";
        assert_eq!(
            context_chip_markdown(markdown, &[image]),
            "See [shot\\_1\\.png](https://t3-context.invalid/image/att%201)\u{a0}\
             [165 KB](t3-context://v1/image/image_l1) and \
             [old\\.png](https://t3-context.invalid/unresolved/image_old), notes, not \
             `![x](t3-context://v1/image/image_l1)`."
        );
        assert_eq!(
            image_chip_attachment("https://t3-context.invalid/image/att%201").as_deref(),
            Some("att 1")
        );
        assert!(matches!(
            context_chip_markdown("no chips here", &[]),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn chip_inks_read_at_five_to_one_in_both_themes() {
        for dark in [false, true] {
            let palette = Palette::new(dark);
            for ink in [
                thread_ink(&palette),
                file_ink(&palette),
                image_ink(&palette),
            ] {
                let (a, b) = (
                    ink.luminance() + 0.05,
                    palette.background.luminance() + 0.05,
                );
                assert!(a.max(b) / a.min(b) >= 4.9, "dark={dark}");
            }
        }
    }
}
