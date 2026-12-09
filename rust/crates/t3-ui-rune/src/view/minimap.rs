//! `TimelineMinimap`: a rail of 2-point strips in the gutter left of the chat column, one per
//! user turn. The turns in view draw brighter; the pointer swells the strips around it and shows
//! the turn's first line with its final reply, and a press glides the timeline to that turn.

use rune::{Cx, El, Tx, col, el, text};
use t3_client_runtime::view_model::TimelineEntry;

use crate::app::App;
use crate::theme::{Palette, metrics};
use crate::view::workspace::pointer;

/// `TIMELINE_MINIMAP_MIN_ITEMS`: fewer user turns draw no rail.
pub const MIN_ITEMS: usize = 2;
/// `TIMELINE_MINIMAP_TARGET_OFFSET`: where a picked turn lands below the timeline's top.
pub const TARGET_OFFSET: f32 = 24.0;
/// `TIMELINE_MINIMAP_ITEM_SPACING`.
const ITEM_SPACING: f32 = 8.0;
/// `TIMELINE_MINIMAP_PERSISTENT_GUTTER`: a narrower gutter has no room for the rail.
const PERSISTENT_GUTTER: f32 = 48.0;
/// `TIMELINE_MINIMAP_HIT_STRIP_LEFT`.
const HIT_STRIP_LEFT: f32 = 32.0;
/// `TIMELINE_MINIMAP_HIT_STRIP_MAX_WIDTH`.
const HIT_STRIP_MAX_WIDTH: f32 = 40.0;
/// `TIMELINE_MINIMAP_NAVIGATION_REACH`.
const NAVIGATION_REACH: f32 = 14.0;
/// `TIMELINE_MINIMAP_MIN_MARK_SPACING`: strips closer than this share one.
const MIN_MARK_SPACING: f32 = 5.0;
/// A strip at rest (`w-6`), before its `scale-x`.
const STRIP_WIDTH: f32 = 24.0;
/// The preview card's width (`w-80`) and its inset from the rail (`left-8`).
const PREVIEW: (f32, f32) = (320.0, 32.0);
/// How much of a long message the preview reads.
const PREVIEW_SOURCE: usize = 1_500;

/// The timeline viewport the rail scrolls.
pub const VIEWPORT: &str = "timeline";
/// The timeline's rows inside its viewport.
pub const CONTENT: &str = "timeline/content";

/// Where the user turns sit in the timeline, as last laid out: read in the view's first pass so
/// the rail knows which turns show and where a press lands.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MinimapLayout {
    /// Each user turn's top inside the timeline's rows (`NaN` until it is laid out).
    pub tops: Vec<f32>,
    /// Whether any of each turn shows in the viewport.
    pub seen: Vec<bool>,
    /// The timeline viewport's height.
    pub height: f32,
}

/// The user turns of `entries`, in order: the rail's items (`deriveTimelineMinimapItems`).
pub fn user_turns(entries: &[TimelineEntry]) -> impl Iterator<Item = (usize, &str)> {
    entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| match entry {
            TimelineEntry::User { id, .. } => Some((index, id.as_str())),
            _ => None,
        })
}

/// Reads [`MinimapLayout`] for `entries`; empty below [`MIN_ITEMS`] turns. Only which turns
/// show follows the scroll, so a scroll re-runs the view only when that changes.
pub fn measure(cx: &Cx<App>, entries: &[TimelineEntry]) -> MinimapLayout {
    let ids: Vec<&str> = user_turns(entries).map(|(_, id)| id).collect();
    if ids.len() < MIN_ITEMS {
        return MinimapLayout::default();
    }
    let (Some(view), Some(content)) = (cx.layout(VIEWPORT), cx.layout(CONTENT)) else {
        return MinimapLayout::default();
    };
    let tops: Vec<f32> = ids
        .iter()
        .map(|id| {
            cx.layout(&format!("turn/{id}"))
                .map_or(f32::NAN, |turn| turn[1] - content[1])
        })
        .collect();
    let probe = tops.clone();
    let (content_y, end) = (content[1], content[3]);
    let (view_top, view_height) = (view[1] - content[1], view[3]);
    let seen = cx
        .window_layout_with(CONTENT, move |now| {
            let start = content_y - now[1] + view_top;
            let stop = start + view_height;
            probe
                .iter()
                .enumerate()
                .map(|(index, top)| {
                    let next = probe.get(index + 1).copied().unwrap_or(end);
                    top.is_finite() && *top < stop && next > start
                })
                .collect::<Vec<bool>>()
        })
        .unwrap_or_default();
    MinimapLayout {
        tops,
        seen,
        height: view[3],
    }
}

/// `count` as a float; a thread never has 65,535 turns on screen.
fn float(count: usize) -> f32 {
    u16::try_from(count).map_or(f32::from(u16::MAX), f32::from)
}

/// `resolveTimelineMinimapHeightStyle` in a timeline `height` points tall under a
/// [`metrics::TOPBAR_HEIGHT`] header: 8 points a turn, at most the room the endpoint previews
/// leave (`max(4rem, 100% - 14.75rem)`).
#[must_use]
pub fn rail_height(items: usize, height: f32) -> f32 {
    let natural = (float(items.saturating_sub(1)) * ITEM_SPACING).max(1.0);
    natural.min((height + metrics::TOPBAR_HEIGHT - 236.0).max(64.0))
}

/// `resolveTimelineMinimapMarkCount`: the strips that fit `rail` points; past that,
/// neighbouring turns share one.
#[must_use]
pub fn mark_count(items: usize, rail: f32) -> usize {
    if rail <= 0.0 {
        return items;
    }
    // The rail is at most a window tall, so the count is small and positive.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let capacity = (rail / MIN_MARK_SPACING).floor() as usize + 1;
    items.min(capacity.max(2))
}

/// `resolveTimelineMinimapMarkIndex`: the strip nearest turn `item`'s place on the rail.
#[must_use]
pub fn mark_index(item: usize, items: usize, marks: usize) -> usize {
    if marks >= items || items < 2 {
        return item;
    }
    let place = float(item) / float(items - 1) * float(marks - 1);
    // A place between 0 and `marks - 1`.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let index = place.round() as usize;
    index
}

/// `resolveTimelineMinimapTopPercent` as a fraction: strip `index` of `count` along the rail.
fn fraction(index: usize, count: usize) -> f32 {
    if count <= 1 {
        return 0.0;
    }
    float(index.min(count - 1)) / float(count - 1)
}

/// `resolveTimelineMinimapIndexFromPointer`: the turn under a pointer `y` points down a rail
/// `rail` points tall.
#[must_use]
pub fn index_from_pointer(items: usize, rail: f32, y: f32) -> Option<usize> {
    if items == 0 || rail <= 0.0 {
        return None;
    }
    let progress = (y / rail).clamp(0.0, 1.0);
    // A progress in [0, 1] scaled to the item range.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let index = (progress * float(items - 1)).round() as usize;
    Some(index.min(items - 1))
}

/// `resolveTimelineMinimapHitStrip`: the rail's inset from the canvas edge and its width, for a
/// gutter `gutter` points wide.
#[must_use]
pub fn hit_strip(gutter: f32) -> (f32, f32) {
    let gutter = if gutter.is_finite() {
        gutter.max(0.0).floor()
    } else {
        0.0
    };
    if gutter < HIT_STRIP_LEFT + NAVIGATION_REACH {
        return (0.0, gutter.min(8.0));
    }
    (
        HIT_STRIP_LEFT,
        HIT_STRIP_MAX_WIDTH.min(gutter - HIT_STRIP_LEFT),
    )
}

/// Whether a gutter `gutter` points wide keeps the rail (`resolveTimelineMinimapHasPersistentGutter`).
#[must_use]
pub fn fits(gutter: f32) -> bool {
    gutter >= PERSISTENT_GUTTER
}

/// `markdownPlainText` for a preview: the first 1,500 characters of `markdown` as one line,
/// without headings' marks, emphasis, backticks or link targets; `None` when nothing is left.
#[must_use]
pub fn plain_text(markdown: &str) -> Option<String> {
    let head: String = markdown.chars().take(PREVIEW_SOURCE).collect();
    let mut out = String::with_capacity(head.len());
    let mut rest = head.as_str();
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find("](").and_then(|close| {
            after[close + 2..]
                .find(')')
                .map(|end| (close, close + 2 + end + 1))
        });
        let Some((close, end)) = link else {
            out.push_str(&rest[..=open]);
            rest = after;
            continue;
        };
        out.push_str(rest[..open].strip_suffix('!').unwrap_or(&rest[..open]));
        out.push_str(&after[..close]);
        rest = &after[end..];
    }
    out.push_str(rest);
    let words: Vec<&str> = out
        .lines()
        .map(|line| {
            line.trim_start()
                .trim_start_matches('#')
                .trim_start_matches('>')
        })
        .flat_map(str::split_whitespace)
        .filter(|word| !matches!(*word, "-" | "*" | "+" | "```" | "---"))
        .collect();
    let line = words
        .join(" ")
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    let line = line.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

/// The turn after user entry `index`'s final reply, as `resolveFinalAssistantTextForTurn` finds
/// it: the last assistant message before the next prompt.
fn final_reply(entries: &[TimelineEntry], index: usize) -> Option<&str> {
    entries[index + 1..]
        .iter()
        .take_while(|entry| !matches!(entry, TimelineEntry::User { .. }))
        .filter_map(|entry| match entry {
            TimelineEntry::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .last()
}

/// Glides the timeline so turn `index` sits [`TARGET_OFFSET`] below its top.
fn select(app: &App, index: usize, tx: &mut Tx) {
    let top = app.minimap.borrow().tops.get(index).copied();
    if let Some(top) = top.filter(|top| top.is_finite()) {
        tx.scroll_to(VIEWPORT, 0.0, (top - TARGET_OFFSET).max(0.0));
    }
}

/// The preview beside a hovered strip (`dropdown-glass rounded-xl p-3`): the prompt's first
/// line over up to three lines of the turn's final reply.
fn preview(user: Option<String>, reply: Option<String>, palette: &Palette) -> El {
    let mut card = col()
        .key("minimap/preview/card")
        .w(PREVIEW.0)
        .padding(12.0)
        .gap(4.0)
        .radius(metrics::RADIUS_LG)
        .fill(palette.popover.alpha(0.836))
        .backdrop_blur(12.0)
        .border(1.0, palette.wash(0.1))
        .shadow(20.0, 25.0, rune::Color::BLACK.alpha(0.25))
        .child(
            text(user.unwrap_or_else(|| "User message".to_owned()))
                .font(rune::tok::TextStyle::new(14.0, 500.0).lh(20.0))
                .color(palette.foreground)
                .truncate()
                .w_full(),
        );
    if let Some(reply) = reply {
        card = card.child(
            text(reply)
                .font(rune::tok::TextStyle::new(14.0, 400.0).lh(20.0))
                .color(palette.muted)
                .max_lines(3)
                .w_full(),
        );
    }
    card
}

/// The rail's strips along `rail` points, one per entry of `seen` (whether its turns show):
/// 2 points tall, swelling from a third of their width to all of it toward the `active` one,
/// which darkens, and brighter where their turns are in view.
fn strips(rail: f32, active: Option<usize>, seen: &[bool], palette: &Palette) -> Vec<El> {
    let marks = seen.len();
    (0..marks)
        .map(|mark| {
            let distance = active.map(|active| active.abs_diff(mark));
            let scale = match distance {
                Some(0) => 1.0,
                Some(1) => 0.667,
                Some(2) => 0.417,
                _ => 0.333,
            };
            let rest = palette
                .muted
                .alpha(if distance == Some(0) { 0.6 } else { 0.25 });
            let strip = el()
                .key(format!("minimap/strip/{mark}"))
                .pin(
                    Some(0.0),
                    Some(fraction(mark, marks) * rail - 1.0),
                    None,
                    None,
                )
                .size(STRIP_WIDTH * scale, 2.0)
                .radius(1.0)
                .fill(rest);
            if !seen[mark] {
                return strip;
            }
            strip.child(
                el().key(format!("minimap/strip/{mark}/seen"))
                    .w_full()
                    .h_full()
                    .radius(1.0)
                    .fill(palette.foreground.alpha(0.55)),
            )
        })
        .collect()
}

/// The rail for `entries` in a gutter `gutter` points wide, or `None` with fewer than
/// [`MIN_ITEMS`] turns or no room beside the chat column.
pub fn minimap(app: &App, entries: &[TimelineEntry], gutter: f32, palette: &Palette) -> Option<El> {
    let turns: Vec<(usize, &str)> = user_turns(entries).collect();
    let count = turns.len();
    if count < MIN_ITEMS || !fits(gutter) {
        return None;
    }
    let layout = app.minimap.borrow();
    if layout.height <= 0.0 {
        return None;
    }
    let rail = rail_height(count, layout.height);
    let marks = mark_count(count, rail);
    let (left, width) = hit_strip(gutter);
    let hovered = app
        .timeline_ui
        .minimap_hover()
        .filter(|index| *index < count);
    let active = hovered.map(|index| mark_index(index, count, marks));
    let mut seen = vec![false; marks];
    for (index, shown) in layout.seen.iter().enumerate().take(count) {
        if *shown {
            seen[mark_index(index, count, marks)] = true;
        }
    }
    let top = ((layout.height - metrics::TOPBAR_HEIGHT - rail) / 2.0).max(0.0);
    drop(layout);
    let user = hovered.and_then(|index| match &entries[turns[index].0] {
        TimelineEntry::User { text: body, .. } => plain_text(body),
        _ => None,
    });
    let label = user.clone().unwrap_or_else(|| "User message".to_owned());
    let mut rail_el = pointer(
        el().key("minimap/rail")
            .role("button")
            .label(format!("Jump to message: {label}"))
            .size(width, rail)
            .on_pointer_move_local(move |app: &mut App, at, _| {
                let index = index_from_pointer(count, at.h, at.y);
                app.timeline_ui.set_minimap_hover(index);
            })
            .on_hover_change(|app: &mut App, inside, _| {
                if !inside {
                    app.timeline_ui.set_minimap_hover(None);
                }
            })
            .on_press_tx(move |app: &mut App, tx: &mut Tx| {
                if let Some(index) = app.timeline_ui.minimap_hover() {
                    select(app, index, tx);
                }
            }),
    )
    .children(strips(rail, active, &seen, palette));
    if let Some(index) = hovered {
        let reply = final_reply(entries, turns[index].0).and_then(plain_text);
        rail_el = rail_el.child(
            col()
                .key("minimap/preview")
                .pin(
                    Some(PREVIEW.1),
                    Some(fraction(index, count) * rail),
                    None,
                    None,
                )
                .w(PREVIEW.0)
                .h(0.0)
                .justify_center()
                .child(preview(user, reply, palette)),
        );
    }
    Some(
        el().key("minimap")
            .pin(Some(left), Some(top), None, None)
            .size(width, rail)
            .wheel_scrolls(VIEWPORT)
            .child(rail_el),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rail_spaces_turns_eight_points_apart_until_it_fills_its_room() {
        assert_eq!(rail_height(2, 800.0), 8.0);
        assert_eq!(rail_height(10, 800.0), 72.0);
        assert_eq!(rail_height(400, 800.0), 800.0 + 52.0 - 236.0);
        assert_eq!(rail_height(400, 100.0), 64.0, "never shorter than 4rem");
        assert_eq!(mark_count(10, 72.0), 10);
        assert_eq!(mark_count(400, 64.0), 13, "strips 5 points apart at most");
        assert_eq!(mark_index(399, 400, 13), 12);
        assert_eq!(index_from_pointer(5, 32.0, 17.0), Some(2));
        assert_eq!(index_from_pointer(5, 32.0, -4.0), Some(0));
        assert_eq!(index_from_pointer(0, 32.0, 4.0), None);
    }

    #[test]
    fn the_rail_needs_a_gutter_and_reaches_into_it() {
        assert!(!fits(47.0));
        assert!(fits(140.0));
        assert_eq!(hit_strip(140.0), (32.0, 40.0));
        assert_eq!(hit_strip(60.0), (32.0, 28.0));
        assert_eq!(hit_strip(40.0), (0.0, 8.0));
    }

    #[test]
    fn one_turn_or_a_narrow_gutter_draws_no_rail() {
        let app = App::default();
        app.minimap.replace(MinimapLayout {
            tops: vec![0.0, 400.0, 800.0],
            seen: vec![false, false, true],
            height: 800.0,
        });
        let palette = Palette::new(true);
        let ask = |id: &str| TimelineEntry::User {
            id: id.into(),
            text: format!("Prompt {id}"),
            images: Vec::new(),
            at: None,
        };
        let three = [ask("a"), ask("b"), ask("c")];
        assert!(
            minimap(&app, &three[..1], 140.0, &palette).is_none(),
            "one turn"
        );
        assert!(minimap(&app, &three, 40.0, &palette).is_none(), "no gutter");
        assert!(minimap(&app, &three, 140.0, &palette).is_some());
    }

    #[test]
    fn previews_read_markdown_as_one_plain_line() {
        assert_eq!(
            plain_text("## Plan\n\n- **ship** the [`ttl` change](https://x.y)\n").as_deref(),
            Some("Plan ship the ttl change")
        );
        assert_eq!(plain_text("  \n"), None);
    }
}
