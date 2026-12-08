//! The conversation timeline: user turns, assistant replies, reasoning, tool calls and notices.

use rune::{Color, El, TextEdit, col, el, row, text};
use rune_kit::{CodeFrame, Kit, Markdown, MarkdownStyle, TextInput};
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

/// The user's turn: `max-w-[80%] rounded-2xl bg-message p-3`, right-aligned.
fn user_turn(id: &str, body: &str, palette: &Palette) -> El {
    row()
        .key(format!("turn/{id}"))
        .w_full()
        .justify_end()
        .child(
            el().max_w(metrics::CHAT_MAX_WIDTH * 0.8)
                .padding(12.0)
                .radius(16.0)
                .fill(palette.message)
                .child(
                    text(body.to_owned())
                        .font(type_::BODY)
                        .color(palette.foreground)
                        .wrap()
                        .selectable(true),
                ),
        )
}

/// The "Worked for …" divider that closes a turn's work log.
fn worked_for(id: &str, label: &str, palette: &Palette) -> El {
    col()
        .key(format!("worked/{id}"))
        .w_full()
        .pt(4.0)
        .pb(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border.alpha(0.6))
        .child(
            row()
                .px(4.0)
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

/// `MarkdownCodeBlock`: a `--code-background` card with a hairline, its language in a small
/// monospace header over the code.
fn code_frame(card: El, frame: &CodeFrame<'_>, palette: &Palette) -> El {
    let language = frame.language.unwrap_or("text").to_owned();
    col()
        .w_full()
        .radius(metrics::RADIUS_MD)
        .fill(palette.code)
        .border(1.0, palette.border)
        .clip_rounded(metrics::RADIUS_MD)
        .child(
            row().w_full().pl(12.0).pr(6.0).pt(6.0).child(
                text(language)
                    .font(type_::MONO_SMALL)
                    .color(palette.foreground.alpha(0.72)),
            ),
        )
        .child(card)
}

fn assistant_turn(id: &str, body: &str, streaming: bool, kit: &Kit, palette: &Palette) -> El {
    let reply = if body.is_empty() {
        text(if streaming { "Thinking…" } else { "" })
            .font(type_::BODY)
            .color(palette.muted)
    } else {
        let frame_palette = *palette;
        Markdown::new(body.to_owned())
            .streaming(streaming)
            .selectable(true)
            .style(
                MarkdownStyle::from_kit(kit)
                    .code_block(palette.code, Color::TRANSPARENT)
                    .code_block_radius(metrics::RADIUS_MD)
                    .code_block_padding(12.0, 10.0)
                    .code_margin(10.0, 10.0),
            )
            .code_frame(move |card, frame| code_frame(card, frame, &frame_palette))
            .code_frame_key(palette.dark)
            .build(kit)
    };
    col().key(format!("turn/{id}")).w_full().child(reply)
}

/// One work-log line (`WorkLogLine`): a 24-point icon slot, the label and trailing status.
fn work_line(glyph_icon: &'static rune::Icon, ink: Color, label: El) -> El {
    row()
        .w_full()
        .min_h(24.0)
        .px(2.0)
        .gap(6.0)
        .center_y()
        .child(
            el().size(24.0, 24.0)
                .center()
                .child(glyph(glyph_icon, 16.0, ink)),
        )
        .child(label.grow(1.0).min_w(0.0))
}

fn reasoning(id: &str, body: &str, palette: &Palette) -> El {
    work_line(
        &icons::BRAIN,
        palette.muted.alpha(0.8),
        row()
            .gap(6.0)
            .center_y()
            .child(text("Thought").font(type_::BODY).color(palette.muted))
            .child(
                text(body.lines().next().unwrap_or_default().to_owned())
                    .font(type_::BODY)
                    .color(palette.secondary)
                    .truncate()
                    .shrink(),
            ),
    )
    .key(format!("turn/{id}"))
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

/// A tool call as the web's work-log row: a muted kind glyph, the verb and headline, the line
/// counts and a status glyph, with its diff or output beneath, indented under the label.
fn tool_card(card: &ToolCard, palette: &Palette) -> El {
    let title_font = if card.kind == ToolKind::Command {
        type_::MONO
    } else {
        type_::BODY
    };
    let has_detail = card.diff.is_some() || !card.output.is_empty();
    let icon_ink = match card.state {
        ToolState::Failed => palette.error.alpha(0.7),
        _ => palette.muted.alpha(0.8),
    };
    let mut label = row()
        .gap(6.0)
        .center_y()
        .child(
            text(tool_verb(card.kind, card.state))
                .font(type_::BODY)
                .color(palette.secondary),
        )
        .child(
            text(card.title.clone())
                .font(title_font)
                .color(palette.foreground.alpha(0.8))
                .truncate()
                .shrink(),
        )
        .child(el().grow(1.0));
    if let (Some(additions), Some(deletions)) = (card.additions, card.deletions) {
        label = label
            .child(
                text(format!("+{additions}"))
                    .font(type_::MONO_SMALL)
                    .color(palette.addition),
            )
            .child(
                text(format!("-{deletions}"))
                    .font(type_::MONO_SMALL)
                    .color(palette.deletion),
            );
    }
    label = match card.state {
        ToolState::Running => label.child(glyph(&icons::LOADER, 13.0, palette.info)),
        ToolState::Failed => {
            let code = card
                .exit_code
                .map_or_else(|| "Failed".to_owned(), |code| format!("exit {code}"));
            label
                .child(text(code).font(type_::SMALL).color(palette.error))
                .child(glyph(&icons::CIRCLE_X, 13.0, palette.error.alpha(0.7)))
        }
        ToolState::Done if has_detail => {
            label.child(glyph(&icons::CHEVRON_DOWN, 13.0, palette.muted.alpha(0.7)))
        }
        ToolState::Done => label,
    };
    let mut card_el = col()
        .key(format!("tool/{}", card.id))
        .w_full()
        .child(work_line(tool_glyph(card.kind), icon_ink, label));
    if let Some(diff) = &card.diff {
        card_el = card_el.child(el().w_full().pl(4.0).pt(2.0).pb(8.0).child(diff_block(
            &format!("tool/{}/diff", card.id),
            &card_diff(diff),
            palette,
        )));
    }
    if !card.output.is_empty() {
        let mut output = col().w_full().pl(30.0).pr(2.0).py(4.0);
        for line in &card.output {
            output = output.child(
                text(line.clone())
                    .font(type_::MONO_SMALL)
                    .color(palette.secondary)
                    .truncate()
                    .selectable(true),
            );
        }
        card_el = card_el.child(output);
    }
    card_el
}

fn notice(id: &str, body: &str, tone: Tone, palette: &Palette) -> El {
    let (glyph_icon, icon_ink, ink, font) = match tone {
        Tone::Info => (
            &icons::INFO,
            palette.muted.alpha(0.8),
            palette.secondary,
            type_::BODY,
        ),
        Tone::Error => (
            &icons::CIRCLE_X,
            palette.error,
            palette.error,
            type_::BODY_MEDIUM,
        ),
    };
    work_line(
        glyph_icon,
        icon_ink,
        text(body.to_owned()).font(font).color(ink).wrap(),
    )
    .key(format!("notice/{id}"))
}

fn request_shell(
    key: String,
    label: &str,
    glyph_icon: &'static rune::Icon,
    open: bool,
    palette: &Palette,
) -> El {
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
        .border(1.0, if open { palette.input } else { palette.border });
    if open && !palette.dark {
        card = card.shadow(1.0, 2.0, Color::BLACK.alpha(0.05));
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
