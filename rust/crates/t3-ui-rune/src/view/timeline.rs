//! The conversation timeline: user turns, assistant replies, reasoning, tool calls and notices.

use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{Kit, Markdown, TextInput};
use t3_client_runtime::commands::ApprovalDecision;
use t3_client_runtime::view_model::requests::{
    ApprovalCard, InputQuestion, RequestState, UserInputCard,
};
use t3_client_runtime::view_model::{
    TimelineEntry, Tone, ToolCard, ToolKind, ToolState, card_diff,
};

use crate::app::App;
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::diff::diff_block;
use crate::view::{ButtonLook, button, glyph};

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
    if let Some(diff) = &card.diff {
        card_el = card_el.child(diff_block(
            &format!("tool/{}/diff", card.id),
            &card_diff(diff),
            palette,
        ));
    }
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

fn request_shell(
    key: String,
    label: &str,
    glyph_icon: &'static rune::Icon,
    open: bool,
    palette: &Palette,
) -> El {
    let accent = if open {
        palette.warning
    } else {
        palette.border
    };
    let mut card = col()
        .key(key)
        .role("group")
        .label(label.to_owned())
        .w_full()
        .gap(10.0)
        .px(14.0)
        .py(12.0)
        .radius(metrics::RADIUS_LG)
        .fill(palette.card)
        .border(1.0, if open { accent.alpha(0.45) } else { accent });
    if open && !palette.dark {
        card = card.shadow(1.0, 2.0, rune::Color::BLACK.alpha(0.04));
    }
    card.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(glyph(
                glyph_icon,
                15.0,
                if open { palette.warning } else { palette.muted },
            ))
            .child(
                text(label.to_owned())
                    .font(type_::BODY_MEDIUM)
                    .color(palette.foreground)
                    .grow(1.0),
            ),
    )
}

fn state_line(state: &RequestState, responding: bool, palette: &Palette) -> El {
    let (glyph_icon, color, words) = match state {
        RequestState::Pending { can_respond: true } if responding => (
            &icons::LOADER,
            palette.info,
            "Sending your answer…".to_owned(),
        ),
        RequestState::Pending { can_respond: true } => (
            &icons::SHIELD,
            palette.warning,
            "Waiting for you".to_owned(),
        ),
        RequestState::Pending { can_respond: false } => (
            &icons::CIRCLE_X,
            palette.warning,
            "Provider process is gone. Interrupt or restart the run to respond.".to_owned(),
        ),
        RequestState::Resolved(words) => (&icons::CIRCLE_CHECK, palette.success, words.clone()),
        RequestState::Closed(words) => (&icons::CIRCLE_DASHED, palette.muted, words.clone()),
    };
    row()
        .gap(6.0)
        .center_y()
        .child(glyph(glyph_icon, 13.0, color))
        .child(
            text(words)
                .font(type_::SMALL_MEDIUM)
                .color(color)
                .wrap()
                .shrink(),
        )
}

fn approval_glyph(kind: &str) -> &'static rune::Icon {
    match kind {
        "command" => &icons::TERMINAL,
        "file-change" => &icons::FILE_PEN,
        "file-read" => &icons::EYE,
        _ => &icons::WRENCH,
    }
}

fn approval(app: &App, card: &ApprovalCard, palette: &Palette) -> El {
    let open = card.state.is_open();
    let responding = app.responding.contains_key(&card.request_id);
    let mut shell = request_shell(
        format!("approval/{}", card.request_id),
        &card.title,
        approval_glyph(&card.kind),
        open,
        palette,
    );
    if let Some(detail) = &card.detail {
        shell = shell.child(
            el().w_full()
                .px(12.0)
                .py(9.0)
                .radius(metrics::RADIUS_MD)
                .fill(palette.code)
                .border(1.0, palette.border)
                .child(
                    text(detail.clone())
                        .font(type_::MONO)
                        .color(palette.foreground)
                        .wrap()
                        .selectable(true),
                ),
        );
    }
    if let Some(reason) = &card.reason {
        shell = shell.child(
            text(reason.clone())
                .font(type_::SMALL)
                .color(palette.muted)
                .wrap(),
        );
    }
    let mut actions = row().w_full().gap(8.0).center_y().child(
        state_line(&card.state, responding, palette)
            .grow(1.0)
            .shrink(),
    );
    if open && !responding {
        for choice in &card.choices {
            let look = match choice.decision {
                ApprovalDecision::Accept => ButtonLook::Primary,
                ApprovalDecision::Decline | ApprovalDecision::Cancel => ButtonLook::Ghost,
                ApprovalDecision::AcceptForSession | ApprovalDecision::AcceptAlways => {
                    ButtonLook::Outline
                }
            };
            let request_id = card.request_id.clone();
            let decision = choice.decision;
            actions = actions.child(
                button(
                    &format!("approval/{}/{}", card.request_id, decision.as_str()),
                    &choice.label,
                    look,
                    palette,
                )
                .on_press(move |app: &mut App| app.respond(&request_id, decision)),
            );
        }
    }
    shell.child(actions)
}

fn option_chip(app: &App, card: &UserInputCard, question: &InputQuestion, palette: &Palette) -> El {
    let chosen = app
        .input_drafts
        .get(&card.request_id)
        .and_then(|drafts| drafts.get(&question.id))
        .map(|draft| draft.selected.clone())
        .unwrap_or_default();
    let typed = app.typed_answer(&card.request_id, question);
    let typed_wins = question.custom_overrides_options(&typed);
    let mut options = row().w_full().gap(6.0).flex_wrap();
    for option in &question.options {
        let selected = !typed_wins && chosen.contains(&option.value);
        let (request_id, question_owned, value) = (
            card.request_id.clone(),
            question.clone(),
            option.value.clone(),
        );
        let mut chip = row()
            .key(format!(
                "input/{}/{}/{}",
                card.request_id, question.id, option.value
            ))
            .role(if question.multi_select {
                "checkbox"
            } else {
                "radio"
            })
            .checked(selected)
            .label(option.label.clone())
            .gap(6.0)
            .h(30.0)
            .px(10.0)
            .center_y()
            .radius(15.0)
            .border(
                1.0,
                if selected {
                    palette.primary
                } else {
                    palette.input
                },
            )
            .hover(palette.accent)
            .help(option.description.clone())
            .child(
                text(option.label.clone())
                    .font(type_::SMALL_MEDIUM)
                    .color(if selected {
                        palette.primary
                    } else {
                        palette.foreground
                    }),
            );
        if selected {
            chip = chip.fill(palette.primary.alpha(0.1));
        }
        if card.state.is_open() {
            chip = chip.on_press(move |app: &mut App| {
                app.choose_option(&request_id, &question_owned, &value);
            });
        }
        options = options.child(chip);
    }
    options
}

fn user_input(app: &App, card: &UserInputCard, kit: &Kit, palette: &Palette) -> El {
    let open = card.state.is_open();
    let responding = app.responding.contains_key(&card.request_id);
    let mut shell = request_shell(
        format!("input/{}", card.request_id),
        "The agent has a question",
        &icons::CIRCLE_HELP,
        open,
        palette,
    );
    for question in &card.questions {
        let mut block = col().w_full().gap(6.0);
        if !question.header.is_empty() {
            block = block.child(
                text(question.header.clone())
                    .font(type_::LABEL)
                    .color(palette.muted),
            );
        }
        block = block.child(
            text(question.question.clone())
                .font(type_::BODY)
                .color(palette.foreground)
                .wrap(),
        );
        if !question.options.is_empty() {
            block = block.child(option_chip(app, card, question, palette));
        }
        if question.allow_custom && open {
            let slot = format!("{}/{}", card.request_id, question.id);
            let edit = TextEdit::new(app.typed_answer(&card.request_id, question));
            let initial = question.initial_answer.clone().unwrap_or_default();
            block = block.child(
                TextInput::new(&edit)
                    .placeholder(if question.options.is_empty() {
                        "Type your answer"
                    } else {
                        "Or type your own answer"
                    })
                    .label(question.question.clone())
                    .on_edit(move |app: &mut App| {
                        app.input_text
                            .entry(slot.clone())
                            .or_insert_with(|| TextEdit::new(&initial))
                    })
                    .build(kit),
            );
        }
        shell = shell.child(block);
    }
    let ready = app
        .input_answers(&card.request_id, &card.questions)
        .is_some();
    let mut actions = row().w_full().gap(8.0).center_y().child(
        state_line(&card.state, responding, palette)
            .grow(1.0)
            .shrink(),
    );
    if open && !responding {
        let (request_id, questions) = (card.request_id.clone(), card.questions.clone());
        let mut submit = button(
            &format!("input/{}/submit", card.request_id),
            "Submit",
            ButtonLook::Primary,
            palette,
        );
        submit = if ready {
            submit.on_press(move |app: &mut App| app.submit_input(&request_id, &questions))
        } else {
            submit.disabled(true).opacity(0.5)
        };
        actions = actions.child(submit);
    }
    shell.child(actions)
}

/// One timeline entry.
pub fn entry(app: &App, item: &TimelineEntry, kit: &Kit, palette: &Palette) -> El {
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
        TimelineEntry::Approval(card) => approval(app, card, palette),
        TimelineEntry::UserInput(card) => user_input(app, card, kit, palette),
    }
}
