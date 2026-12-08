//! Unified diffs as display lines: hunk headers, context, additions and deletions with their old
//! and new line numbers, bounded so one enormous edit never floods a view.

/// What one diff line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    /// An `@@ -a,b +c,d @@` header.
    Hunk,
    /// An unchanged line.
    Context,
    /// An added line.
    Addition,
    /// A deleted line.
    Deletion,
    /// A note (`\ No newline at end of file`, `Binary files differ`).
    Meta,
}

/// One display line of a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// The kind.
    pub kind: DiffLineKind,
    /// The line number in the old file.
    pub old: Option<u32>,
    /// The line number in the new file.
    pub new: Option<u32>,
    /// The text, without its `+`/`-`/` ` marker.
    pub text: String,
}

/// A diff ready to draw.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffModel {
    /// The lines shown.
    pub lines: Vec<DiffLine>,
    /// Added lines in the whole diff.
    pub additions: u64,
    /// Deleted lines in the whole diff.
    pub deletions: u64,
    /// Lines past the display limit.
    pub hidden: usize,
}

impl DiffModel {
    /// Whether the diff shows nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

fn hunk_starts(header: &str) -> (u32, u32) {
    let mut parts = header.split_whitespace().skip(1);
    let start = |part: Option<&str>, marker: char| {
        part.and_then(|part| part.strip_prefix(marker))
            .and_then(|range| range.split(',').next())
            .and_then(|start| start.parse().ok())
            .unwrap_or(1)
    };
    (start(parts.next(), '-'), start(parts.next(), '+'))
}

fn note(text: &str) -> DiffLine {
    DiffLine {
        kind: DiffLineKind::Meta,
        old: None,
        new: None,
        text: text.to_owned(),
    }
}

/// Parses `git diff` / unified diff text, keeping at most `max_lines` display lines; file headers
/// (`diff --git`, `index`, `---`, `+++`) are dropped since a card already names its file.
#[must_use]
pub fn parse_unified_diff(text: &str, max_lines: usize) -> DiffModel {
    let mut model = DiffModel::default();
    let (mut old, mut new) = (0u32, 0u32);
    let mut in_hunk = false;
    let push = |model: &mut DiffModel, line: DiffLine| {
        if model.lines.len() < max_lines {
            model.lines.push(line);
        } else {
            model.hidden += 1;
        }
    };
    for raw in text.lines() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if raw.starts_with("@@") {
            (old, new) = hunk_starts(raw);
            in_hunk = true;
            push(
                &mut model,
                DiffLine {
                    kind: DiffLineKind::Hunk,
                    old: None,
                    new: None,
                    text: raw.to_owned(),
                },
            );
            continue;
        }
        if !in_hunk || raw.starts_with("diff --git") {
            in_hunk = false;
            if raw.starts_with("Binary files") {
                push(&mut model, note(raw));
            }
            continue;
        }
        let line = match raw.chars().next() {
            Some('+') => {
                model.additions += 1;
                let line = new;
                new = new.saturating_add(1);
                DiffLine {
                    kind: DiffLineKind::Addition,
                    old: None,
                    new: Some(line),
                    text: raw[1..].to_owned(),
                }
            }
            Some('-') => {
                model.deletions += 1;
                let line = old;
                old = old.saturating_add(1);
                DiffLine {
                    kind: DiffLineKind::Deletion,
                    old: Some(line),
                    new: None,
                    text: raw[1..].to_owned(),
                }
            }
            Some('\\') => note(raw),
            _ => {
                let lines = (old, new);
                old = old.saturating_add(1);
                new = new.saturating_add(1);
                DiffLine {
                    kind: DiffLineKind::Context,
                    old: Some(lines.0),
                    new: Some(lines.1),
                    text: raw.get(1..).unwrap_or_default().to_owned(),
                }
            }
        };
        push(&mut model, line);
    }
    model
}

/// A whole-file replacement diff of `old_text` → `new_text`, for edits that carry only their
/// before and after text.
#[must_use]
pub fn replacement_diff(old_text: &str, new_text: &str, max_lines: usize) -> DiffModel {
    let old: Vec<&str> = old_text.lines().collect();
    let new: Vec<&str> = new_text.lines().collect();
    let mut text = format!("@@ -1,{} +1,{} @@\n", old.len(), new.len());
    for line in &old {
        text.push('-');
        text.push_str(line);
        text.push('\n');
    }
    for line in &new {
        text.push('+');
        text.push_str(line);
        text.push('\n');
    }
    parse_unified_diff(&text, max_lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/src/links.ts b/src/links.ts\nindex 1..2 100644\n--- a/src/links.ts\n+++ b/src/links.ts\n@@ -1 +1,3 @@\n-export const ttlDays = 30;\n+export const ttlDays = 7;\n+export const expiresAt = (from: Date) =>\n+  new Date(from.getTime() + ttlDays * 86_400_000);\n@@ -10,2 +12,2 @@ fn\n keep\n-old\n+new\n\\ No newline at end of file\n";

    #[test]
    fn hunks_number_their_lines_and_headers_drop() {
        use DiffLineKind::{Addition as A, Context as C, Deletion as D, Hunk as H, Meta as M};
        let model = parse_unified_diff(DIFF, 100);
        assert_eq!((model.additions, model.deletions, model.hidden), (4, 2, 0));
        let kinds: Vec<DiffLineKind> = model.lines.iter().map(|line| line.kind).collect();
        assert_eq!(kinds, [H, D, A, A, A, H, C, D, A, M]);
        assert_eq!(model.lines[1].old, Some(1));
        assert_eq!(model.lines[4].new, Some(3));
        assert_eq!(
            (model.lines[6].old, model.lines[6].new),
            (Some(10), Some(12))
        );
        assert_eq!(model.lines[7].text, "old");
        assert_eq!((model.lines[8].old, model.lines[8].new), (None, Some(13)));
    }

    #[test]
    fn long_diffs_are_bounded_but_counted() {
        let model = parse_unified_diff(DIFF, 3);
        assert_eq!(model.lines.len(), 3);
        assert_eq!(model.hidden, 7);
        assert_eq!(model.additions, 4, "totals count every line");
    }

    #[test]
    fn huge_hunk_starts_saturate_instead_of_overflowing() {
        let model = parse_unified_diff(
            "@@ -4294967295,2 +4294967295,2 @@\n ctx\n-old\n+new\n+more\n",
            10,
        );
        let numbers: Vec<(Option<u32>, Option<u32>)> = model
            .lines
            .iter()
            .map(|line| (line.old, line.new))
            .collect();
        assert_eq!(
            numbers,
            [
                (None, None),
                (Some(u32::MAX), Some(u32::MAX)),
                (Some(u32::MAX), None),
                (None, Some(u32::MAX)),
                (None, Some(u32::MAX)),
            ]
        );
    }

    #[test]
    fn replacements_delete_then_add() {
        let model = replacement_diff("a\nb", "c", 10);
        assert_eq!((model.additions, model.deletions), (1, 2));
        assert_eq!(model.lines[0].text, "@@ -1,2 +1,1 @@");
    }
}
