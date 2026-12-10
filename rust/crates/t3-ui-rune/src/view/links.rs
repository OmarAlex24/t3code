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

/// `resolveMarkdownFileLinkMeta` for what this client can open: a file chip's target with its
/// `:line` position ([`FILE_CHIP_LINKS`]), or a `file://` URL or absolute path, as the path it
/// names (a `#L12` fragment dropped).
#[must_use]
pub fn file_link_path(href: &str) -> Option<String> {
    if href.starts_with(FILE_CHIP_LINKS) {
        return file_chip_target(href);
    }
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

/// Where a file chip links (`MarkdownFileLink`), by its percent-encoded path and position: an
/// `https` form on a reserved host no browser reaches, so Rune Kit draws its file icon ahead.
pub const FILE_CHIP_LINKS: &str = "https://t3-file.invalid/";

/// A path and the lines it points at (`FilePathPosition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePosition {
    /// The path, without its position.
    pub path: String,
    /// The line, when one is named.
    pub line: Option<u32>,
    /// The column on it.
    pub column: Option<u32>,
    /// The last line of a range such as `:42-64`.
    pub end_line: Option<u32>,
}

/// Leading ASCII digits of `text` as a number, and the rest.
fn digits(text: &str) -> Option<(u32, &str)> {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    Some((text[..end].parse().ok()?, &text[end..]))
}

/// `splitFilePathPosition`: a `:12`, `:12:3` or `:12-40` suffix, or a `#L12`, `#L12C3` or
/// `#L12-L40` fragment, split off `target`.
#[must_use]
pub fn split_file_position(target: &str) -> FilePosition {
    let whole = |path: &str| FilePosition {
        path: path.to_owned(),
        line: None,
        column: None,
        end_line: None,
    };
    let finish = |path: &str, line: u32, second: Option<(char, u32)>| FilePosition {
        path: path.to_owned(),
        line: (line > 0).then_some(line),
        column: second
            .filter(|(kind, column)| *kind == 'C' && *column > 0)
            .map(|(_, column)| column),
        end_line: second
            .filter(|(kind, end)| *kind == '-' && line > 0 && *end > line)
            .map(|(_, end)| end),
    };
    if let Some((path, fragment)) = target.split_once('#') {
        let Some(rest) = fragment
            .strip_prefix('L')
            .or_else(|| fragment.strip_prefix('l'))
        else {
            return whole(path);
        };
        let Some((line, rest)) = digits(rest) else {
            return whole(path);
        };
        let second = if let Some(column) = rest.strip_prefix(['C', 'c']) {
            digits(column)
                .filter(|(_, tail)| tail.is_empty())
                .map(|(c, _)| ('C', c))
        } else if let Some(end) = rest.strip_prefix('-') {
            let end = end.strip_prefix(['L', 'l']).unwrap_or(end);
            digits(end)
                .filter(|(_, tail)| tail.is_empty())
                .map(|(e, _)| ('-', e))
        } else if rest.is_empty() {
            None
        } else {
            return whole(path);
        };
        return finish(path, line, second);
    }
    // `:line`, then `:column` or `-end`, at the very end.
    let Some(colon) = target.rfind(':') else {
        return whole(target);
    };
    let tail = &target[colon + 1..];
    if let Some((last, "")) = digits(tail) {
        let head = &target[..colon];
        if let Some(inner) = head.rfind(':')
            && let Some((line, "")) = digits(&head[inner + 1..])
        {
            return finish(&head[..inner], line, Some(('C', last)));
        }
        return finish(head, last, None);
    }
    if let Some((line, rest)) = digits(tail)
        && let Some(end) = rest.strip_prefix('-')
        && let Some((end, "")) = digits(end)
    {
        return finish(&target[..colon], line, Some(('-', end)));
    }
    whole(target)
}

/// `buildFileLinkParentSuffixByPath`: for paths sharing a file name, the fewest trailing parent
/// folders (two at least) that tell each apart.
#[must_use]
pub fn parent_suffixes(paths: &[String]) -> std::collections::HashMap<String, String> {
    use std::collections::HashMap;
    let mut groups: HashMap<&str, Vec<&str>> = HashMap::new();
    for path in paths {
        let name = file_name(path);
        if name.is_empty() {
            continue;
        }
        let group = groups.entry(name).or_default();
        if !group.contains(&path.as_str()) {
            group.push(path);
        }
    }
    let mut suffixes = HashMap::new();
    for group in groups.values().filter(|group| group.len() > 1) {
        let parents: Vec<Vec<&str>> = group
            .iter()
            .map(|path| {
                let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
                segments[..segments.len().saturating_sub(1)].to_vec()
            })
            .collect();
        let mut counts: HashMap<String, usize> = HashMap::new();
        for segments in &parents {
            for depth in 1..=segments.len() {
                *counts
                    .entry(segments[segments.len() - depth..].join("/"))
                    .or_default() += 1;
            }
        }
        for (path, segments) in group.iter().zip(&parents) {
            if segments.is_empty() {
                continue;
            }
            let unique = (1..=segments.len())
                .find(|&depth| {
                    counts.get(&segments[segments.len() - depth..].join("/")) == Some(&1)
                })
                .unwrap_or(segments.len());
            let depth = segments.len().min(unique.max(2));
            suffixes.insert(
                (*path).to_owned(),
                segments[segments.len() - depth..].join("/"),
            );
        }
    }
    suffixes
}

/// `fileLinkLabel`: `name`, the parent `suffix` when another chip shares the name, and its
/// lines (`L12`, `L12–40`, `L12:C3`), joined by ` · `.
#[must_use]
pub fn file_link_label(position: &FilePosition, suffix: Option<&str>) -> String {
    let lines = position
        .line
        .map(|line| match (position.end_line, position.column) {
            (Some(end), _) => format!("L{line}\u{2013}{end}"),
            (None, Some(column)) => format!("L{line}:C{column}"),
            (None, None) => format!("L{line}"),
        });
    [
        Some(file_name(&position.path).to_owned()),
        suffix.map(str::to_owned),
        lines,
    ]
    .into_iter()
    .flatten()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" \u{00b7} ")
}

/// `EXTENSIONLESS_FILE_NAMES`: names that are files without an extension.
const EXTENSIONLESS: &[&str] = &[
    "Makefile",
    "Dockerfile",
    "Justfile",
    "Procfile",
    "Gemfile",
    "Rakefile",
    "LICENSE",
    "README",
    "CHANGELOG",
    "Brewfile",
    "Vagrantfile",
    "Caddyfile",
];

/// `inlineCodeFilePathCandidate`: the path an inline code span names, with its position, or
/// `None` for code that is not a file reference (a bare `name.rs` with no folder or line, a URL,
/// a version, an elided `…/` path).
#[must_use]
pub fn inline_code_file_candidate(code: &str) -> Option<&str> {
    let code = code.trim();
    if code.is_empty() || code.contains(['`', '<', '>']) || code.contains(char::is_whitespace) {
        return None;
    }
    let position = split_file_position(code);
    let has_position = position.line.is_some();
    let path = position.path.as_str();
    if !has_position && !path.contains('/') {
        return None;
    }
    if path
        .split('/')
        .any(|segment| segment.starts_with("...") || segment == "\u{2026}")
    {
        return None;
    }
    let explicit = path.starts_with('/')
        || path.starts_with("./")
        || path.starts_with("../")
        || path.starts_with("~/");
    if !explicit {
        if path.ends_with('/') || path.contains("://") {
            return None;
        }
        let first = path.split('/').next().unwrap_or_default();
        // `github.com/org/repo`: a host, not a folder.
        if path.contains('/')
            && first.contains('.')
            && !first.starts_with('.')
            && first
                .rsplit('.')
                .next()
                .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
        {
            return None;
        }
        let name = file_name(path);
        let extension = name.rsplit_once('.').map(|(_, extension)| extension);
        let versioned = name.char_indices().any(|(at, c)| {
            c.is_ascii_digit()
                && name[at + 1..].starts_with('.')
                && name[at + 2..].starts_with(|n: char| n.is_ascii_digit())
        });
        if versioned {
            return None;
        }
        let has_extension = extension.is_some_and(|extension| {
            !extension.is_empty()
                && extension
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        });
        if !has_extension && !EXTENSIONLESS.contains(&name) {
            return None;
        }
    }
    Some(code)
}

/// `inferHomeFromCwd`: the home folder `/Users/<name>` or `/home/<name>` a checkout sits in.
fn home_of(cwd: &str) -> Option<&str> {
    for root in ["/Users/", "/home/"] {
        if let Some(rest) = cwd.strip_prefix(root) {
            let name = rest.split('/').next().filter(|name| !name.is_empty())?;
            return Some(&cwd[..root.len() + name.len()]);
        }
    }
    None
}

/// `candidate` as an absolute path: `~/` under the checkout's home, a relative one under `cwd`.
fn absolute_target(candidate: &str, cwd: Option<&str>) -> Option<String> {
    if candidate.starts_with('/') {
        return Some(candidate.to_owned());
    }
    let cwd = cwd.filter(|cwd| cwd.starts_with('/'))?;
    if let Some(rest) = candidate.strip_prefix("~/") {
        return Some(format!("{}/{rest}", home_of(cwd)?));
    }
    let mut parts: Vec<&str> = cwd.split('/').filter(|part| !part.is_empty()).collect();
    for part in candidate.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let joined = format!("/{}", parts.join("/"));
    // A trailing slash marks a folder; keep it for the icon.
    Some(if candidate.ends_with('/') && !joined.ends_with('/') {
        format!("{joined}/")
    } else {
        joined
    })
}

/// `PROMPT_LINK_MAX_PROMPT_LENGTH`, in UTF-16 units as JavaScript counts them.
const PROMPT_LINK_MAX: usize = 8_000;

/// `promptLinkFor`: the hosted app's link that starts a thread with `prompt`
/// (`buildNewThreadLink`), or `None` for an empty prompt or one too long for a link.
#[must_use]
pub fn prompt_link(prompt: &str) -> Option<String> {
    let prompt = prompt.replace("\r\n", "\n").replace('\r', "\n");
    let prompt = prompt.trim();
    if prompt.is_empty() || prompt.encode_utf16().count() > PROMPT_LINK_MAX {
        return None;
    }
    // `URLSearchParams` encodes as a form does: spaces as `+`.
    let mut query = String::with_capacity(prompt.len());
    for byte in prompt.bytes() {
        match byte {
            b' ' => query.push('+'),
            byte if byte.is_ascii_alphanumeric() || b"*-._".contains(&byte) => {
                query.push(char::from(byte));
            }
            byte => {
                let _ = write!(query, "%{byte:02X}");
            }
        }
    }
    Some(format!("https://app.t3.codes/new?prompt={query}"))
}

/// Percent-encodes what a link destination cannot hold as written.
fn encode_target(target: &str) -> String {
    let mut out = String::with_capacity(target.len());
    for byte in target.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~:@!$&'*+,;=".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// The `#L…` fragment Markdown keeps of a file link's position, spelled as `:` suffixes so a
/// [`FILE_CHIP_LINKS`] link carries one form.
fn chip_target(position: &FilePosition) -> String {
    match (position.line, position.end_line, position.column) {
        (Some(line), Some(end), _) => format!("{}:{line}-{end}", position.path),
        (Some(line), None, Some(column)) => format!("{}:{line}:{column}", position.path),
        (Some(line), None, None) => format!("{}:{line}", position.path),
        (None, ..) => position.path.clone(),
    }
}

/// A file link's or path-shaped code span's chip in `markdown` outside fences: Nightly's label
/// (`name · L12`, a parent suffix where names repeat) linking to [`FILE_CHIP_LINKS`], which
/// carries the file's icon. Relative paths in code spans resolve from `cwd`.
#[must_use]
pub fn file_chip_markdown<'a>(markdown: &'a str, cwd: Option<&str>) -> Cow<'a, str> {
    if !markdown.contains('`') && !markdown.contains("](") {
        return Cow::Borrowed(markdown);
    }
    // Two passes over the same spans: the targets first, for the parent suffixes.
    let mut spans: Vec<(std::ops::Range<usize>, FilePosition)> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut at = 0;
    for line in markdown.split_inclusive('\n') {
        let start = at;
        at += line.len();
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
                continue;
            }
            (Some(_), _) => continue,
            (None, Some(marker)) if run >= 3 => {
                fence = Some((marker, run));
                continue;
            }
            (None, _) => {}
        }
        scan_line(line, start, cwd, &mut spans);
    }
    if spans.is_empty() {
        return Cow::Borrowed(markdown);
    }
    let paths: Vec<String> = spans
        .iter()
        .map(|(_, position)| position.path.trim_end_matches('/').to_owned())
        .collect();
    let suffixes = parent_suffixes(&paths);
    let mut out = String::with_capacity(markdown.len() + spans.len() * 32);
    let mut last = 0;
    for ((range, position), path) in spans.iter().zip(&paths) {
        out.push_str(&markdown[last..range.start]);
        let label = file_link_label(position, suffixes.get(path).map(String::as_str));
        let _ = write!(
            out,
            "[{}]({FILE_CHIP_LINKS}{})",
            label_text(&label),
            encode_target(&chip_target(position))
        );
        last = range.end;
    }
    out.push_str(&markdown[last..]);
    Cow::Owned(out)
}

/// The file links and path-shaped code spans of `line` (starting at `offset` in the document).
fn scan_line(
    line: &str,
    offset: usize,
    cwd: Option<&str>,
    spans: &mut Vec<(std::ops::Range<usize>, FilePosition)>,
) {
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'`' => {
                let ticks = line[index..].chars().take_while(|c| *c == '`').count();
                let fence = &line[index..index + ticks];
                let body_start = index + ticks;
                let Some(close) = line[body_start..].find(fence) else {
                    index = body_start;
                    continue;
                };
                let end = body_start + close + ticks;
                // A code span that is the label of a link stays inside it.
                let in_label = line[..index]
                    .rfind('[')
                    .is_some_and(|open| !line[open..index].contains(']'));
                if !in_label
                    && let Some(candidate) =
                        inline_code_file_candidate(&line[body_start..body_start + close])
                {
                    let position = split_file_position(candidate);
                    if let Some(path) = absolute_target(&position.path, cwd) {
                        spans.push((
                            offset + index..offset + end,
                            FilePosition { path, ..position },
                        ));
                    }
                }
                index = end;
            }
            b'[' if index == 0 || bytes[index - 1] != b'!' => {
                let Some(close) = label_end(&line[index..]) else {
                    index += 1;
                    continue;
                };
                let after = index + close + 1;
                if !line[after..].starts_with('(') {
                    index = after;
                    continue;
                }
                let destination = &line[after + 1..];
                let (href, length) = if let Some(angled) = destination.strip_prefix('<') {
                    let Some(end) = angled.find('>') else {
                        index = after;
                        continue;
                    };
                    (&angled[..end], end + 2)
                } else {
                    let end = destination.find([')', ' ']).unwrap_or(destination.len());
                    (&destination[..end], end)
                };
                let Some(rest) = destination.get(length..).and_then(|rest| rest.find(')')) else {
                    index = after;
                    continue;
                };
                let end = after + 1 + length + rest + 1;
                if let Some(target) = file_link_target(href) {
                    spans.push((offset + index..offset + end, split_file_position(&target)));
                }
                index = end;
            }
            _ => index += line[index..].chars().next().map_or(1, char::len_utf8),
        }
    }
}

/// Where a link label opened at `text[0]` closes, nested brackets and escapes included.
fn label_end(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut escaped = false;
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

/// A Markdown link's file target: a `file://` URL or an absolute path, decoded, with its
/// position (a `#L12` fragment as written).
fn file_link_target(href: &str) -> Option<String> {
    let path = if let Some(rest) = href.strip_prefix("file://") {
        percent_decode(rest.strip_prefix("localhost").unwrap_or(rest))?
    } else if href.starts_with('/') && !href.starts_with("//") {
        percent_decode(href).unwrap_or_else(|| href.to_owned())
    } else {
        return None;
    };
    (path.starts_with('/') && path.len() > 1).then_some(path)
}

/// A file chip's target ([`FILE_CHIP_LINKS`]): the path and its position.
#[must_use]
pub fn file_chip_target(url: &str) -> Option<String> {
    percent_decode(url.strip_prefix(FILE_CHIP_LINKS)?).filter(|path| path.starts_with('/'))
}

/// What a file chip's icon shows (`PierreEntryIcon`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileIcon {
    /// Lucide `folder` in `--icon-muted`.
    Folder,
    /// Pierre's Rust gear.
    Rust,
    /// Pierre's document.
    Document,
    /// A macOS app bundle (`R3.app`): the web shows its native icon over the folder it falls
    /// back to, here or on another machine.
    AppBundle,
}

impl FileIcon {
    /// The icon `path` (no position) takes; `is_dir` says whether it is a folder.
    #[must_use]
    pub fn of(path: &str, is_dir: bool) -> Self {
        if std::path::Path::new(path.trim_end_matches('/'))
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
        {
            Self::AppBundle
        } else if is_dir || path.ends_with('/') {
            Self::Folder
        } else if std::path::Path::new(path)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("rs"))
        {
            Self::Rust
        } else {
            Self::Document
        }
    }

    /// Its SVG: Pierre's 16-point glyphs in `ICON_COLORS`' light or dark ink, Lucide's folder
    /// stroked in `muted`.
    #[must_use]
    pub fn svg(self, dark: bool, muted: Color) -> String {
        let pierre = |body: &str, light: &str, dark_ink: &str| {
            let ink = if dark { dark_ink } else { light };
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" color="{ink}" style="color:{ink}">{}</svg>"#,
                body.replace("currentColor", ink)
            )
        };
        match self {
            Self::Rust => pierre(PIERRE_RUST, "#d47628", "#ffa359"),
            Self::Document => pierre(PIERRE_DEFAULT, "#84848a", "#adadb1"),
            Self::Folder | Self::AppBundle => format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">{}</svg>"#,
                crate::icons::FOLDER
                    .body
                    .replace("currentColor", &muted.hex())
            ),
        }
    }
}

/// Whether `path` is a folder on this machine (`useFileMetadata`'s kind), remembered per path:
/// icons are asked for on every layout. A path elsewhere reads as a file.
#[must_use]
pub fn is_local_dir(path: &str) -> bool {
    static KNOWN: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, bool>>> =
        std::sync::LazyLock::new(Default::default);
    let mut known = KNOWN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(&dir) = known.get(path) {
        return dir;
    }
    let dir = std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir());
    if known.len() > 4_096 {
        known.clear();
    }
    known.insert(path.to_owned(), dir);
    dir
}

/// `@pierre/trees`' `file-tree-builtin-rust` symbol.
const PIERRE_RUST: &str = "<path fill=\"currentColor\" fill-rule=\"evenodd\" d=\"M8 .8a.2.2 0 0 1 .18.1l.38.6.16.02.5-.53.01-.01a.2.2 0 0 1 .33.08l.25.68.16.05.59-.43h.02a.2.2 0 0 1 .3.14l.12.71.15.08.65-.3a.2.2 0 0 1 .2.02.2.2 0 0 1 .1.18l-.03.72.12.1.71-.16a.2.2 0 0 1 .25.25l-.17.7q.06.06.1.13l.73-.03A.2.2 0 0 1 14 4a.2.2 0 0 1 .02.2l-.3.66.08.14.71.12a.2.2 0 0 1 .14.32l-.43.59.05.16.68.25a.2.2 0 0 1 .07.35l-.53.49.01.16.62.38a.2.2 0 0 1 0 .36l-.62.38-.01.16.53.5a.2.2 0 0 1-.07.34l-.68.25-.05.16.43.59a.2.2 0 0 1-.14.32l-.72.12-.07.15.3.65a.2.2 0 0 1-.02.2.2.2 0 0 1-.18.1l-.72-.03-.1.13.16.7a.2.2 0 0 1-.25.25l-.7-.17-.13.1.03.73a.2.2 0 0 1-.1.18.2.2 0 0 1-.2.02l-.66-.3-.14.08-.12.71a.2.2 0 0 1-.32.14l-.59-.43-.16.05-.25.68a.2.2 0 0 1-.34.07l-.5-.53-.16.01-.38.62a.2.2 0 0 1-.36 0l-.38-.62-.16-.01-.5.53a.2.2 0 0 1-.34-.07l-.25-.68-.16-.05-.59.43a.2.2 0 0 1-.32-.14L5 13.78l-.15-.07-.65.3a.2.2 0 0 1-.2-.02.2.2 0 0 1-.1-.18l.03-.72-.13-.1-.7.16a.2.2 0 0 1-.25-.25l.17-.7-.1-.13-.73.03a.2.2 0 0 1-.2-.3l.3-.66-.08-.14-.71-.12a.2.2 0 0 1-.14-.32l.43-.59-.05-.16-.68-.25A.2.2 0 0 1 1 9.22l.53-.5-.02-.16-.6-.38A.2.2 0 0 1 .8 8a.2.2 0 0 1 .1-.18l.6-.38.02-.16-.53-.5a.2.2 0 0 1 .07-.34l.68-.25.05-.16-.43-.59a.2.2 0 0 1 .14-.32L2.2 5l.08-.15L2 4.2a.2.2 0 0 1 .2-.3l.72.03.1-.13-.16-.7a.2.2 0 0 1 .25-.25l.7.16.13-.1-.03-.72A.2.2 0 0 1 4 2a.2.2 0 0 1 .2-.02l.65.3L5 2.2l.12-.71v-.03a.2.2 0 0 1 .32-.1l.59.41.16-.04.25-.68.01-.02A.2.2 0 0 1 6.8.99l.49.53.16-.02.38-.61.02-.02A.2.2 0 0 1 8 .79M6.8 9.45h1.26l.06.01q.03.01.03.05v1.52q0 .07-.09.06h-4.5A5.4 5.4 0 0 0 8 13.42a5.4 5.4 0 0 0 4.45-2.33h-2.42c-.36 0-.68-.5-.77-.75-.08-.22-.2-.91-.25-1.12-.15-.61-.59-.71-.78-.73H6.8zM8 2.58a5.4 5.4 0 0 0-4.07 1.85h5.74l.17.02c.23.03.6.12.96.35.34.23.83.68.83 1.4 0 .66-.55 1.16-1.08 1.5.42.33.7.53.86 1.44.04.17.34.32.62.29.29-.03.62-.16.62-.75v-.24q0-.1.07-.1h.68A5.43 5.43 0 0 0 8 2.59M2.96 6.03a5.4 5.4 0 0 0-.19 3.37h1.66V6.03zM6.8 7.06h1.66c.35 0 .77-.12.77-.47 0-.42-.55-.53-.65-.53H6.8z\" clip-rule=\"evenodd\"/>";
/// `@pierre/trees`' `file-tree-builtin-default` symbol.
const PIERRE_DEFAULT: &str = "<path fill=\"currentColor\" d=\"M8 1v3a3 3 0 0 0 3 3h3v5.5a2.5 2.5 0 0 1-2.5 2.5h-7A2.5 2.5 0 0 1 2 12.5v-9A2.5 2.5 0 0 1 4.5 1z\" class=\"bg\" opacity=\".4\"/> <path fill=\"currentColor\" d=\"M9.5 1a.5.5 0 0 1 .354.146l4 4A.5.5 0 0 1 14 5.5V6h-3a2 2 0 0 1-2-2V1z\" class=\"fg\"/>";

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

    #[test]
    fn file_positions_and_labels_read_as_nightlys_chips() {
        let at = |target: &str| file_link_label(&split_file_position(target), None);
        assert_eq!(at("/w/src/linear.rs:401"), "linear.rs \u{b7} L401");
        assert_eq!(
            at("/w/src/pull_requests.rs:23-373"),
            "pull_requests.rs \u{b7} L23\u{2013}373"
        );
        assert_eq!(at("/w/src/rpc.rs#L12-L40"), "rpc.rs \u{b7} L12\u{2013}40");
        assert_eq!(at("/w/src/rpc.rs:12:3"), "rpc.rs \u{b7} L12:C3");
        assert_eq!(at("/w/src/rpc.rs#L7C2"), "rpc.rs \u{b7} L7:C2");
        assert_eq!(at("/w/.t3"), ".t3");
        assert_eq!(at("/w/.t3/"), ".t3");
        assert_eq!(
            split_file_position("/w/a.rs:0").line,
            None,
            "line 0 names no line"
        );
    }

    #[test]
    fn only_path_shaped_code_spans_become_file_chips() {
        for chip in [
            "linear.rs:401",
            "src/view/links.rs",
            "./scripts/dev.sh",
            "~/.t3/userdata/themes/",
            "/abs/path/rpc.rs",
            "crates/t3-ui-rune/Cargo.toml",
            "docker/Dockerfile",
        ] {
            assert!(
                inline_code_file_candidate(chip).is_some(),
                "{chip} is a file"
            );
        }
        for code in [
            "rpc.rs",
            "message.dispatch",
            "github.com/pingdotgg/t3code",
            "https://example.com/a.rs",
            "lib/v1.2.3",
            "src/\u{2026}/links.rs",
            "a b/c.rs",
            "packages/",
        ] {
            assert!(
                inline_code_file_candidate(code).is_none(),
                "{code} stays code"
            );
        }
    }

    #[test]
    fn repeated_names_take_the_fewest_parent_folders_that_tell_them_apart() {
        let suffixes = parent_suffixes(&[
            "/w/web/src/index.ts".to_owned(),
            "/w/server/src/index.ts".to_owned(),
            "/w/web/src/app.tsx".to_owned(),
        ]);
        assert_eq!(
            suffixes.get("/w/web/src/index.ts").map(String::as_str),
            Some("web/src")
        );
        assert_eq!(
            suffixes.get("/w/server/src/index.ts").map(String::as_str),
            Some("server/src")
        );
        assert!(
            !suffixes.contains_key("/w/web/src/app.tsx"),
            "a unique name has none"
        );
    }

    #[test]
    fn file_links_and_code_paths_become_labelled_chips_outside_fences() {
        let markdown = "See [linear.rs:401](/w/src/linear.rs:401) and `src/rpc.rs:12`, \
            not `rpc.rs`.\n\n```rust\nlet x = `src/a.rs`;\n```\n- [`the config`](file:///w/.t3)\n";
        let out = file_chip_markdown(markdown, Some("/w/app"));
        assert!(
            out.contains("[linear.rs \u{b7} L401](https://t3-file.invalid//w/src/linear.rs:401)")
        );
        assert!(out.contains("[rpc.rs \u{b7} L12](https://t3-file.invalid//w/app/src/rpc.rs:12)"));
        assert!(out.contains("not `rpc.rs`."), "a bare name stays code");
        assert!(
            out.contains("let x = `src/a.rs`;"),
            "fenced code is left alone"
        );
        assert!(out.contains("[.t3](https://t3-file.invalid//w/.t3)"));
        assert_eq!(
            file_link_path("https://t3-file.invalid//w/app/src/rpc.rs:12").as_deref(),
            Some("/w/app/src/rpc.rs:12"),
            "the chip opens its file at its line"
        );
        assert_eq!(
            file_chip_markdown("A `relative/path.rs` with no checkout.", None),
            "A `relative/path.rs` with no checkout.",
            "a relative path needs the thread's folder"
        );
        assert_eq!(FileIcon::of("/w/a.rs", false), FileIcon::Rust);
        assert_eq!(FileIcon::of("/w/.t3", true), FileIcon::Folder);
        assert_eq!(FileIcon::of("/w/notes.md", false), FileIcon::Document);
    }

    #[test]
    fn file_chips_take_their_entry_s_icon_by_kind_and_extension() {
        for (path, is_dir, icon) in [
            (
                "/w/rust/crates/t3-ui-rune/src/app.rs",
                false,
                FileIcon::Rust,
            ),
            ("/w/lib/MOD.RS", false, FileIcon::Rust),
            ("/w/rust/crates", true, FileIcon::Folder),
            ("/w/remote/dir/", false, FileIcon::Folder),
            ("/Applications/R3.app", true, FileIcon::AppBundle),
            ("/Applications/T3 Code.app/", false, FileIcon::AppBundle),
            ("/w/out/R3.app", false, FileIcon::AppBundle),
            ("/w/notes.md", false, FileIcon::Document),
            ("/w/application", false, FileIcon::Document),
            ("/w/rs", false, FileIcon::Document),
        ] {
            assert_eq!(FileIcon::of(path, is_dir), icon, "{path}");
        }
        let muted = Color::BLACK;
        assert_eq!(
            FileIcon::AppBundle.svg(false, muted),
            FileIcon::Folder.svg(false, muted),
            "an app bundle falls back to the folder"
        );
        assert!(
            FileIcon::Rust.svg(true, muted).contains("#ffa359"),
            "dark ink"
        );
        assert!(
            FileIcon::Rust.svg(false, muted).contains("#d47628"),
            "light ink"
        );
    }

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

    #[test]
    fn a_prompt_links_to_a_new_thread_on_the_hosted_app() {
        assert_eq!(
            super::prompt_link("  Fix the CI & ship it\r\nnow ").as_deref(),
            Some("https://app.t3.codes/new?prompt=Fix+the+CI+%26+ship+it%0Anow")
        );
        assert_eq!(super::prompt_link("   "), None);
        assert_eq!(super::prompt_link(&"x".repeat(8_001)), None);
        assert!(super::prompt_link(&"é".repeat(8_000)).is_some());
    }
}
