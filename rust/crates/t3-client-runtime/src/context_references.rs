//! Inline context references in prompts, as Nightly writes and reads them
//! (`packages/shared/src/composerContextReferences.ts`,
//! `apps/web/src/lib/composerContextReferences.ts`): an image a prompt names inline is written
//! `![label](t3-context://v1/image/<contextId>)` (other kinds without the `!`), and the message's
//! `context` record binds that id to its attachment. The server shows the provider each one as
//! `[Image: label; ref=<contextId>]`. Offsets are UTF-8 bytes where the web counts UTF-16 units.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

const CONTEXT_HREF_PREFIX: &str = "t3-context://v1/";
/// `COMPOSER_CONTEXT_LABEL_MAX_CHARS`, in UTF-16 units as the web counts them.
const LABEL_MAX_UTF16: usize = 200;

/// `CONTEXT_LINK`.
static CONTEXT_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(!?)\[([^\[\]\n]{0,512})\]\((t3-context://v1/[^\s)]{1,200})\)")
        .expect("the context link pattern compiles")
});

/// `PROVIDER_MARKER`: `formatComposerContextProviderMarker`'s `[Image: label; ref=<id>]`.
static PROVIDER_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[([A-Z][^\[\]:;\n]*): ((?:&lt;|[^\[\];\n])*); ref=([^\[\]\s]+)\]")
        .expect("the provider marker pattern compiles")
});

/// One reference in a prompt (`ComposerContextReferenceOccurrence`): `start..end` is its source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextReferenceOccurrence {
    /// Its kind (`image`, `file`, `thread`, ...).
    pub kind: String,
    /// The id its message's `context` record goes by.
    pub context_id: String,
    /// What it reads as.
    pub label: String,
    /// Written as an image link (`![…](…)`).
    pub image: bool,
    /// Where its source starts.
    pub start: usize,
    /// Where its source ends.
    pub end: usize,
}

/// A reference to write into a prompt (`ComposerContextReference`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextReference<'a> {
    /// Its kind.
    pub kind: &'a str,
    /// Its context id.
    pub context_id: &'a str,
    /// What it reads as.
    pub label: &'a str,
}

/// An edit writing references into a prompt: `start..end` becomes `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextReferenceEdit {
    /// Where the replaced range starts.
    pub start: usize,
    /// Where it ends.
    pub end: usize,
    /// What replaces it.
    pub text: String,
}

/// `CONTEXT_KIND_PATTERN`: `^[a-z][a-z0-9-]{0,39}$`.
fn is_context_kind(kind: &str) -> bool {
    let bytes = kind.as_bytes();
    (1..=40).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

/// `CONTEXT_ID_PATTERN`: `^[a-z0-9_-]{1,128}$`, any case.
fn is_context_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// `fnv1a64`: the producer id hashed forward and backward over its UTF-16 units.
fn fnv1a64(value: &str) -> String {
    let units: Vec<u16> = value.encode_utf16().collect();
    let (mut forward, mut reverse) = (0x811c_9dc5_u32, 0x9dc5_811c_u32);
    for (index, unit) in units.iter().enumerate() {
        forward = (forward ^ u32::from(*unit)).wrapping_mul(0x0100_0193);
        reverse = (reverse ^ u32::from(units[units.len() - 1 - index])).wrapping_mul(0x0100_0193);
    }
    format!("{forward:08x}{reverse:08x}")
}

/// `toComposerContextId`: `producer_id` when it is already a valid id, else a slug of it with
/// a digest that keeps ids sharing the slug apart.
fn to_composer_context_id(producer_id: &str) -> String {
    if is_context_id(producer_id) {
        return producer_id.to_owned();
    }
    let mut slug = String::with_capacity(producer_id.len());
    let mut in_run = false;
    for character in producer_id.chars() {
        let kept = character.is_ascii_alphanumeric() || matches!(character, '_' | '-');
        if kept {
            slug.push(character);
        } else if !in_run {
            slug.push('-');
        }
        in_run = !kept;
    }
    let slug: String = slug.trim_matches('-').chars().take(48).collect();
    let slug = if slug.is_empty() { "ctx" } else { &slug };
    format!("{slug}-{}", fnv1a64(producer_id))
}

/// `toKindScopedComposerContextId`: the id a `kind` chip of `producer_id` goes by, e.g.
/// `image_<uuid>` for a composer image.
#[must_use]
pub fn to_kind_scoped_context_id(kind: &str, producer_id: &str) -> String {
    to_composer_context_id(&format!("{kind}_{producer_id}"))
}

/// `RESPONSE_OPENING_LENGTH`: how much of a response a reply cites, in UTF-16 units.
const RESPONSE_OPENING_LENGTH: usize = 300;
/// `ASSISTANT_CITATION_CONTEXT_LENGTH`: the quote's neighbours kept on each side.
const CITATION_CONTEXT_LENGTH: usize = 32;
/// `RESPONSE_LABEL_MAX_CHARS`.
const RESPONSE_LABEL_MAX_UNITS: usize = 64;

/// A reply's reference to an earlier response (`ResponseContextRecord`): the chip's id and
/// label, and the record the message carries in its `context`.
#[derive(Debug, Clone, PartialEq)]
pub struct ResponseContext {
    /// `response_<messageId>`, scoped: one record per response.
    pub context_id: String,
    /// The chip's words: the response's opening.
    pub label: String,
    /// The `ResponseContextRecord`.
    pub record: serde_json::Value,
}

/// Whether a cut at `offset` lands between a surrogate pair (`splitsSurrogatePair`).
fn splits_pair(units: &[u16], offset: usize) -> bool {
    offset > 0
        && offset < units.len()
        && (0xd800..=0xdbff).contains(&units[offset - 1])
        && (0xdc00..=0xdfff).contains(&units[offset])
}

/// `normalizeWhitespace`: each whitespace run as one space, in UTF-16 units.
fn normalized_units(units: &[u16]) -> Vec<u16> {
    let text = String::from_utf16_lossy(units);
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for character in text.chars() {
        if character.is_whitespace() {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(character);
            space = false;
        }
    }
    out.encode_utf16().collect()
}

/// `captureAssistantMessageOpening` on `text`, then `responseContextRecord`: a reply to the
/// response `message_id` (turn item `item_id`) of `thread_id` in `environment_id`. `None` when
/// the response says nothing.
#[must_use]
pub fn response_context(
    environment_id: &str,
    thread_id: &str,
    message_id: &str,
    item_id: &str,
    text: &str,
) -> Option<ResponseContext> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let leading: usize = text
        .chars()
        .take_while(|character| character.is_whitespace())
        .map(char::len_utf16)
        .sum();
    let trailing: usize = text
        .chars()
        .rev()
        .take_while(|character| character.is_whitespace())
        .map(char::len_utf16)
        .sum();
    let raw_start = leading.min(units.len());
    let mut raw_end = (units.len() - trailing).min(raw_start + RESPONSE_OPENING_LENGTH);
    if splits_pair(&units, raw_end) {
        raw_end -= 1;
    }
    if raw_end <= raw_start {
        return None;
    }
    let quote = String::from_utf16_lossy(&units[raw_start..raw_end]);
    if quote.trim().is_empty() {
        return None;
    }
    let normalized = normalized_units(&units);
    // The opening starts on a word, so no whitespace run straddles `raw_start`.
    let start = normalized_units(&units[..raw_start]).len();
    let end = normalized_units(&units[..raw_end]).len();
    let mut prefix_start = start.saturating_sub(CITATION_CONTEXT_LENGTH);
    let mut suffix_end = (end + CITATION_CONTEXT_LENGTH).min(normalized.len());
    if splits_pair(&normalized, prefix_start) {
        prefix_start += 1;
    }
    if splits_pair(&normalized, suffix_end) {
        suffix_end -= 1;
    }
    let quote_units: Vec<u16> = quote.encode_utf16().collect();
    let mut label_end = quote_units.len().min(RESPONSE_LABEL_MAX_UNITS);
    if label_end == RESPONSE_LABEL_MAX_UNITS
        && (0xd800..=0xdbff).contains(&quote_units[label_end - 1])
    {
        label_end -= 1;
    }
    let label = sanitize_context_label(
        &String::from_utf16_lossy(&quote_units[..label_end]),
        "response",
    );
    let context_id = to_kind_scoped_context_id("response", message_id);
    let record = serde_json::json!({
        "version": 1,
        "kind": "response",
        "contextId": context_id,
        "label": label,
        "citation": {
            "version": 1,
            "environmentId": environment_id,
            "threadId": thread_id,
            "messageId": message_id,
            "text": quote,
            "start": start,
            "end": end,
            "prefix": String::from_utf16_lossy(&normalized[prefix_start..start]),
            "suffix": String::from_utf16_lossy(&normalized[end..suffix_end]),
        },
        "itemId": item_id,
    });
    Some(ResponseContext {
        context_id,
        label,
        record,
    })
}

/// `parseComposerContextHref`: the kind and id a `t3-context://v1/<kind>/<id>` link names.
fn parse_context_href(href: &str) -> Option<(String, String)> {
    let (kind, context_id) = href.strip_prefix(CONTEXT_HREF_PREFIX)?.split_once('/')?;
    (is_context_kind(kind) && is_context_id(context_id))
        .then(|| (kind.to_owned(), context_id.to_owned()))
}

/// `sanitizeComposerContextLabel`: brackets, backslashes and line breaks become spaces, runs of
/// space one, and the label stops within 200 UTF-16 units; an empty one reads as its kind.
#[must_use]
pub fn sanitize_context_label(label: &str, kind: &str) -> String {
    let spaced: String = label
        .chars()
        .map(|character| {
            if matches!(character, '[' | ']' | '\\' | '\r' | '\n') {
                ' '
            } else {
                character
            }
        })
        .collect();
    let normalized = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut units = 0;
    let mut end = 0;
    for (index, character) in normalized.char_indices() {
        units += character.len_utf16();
        if units > LABEL_MAX_UTF16 {
            break;
        }
        end = index + character.len_utf8();
    }
    if end == 0 {
        kind.to_owned()
    } else {
        normalized[..end].to_owned()
    }
}

/// `formatComposerContextReference`: `![label](t3-context://v1/image/<id>)` for an image,
/// `[label](…)` for any other kind.
#[must_use]
pub fn format_composer_context_reference(kind: &str, context_id: &str, label: &str) -> String {
    let label = sanitize_context_label(label, kind);
    let bang = if kind == "image" { "!" } else { "" };
    format!("{bang}[{label}]({CONTEXT_HREF_PREFIX}{kind}/{context_id})")
}

/// Byte ranges of the closed ``` / ~~~ fences in `markdown`. Only closed ones count, as
/// `codeRanges` has it: an unclosed fence above a chip must not swallow its context.
fn closed_fences(markdown: &str) -> Vec<Range<usize>> {
    let mut fences = Vec::new();
    if !markdown.contains("```") && !markdown.contains("~~~") {
        return fences;
    }
    let mut open: Option<(char, usize, usize)> = None;
    let mut at = 0;
    for line in markdown.split_inclusive('\n') {
        let lead = line.trim_start_matches([' ', '\t', '>']);
        let marker = lead.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = marker.map_or(0, |marker| {
            lead.chars().take_while(|c| *c == marker).count()
        });
        match (open, marker) {
            (Some((opener, length, start)), Some(marker))
                if marker == opener && run >= length && lead[run..].trim().is_empty() =>
            {
                fences.push(start..at + line.trim_end_matches(['\r', '\n']).len());
                open = None;
            }
            (None, Some(marker)) if run >= 3 => open = Some((marker, run, at)),
            _ => {}
        }
        at += line.len();
    }
    fences
}

fn in_fence(fences: &[Range<usize>], start: usize, end: usize) -> bool {
    fences
        .iter()
        .any(|fence| fence.start < end && start < fence.end)
}

/// `collectComposerContextReferences`: every well-formed reference outside closed code fences.
#[must_use]
pub fn collect_composer_context_references(text: &str) -> Vec<ContextReferenceOccurrence> {
    if !text.contains("](t3-context:") {
        return Vec::new();
    }
    let fences = closed_fences(text);
    CONTEXT_LINK
        .captures_iter(text)
        .filter_map(|captures| {
            let whole = captures.get(0)?;
            if in_fence(&fences, whole.start(), whole.end()) {
                return None;
            }
            let (kind, context_id) = parse_context_href(&captures[3])?;
            Some(ContextReferenceOccurrence {
                label: sanitize_context_label(&captures[2], &kind),
                image: &captures[1] == "!",
                kind,
                context_id,
                start: whole.start(),
                end: whole.end(),
            })
        })
        .collect()
}

/// The provider's form of each reference (`[Image: label; ref=<id>]`, see
/// `formatComposerContextProviderMarker`) outside closed code fences, read back for display as
/// `composerContextProviderTextForDisplay` reads it.
fn collect_provider_context_markers(text: &str) -> Vec<ContextReferenceOccurrence> {
    if !text.contains("; ref=") {
        return Vec::new();
    }
    let fences = closed_fences(text);
    PROVIDER_MARKER
        .captures_iter(text)
        .filter_map(|captures| {
            let whole = captures.get(0)?;
            if in_fence(&fences, whole.start(), whole.end()) {
                return None;
            }
            let kind = captures[1].to_ascii_lowercase().replace(' ', "-");
            let context_id = &captures[3];
            if !is_context_kind(&kind) || !is_context_id(context_id) {
                return None;
            }
            Some(ContextReferenceOccurrence {
                label: sanitize_context_label(&captures[2].replace("&lt;", "<"), &kind),
                image: kind == "image",
                context_id: context_id.to_owned(),
                kind,
                start: whole.start(),
                end: whole.end(),
            })
        })
        .collect()
}

/// Every inline reference a sent message holds, in order: the links Nightly writes, and the
/// provider markers of a message whose text already carried them.
#[must_use]
pub fn collect_message_context_references(text: &str) -> Vec<ContextReferenceOccurrence> {
    let mut found = collect_composer_context_references(text);
    let links = found.clone();
    found.extend(
        collect_provider_context_markers(text)
            .into_iter()
            .filter(|marker| {
                !links
                    .iter()
                    .any(|link| link.start < marker.end && marker.start < link.end)
            }),
    );
    found.sort_by_key(|occurrence| occurrence.start);
    found
}

fn floor_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// `isBoundaryWhitespace`.
fn is_boundary_whitespace(character: Option<char>) -> bool {
    matches!(character, None | Some(' ' | '\n' | '\t' | '\r'))
}

/// `inlineContextReferenceReplacement`: writes `references` over `selection`, space-separated,
/// with a space before them unless the text before is already a boundary, always one after, and
/// one space that followed the selection taken in its place.
#[must_use]
pub fn inline_context_reference_replacement(
    prompt: &str,
    selection: Range<usize>,
    references: &[ContextReference<'_>],
) -> ContextReferenceEdit {
    let start = floor_boundary(prompt, selection.start);
    let end = floor_boundary(prompt, selection.end).max(start);
    let leading = if is_boundary_whitespace(prompt[..start].chars().next_back()) {
        ""
    } else {
        " "
    };
    let written: Vec<String> = references
        .iter()
        .map(|reference| {
            format_composer_context_reference(reference.kind, reference.context_id, reference.label)
        })
        .collect();
    ContextReferenceEdit {
        start,
        end: if prompt[end..].starts_with(' ') {
            end + 1
        } else {
            end
        },
        text: format!("{leading}{} ", written.join(" ")),
    }
}

/// The deletions `removeInlineContextReference` makes to drop the references at `ranges`
/// (ascending, disjoint) from `text`: each in the order made, the later references first so
/// earlier offsets hold, a space beside each going with it and trailing whitespace once the
/// caret reaches the end. Answers them and where the caret lands.
#[must_use]
pub fn inline_reference_removals(
    text: &str,
    ranges: &[Range<usize>],
) -> (Vec<Range<usize>>, usize) {
    let mut result = text.to_owned();
    let mut removals = Vec::with_capacity(ranges.len() + 1);
    if ranges.is_empty() {
        return (removals, text.len());
    }
    let mut cursor = text.len();
    for range in ranges.iter().rev() {
        let (mut start, mut end) = (range.start, range.end);
        if result[end..].starts_with(' ') {
            end += 1;
        } else if result[..start].ends_with(' ') {
            start -= 1;
        }
        result.replace_range(start..end, "");
        removals.push(start..end);
        cursor = start;
    }
    if cursor >= result.len() {
        let kept = result.trim_end().len();
        if kept < result.len() {
            removals.push(kept..result.len());
        }
        cursor = kept;
    }
    (removals, cursor)
}

/// `removeInlineContextReference`: `prompt` without the references to `context_id`, and where
/// the caret lands.
#[must_use]
pub fn remove_inline_context_reference(prompt: &str, context_id: &str) -> (String, usize) {
    let ranges: Vec<Range<usize>> = collect_composer_context_references(prompt)
        .into_iter()
        .filter(|occurrence| occurrence.context_id == context_id)
        .map(|occurrence| occurrence.start..occurrence.end)
        .collect();
    let (removals, cursor) = inline_reference_removals(prompt, &ranges);
    let mut result = prompt.to_owned();
    for removal in removals {
        result.replace_range(removal, "");
    }
    (result, cursor)
}

/// `formatAttachmentSize`: whole kilobytes rounded up below a megabyte (`165 KB`), else
/// megabytes to one place (`1.2 MB`).
#[must_use]
pub fn format_attachment_size(size_bytes: u64) -> String {
    if size_bytes == 0 {
        return "0 bytes".to_owned();
    }
    let kilobytes = size_bytes.div_ceil(1024);
    if kilobytes < 1024 {
        return format!("{kilobytes} KB");
    }
    // reason: a message's attachments stay far below 2^53 bytes, so the quotient is exact
    // enough; `round` breaks ties away from zero as `Intl.NumberFormat` does.
    #[allow(clippy::cast_precision_loss)]
    let tenths = (size_bytes as f64 * 10.0 / 1_048_576.0).round();
    format!("{:.1} MB", tenths / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "image_5d5dbc32-1f0e-4c8a-9b8e-0c3f2a1d4e5f";

    #[test]
    fn a_reference_is_written_as_the_web_writes_it() {
        assert_eq!(
            format_composer_context_reference("image", ID, "image.png"),
            format!("![image.png](t3-context://v1/image/{ID})")
        );
        assert_eq!(
            format_composer_context_reference("file", "file_1", "notes [v2]\\x.md"),
            "[notes v2 x.md](t3-context://v1/file/file_1)",
            "brackets and backslashes cannot end the label early"
        );
        assert_eq!(
            format_composer_context_reference("image", "image_2", "  \n "),
            "![image](t3-context://v1/image/image_2)",
            "an empty label reads as its kind"
        );
        let long = "é".repeat(250);
        assert_eq!(sanitize_context_label(&long, "image").chars().count(), 200);
        let astral = format!("{}🙂", "a".repeat(199));
        assert_eq!(
            sanitize_context_label(&astral, "image"),
            "a".repeat(199),
            "a surrogate pair is never split"
        );
    }

    #[test]
    fn context_ids_are_scoped_by_kind_and_slugged_when_invalid() {
        assert_eq!(
            to_kind_scoped_context_id("image", "5d5dbc32-1f0e-4c8a-9b8e-0c3f2a1d4e5f"),
            ID
        );
        assert_eq!(to_composer_context_id("thread_t-1"), "thread_t-1");
        let slugged = to_composer_context_id("env 1/thread 2");
        assert!(slugged.starts_with("env-1-thread-2-"), "{slugged}");
        assert_eq!(slugged.len(), "env-1-thread-2-".len() + 16);
        assert_ne!(
            to_composer_context_id("env 1/thread 2"),
            to_composer_context_id("env-1/thread 2"),
            "the digest keeps a shared slug apart"
        );
        assert!(to_composer_context_id("///").starts_with("ctx-"));
        assert!(
            to_composer_context_id("a-/b").starts_with("a--b-"),
            "a run of invalid characters becomes one dash beside a kept one"
        );
    }

    #[test]
    fn references_are_collected_outside_closed_fences_only() {
        let prompt = format!(
            "Compare ![image.png](t3-context://v1/image/{ID}) with [notes](t3-context://v1/file/f_1).\n\
             ```md\n![code.png](t3-context://v1/image/image_code)\n```\n\
             [bad](t3-context://v1/Image/x) [also bad](t3-context://v2/image/x)"
        );
        let found = collect_composer_context_references(&prompt);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(
            (
                found[0].kind.as_str(),
                found[0].context_id.as_str(),
                found[0].label.as_str(),
                found[0].image
            ),
            ("image", ID, "image.png", true)
        );
        assert_eq!(
            &prompt[found[0].start..found[0].end],
            &format!("![image.png](t3-context://v1/image/{ID})")
        );
        assert_eq!((found[1].kind.as_str(), found[1].image), ("file", false));
        let unclosed = "```\n![x](t3-context://v1/image/image_x)";
        assert_eq!(
            collect_composer_context_references(unclosed).len(),
            1,
            "an unclosed fence does not hide a chip after it"
        );
    }

    #[test]
    fn provider_markers_read_back_as_references() {
        let text = format!(
            "Look [Image: image.png; ref={ID}] then [Preview annotation: a &lt;b; ref=pa_1] \
             and ![shot](t3-context://v1/image/image_2)"
        );
        let found = collect_message_context_references(&text);
        let read: Vec<(&str, &str, &str)> = found
            .iter()
            .map(|o| (o.kind.as_str(), o.context_id.as_str(), o.label.as_str()))
            .collect();
        assert_eq!(
            read,
            [
                ("image", ID, "image.png"),
                ("preview-annotation", "pa_1", "a <b"),
                ("image", "image_2", "shot"),
            ]
        );
        assert!(collect_provider_context_markers("[Image: x; ref=bad id]").is_empty());
    }

    fn image(label: &str) -> ContextReference<'_> {
        ContextReference {
            kind: "image",
            context_id: ID,
            label,
        }
    }

    #[test]
    fn an_inserted_reference_keeps_one_space_either_side() {
        let chip = format!("![image.png](t3-context://v1/image/{ID})");
        let edit = inline_context_reference_replacement("see this", 3..3, &[image("image.png")]);
        assert_eq!(
            edit,
            ContextReferenceEdit {
                start: 3,
                end: 4,
                text: format!(" {chip} "),
            },
            "mid-word: a space before, one after, and the space that followed taken in its place"
        );
        let after_space = inline_context_reference_replacement("see ", 4..4, &[image("image.png")]);
        assert_eq!((after_space.start, after_space.end), (4, 4));
        assert_eq!(after_space.text, format!("{chip} "));
        let at_start = inline_context_reference_replacement("", 0..0, &[image("image.png")]);
        assert_eq!(at_start.text, format!("{chip} "));
        let after_line =
            inline_context_reference_replacement("a\n", 9..9, &[image("a"), image("b")]);
        assert_eq!(
            (after_line.start, after_line.end),
            (2, 2),
            "clamped to the end"
        );
        assert_eq!(
            after_line.text,
            format!("![a](t3-context://v1/image/{ID}) ![b](t3-context://v1/image/{ID}) ")
        );
        let selected = inline_context_reference_replacement("replace me now", 8..10, &[image("x")]);
        assert_eq!(
            (selected.start, selected.end),
            (8, 11),
            "the selection goes"
        );
        let inside_char = inline_context_reference_replacement("né", 2..2, &[image("x")]);
        assert_eq!(
            inside_char.start, 1,
            "a byte inside a character backs up to its start"
        );
    }

    #[test]
    fn a_removed_reference_takes_one_neighbouring_space_with_it() {
        let chip = format!("![image.png](t3-context://v1/image/{ID})");
        let other = "![b.png](t3-context://v1/image/image_b)";
        assert_eq!(
            remove_inline_context_reference(&format!("see {chip} here"), ID),
            ("see here".to_owned(), 4)
        );
        assert_eq!(
            remove_inline_context_reference(&format!("see {chip}"), ID),
            ("see".to_owned(), 3),
            "at the end: the space before goes, and the end is trimmed"
        );
        assert_eq!(
            remove_inline_context_reference(&format!("{chip} a {other} {chip}  "), ID),
            (format!("a {other}  "), 0),
            "the caret lands where the first one was, so the end is kept"
        );
        let untouched = format!("x {other}");
        assert_eq!(
            remove_inline_context_reference(&untouched, ID),
            (untouched.clone(), untouched.len())
        );
    }

    #[test]
    fn attachment_sizes_read_as_the_web_shows_them() {
        assert_eq!(format_attachment_size(0), "0 bytes");
        assert_eq!(format_attachment_size(1), "1 KB");
        assert_eq!(format_attachment_size(168_000), "165 KB");
        assert_eq!(format_attachment_size(1024 * 1023), "1023 KB");
        assert_eq!(
            format_attachment_size(1024 * 1023 + 1),
            "1.0 MB",
            "the unit is picked after rounding"
        );
        assert_eq!(format_attachment_size(1_258_291), "1.2 MB");
        assert_eq!(
            format_attachment_size(1_310_720),
            "1.3 MB",
            "a tie rounds up"
        );
        assert_eq!(format_attachment_size(10 * 1024 * 1024), "10.0 MB");
    }
}
