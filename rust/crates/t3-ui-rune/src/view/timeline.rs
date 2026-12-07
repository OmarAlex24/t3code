//! The conversation timeline: user turns, assistant replies, reasoning, tool calls and notices.

use rune::{El, col, el, row, text};
use rune_kit::{Kit, Markdown};
use t3_client_runtime::view_model::{TimelineEntry, Tone, ToolCard, ToolKind, ToolState};

use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::glyph;

fn user_turn(id: &str, body: &str, palette: &Palette) -> El {
    row()
        .key(format!("turn/{id}"))
        .w_full()
        .justify_end()
        .child(
            el().max_w(560.0)
                .px(16.0)
                .py(11.0)
                .radius(metrics::RADIUS_XL)
                .fill(palette.message)
                .child(
                    text(body.to_owned())
                        .font(type_::BODY)
                        .color(palette.foreground),
                ),
        )
}

fn worked_for(id: &str, label: &str, palette: &Palette) -> El {
    col()
        .key(format!("worked/{id}"))
        .w_full()
        .pb(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(
                    text(label.to_owned())
                        .font(type_::BODY)
                        .color(palette.muted),
                )
                .child(glyph(&icons::CHEVRON_RIGHT, 14.0, palette.muted)),
        )
}

fn assistant_turn(id: &str, body: &str, streaming: bool, kit: &Kit, palette: &Palette) -> El {
    let reply = if body.is_empty() {
        text(if streaming { "Thinking…" } else { "" })
            .font(type_::BODY)
            .color(palette.muted)
    } else {
        Markdown::new(body.to_owned())
            .streaming(streaming)
            .selectable(true)
            .build(kit)
    };
    col().key(format!("turn/{id}")).w_full().child(reply)
}

fn reasoning(id: &str, body: &str, palette: &Palette) -> El {
    row()
        .key(format!("turn/{id}"))
        .w_full()
        .gap(8.0)
        .center_y()
        .child(glyph(&icons::BRAIN, 14.0, palette.muted))
        .child(text("Thought").font(type_::BODY).color(palette.muted))
        .child(
            text(body.lines().next().unwrap_or_default().to_owned())
                .font(type_::BODY)
                .color(palette.secondary)
                .truncate()
                .grow(1.0),
        )
}

fn tool_glyph(kind: ToolKind) -> &'static rune::Icon {
    match kind {
        ToolKind::Command => &icons::TERMINAL,
        ToolKind::FileChange => &icons::FILE_DIFF,
        ToolKind::Search => &icons::SEARCH,
        ToolKind::Tool => &icons::WRENCH,
    }
}

fn tool_verb(kind: ToolKind, state: ToolState) -> &'static str {
    match (kind, state) {
        (ToolKind::Command, ToolState::Running) => "Running",
        (ToolKind::Command, _) => "Ran",
        (ToolKind::FileChange, ToolState::Running) => "Editing",
        (ToolKind::FileChange, _) => "Edited",
        (ToolKind::Search, ToolState::Running) => "Searching",
        (ToolKind::Search, _) => "Searched",
        (ToolKind::Tool, ToolState::Running) => "Calling",
        (ToolKind::Tool, _) => "Called",
    }
}

fn tool_card(card: &ToolCard, palette: &Palette) -> El {
    let title_font = if card.kind == ToolKind::Command {
        type_::MONO
    } else {
        type_::BODY
    };
    let mut head = row()
        .w_full()
        .h(28.0)
        .gap(8.0)
        .center_y()
        .child(glyph(tool_glyph(card.kind), 14.0, palette.muted))
        .child(
            text(tool_verb(card.kind, card.state))
                .font(type_::BODY)
                .color(palette.muted),
        )
        .child(
            text(card.title.clone())
                .font(title_font)
                .color(palette.foreground)
                .truncate()
                .shrink(),
        )
        .child(el().grow(1.0));
    if let (Some(additions), Some(deletions)) = (card.additions, card.deletions) {
        head = head
            .child(
                text(format!("+{additions}"))
                    .font(type_::MONO)
                    .color(palette.addition),
            )
            .child(
                text(format!("-{deletions}"))
                    .font(type_::MONO)
                    .color(palette.deletion),
            );
    }
    head = match card.state {
        ToolState::Running => head.child(glyph(&icons::LOADER, 14.0, palette.info)),
        ToolState::Failed => {
            let code = card
                .exit_code
                .map_or_else(|| "Failed".to_owned(), |code| format!("exit {code}"));
            head.child(text(code).font(type_::SMALL).color(palette.error))
                .child(glyph(&icons::CIRCLE_X, 14.0, palette.error))
        }
        ToolState::Done => head.child(glyph(&icons::CHEVRON_DOWN, 14.0, palette.muted)),
    };
    let mut card_el = col()
        .key(format!("tool/{}", card.id))
        .w_full()
        .gap(6.0)
        .child(head);
    if !card.output.is_empty() {
        let mut output = col()
            .w_full()
            .px(12.0)
            .py(10.0)
            .radius(metrics::RADIUS_MD)
            .fill(palette.code)
            .border(1.0, palette.border);
        for line in &card.output {
            output = output.child(
                text(line.clone())
                    .font(type_::MONO)
                    .color(palette.muted)
                    .truncate(),
            );
        }
        card_el = card_el.child(output);
    }
    card_el
}

fn notice(id: &str, body: &str, tone: Tone, palette: &Palette) -> El {
    let (glyph_icon, color) = match tone {
        Tone::Info => (&icons::INFO, palette.muted),
        Tone::Error => (&icons::CIRCLE_X, palette.error),
    };
    row()
        .key(format!("notice/{id}"))
        .w_full()
        .gap(8.0)
        .px(12.0)
        .py(10.0)
        .radius(metrics::RADIUS_MD)
        .fill(color.alpha(0.08))
        .child(glyph(glyph_icon, 14.0, color))
        .child(
            text(body.to_owned())
                .font(type_::BODY)
                .color(color)
                .grow(1.0),
        )
}

/// One timeline entry.
pub fn entry(item: &TimelineEntry, kit: &Kit, palette: &Palette) -> El {
    match item {
        TimelineEntry::User { id, text: body } => user_turn(id, body, palette),
        TimelineEntry::WorkedFor { id, label } => worked_for(id, label, palette),
        TimelineEntry::Assistant {
            id,
            text: body,
            streaming,
        } => assistant_turn(id, body, *streaming, kit, palette),
        TimelineEntry::Reasoning { id, text: body } => reasoning(id, body, palette),
        TimelineEntry::Tool(card) => tool_card(card, palette),
        TimelineEntry::Notice {
            id,
            text: body,
            tone,
        } => notice(id, body, *tone, palette),
    }
}
