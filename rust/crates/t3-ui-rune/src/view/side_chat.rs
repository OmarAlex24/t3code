//! The Side chat surface (`SideThreadPane` for a side chat): a hidden fork of the open thread
//! (`forkSideChat`, `relationshipToParent` with `sideChat: true`) shown beside it, with its own
//! header (title, Delete, Close), its timeline, and a composer whose draft is its own, never the
//! open thread's.

use rune::{Cursor, El, ScrollFade, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::TextArea;
use t3_client_runtime::commands::ModelSelection;
use t3_client_runtime::view_model::SideChatModel;

use crate::app::{App, Surface};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::composer::{outline, round_action};
use crate::view::parts::empty_state;
use crate::view::workspace::pointer;
use crate::view::{glyph, model_picker, timeline};

/// The header's height (`h-9`).
const HEADER: f32 = 36.0;

/// One thread's side chat: the fork it shows and the draft its composer holds.
#[derive(Debug, Clone, Default)]
pub struct SideChat {
    /// The side chat thread.
    pub thread_id: String,
    /// Its composer's draft, apart from the open thread's.
    pub draft: TextEdit,
    /// The model the open thread's composer had when the side chat started; its first message
    /// runs on it (`setModelSelection(targetRef, modelSelection)`).
    pub model: Option<ModelSelection>,
}

/// Why this thread offers no side chat, if it does not (`sideChatsOffered`).
#[must_use]
pub fn unavailable_reason(app: &App) -> Option<&'static str> {
    let capable = app.store.read(|state| {
        state
            .config()
            .and_then(|config| config.environment.capabilities.side_chats)
            == Some(true)
    });
    if !capable {
        return Some("Update this environment's T3 Code server to ask side questions.");
    }
    let thread_id = app.vm.conversation.as_ref()?.thread_id.clone();
    let nested = app.store.read(|state| {
        state.thread_or_archived(&thread_id).is_some_and(|thread| {
            thread
                .lineage
                .get("sideChat")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
                || thread
                    .lineage
                    .get("relationshipToParent")
                    .and_then(serde_json::Value::as_str)
                    == Some("subagent")
        })
    });
    nested.then_some("Side chats start from a main thread.")
}

/// The header: its title, then Delete and Close (`SideThreadPane`'s side chat bar).
fn header(model: &SideChatModel, palette: &Palette) -> El {
    let mut bar = row()
        .key("surfaces/side-chat/header")
        .w_full()
        .h(HEADER)
        .pl(12.0)
        .pr(4.0)
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(
            text(model.title.clone())
                .key("surfaces/side-chat/title")
                .role("heading")
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if model.running {
        bar = bar.child(
            text("running")
                .key("surfaces/side-chat/status")
                .role("status")
                .font(type_::MICRO)
                .color(palette.info),
        );
    }
    let icon = |key: &str, label: &str, glyph_icon: &'static rune::Icon| {
        pointer(
            el().key(key.to_owned())
                .role("button")
                .label(label.to_owned())
                .help(label.to_owned())
                .size(24.0, 24.0)
                .center()
                .radius(metrics::RADIUS_MD)
                .hover_group()
                .hover_fill(palette.accent)
                .child(glyph(glyph_icon, 14.0, palette.muted).group_color(palette.foreground)),
        )
    };
    let can_delete = model.conversation.is_some();
    let mut delete = icon(
        "surfaces/side-chat/delete",
        "Delete side chat",
        &icons::TRASH_2,
    );
    delete = if can_delete {
        delete.on_press(App::delete_side_chat)
    } else {
        delete.disabled(true).opacity(0.5)
    };
    bar.child(delete).child(
        icon("surfaces/side-chat/close", "Close side chat", &icons::X)
            .on_press(|app: &mut App| app.close_surface(Surface::SideChat)),
    )
}

/// The composer: the side chat's own draft, its model, and send.
fn composer(app: &App, model: &SideChatModel, palette: &Palette) -> El {
    let kit = palette.kit();
    let Some(side) = app.right_panel.side_chat.as_ref() else {
        return el();
    };
    let editor = TextArea::new(&side.draft)
        .placeholder("Ask a side question…")
        .label("Side chat message")
        .plain()
        .width(None)
        .auto_grow(2, 6)
        .on_edit(|app: &mut App| {
            &mut app
                .right_panel
                .side_chat
                .get_or_insert_with(Default::default)
                .draft
        })
        .on_submit(|app: &mut App, _: &mut Tx| app.submit_side_chat())
        .build(&kit);
    let enabled = app.can_send_side_chat();
    let send = round_action(
        el().key("surfaces/side-chat/send")
            .role("button")
            .label("Send side chat message")
            .help("Send side chat message")
            .size(32.0, 32.0)
            .radius(16.0)
            .center(),
        enabled,
        &icons::ARROW_UP,
        palette,
    );
    let send = if enabled {
        send.on_press(App::submit_side_chat)
    } else {
        send
    };
    let selection = side.model.as_ref().or(model.model.as_ref());
    let mut card = col()
        .key("surfaces/side-chat/composer")
        .w_full()
        .padding(1.0)
        .radius(16.0)
        .fill(palette.card)
        .border(1.0, outline(palette))
        .child(
            el().key("surfaces/side-chat/editor")
                .w_full()
                .px(16.0)
                .pt(14.0)
                .pb(6.0)
                .child(editor),
        )
        .child(
            row()
                .w_full()
                .px(8.0)
                .pb(8.0)
                .gap(8.0)
                .center_y()
                .child(el().grow(1.0))
                .child(
                    model_picker::model_chip(
                        app,
                        selection,
                        "surfaces/side-chat/model",
                        false,
                        palette,
                    )
                    .role("note"),
                )
                .child(send),
        );
    if !palette.dark {
        card = card.shadow(1.0, 2.0, rune::Color::BLACK.alpha(0.05));
    }
    col().w_full().px(12.0).pt(8.0).pb(12.0).child(card)
}

/// A short muted line under the header (`p-3 text-xs`).
fn note(key: &str, words: &str, palette: &Palette) -> El {
    text(words.to_owned())
        .key(key.to_owned())
        .role("status")
        .font(type_::SMALL)
        .color(palette.muted)
        .wrap()
        .w_full()
        .padding(12.0)
}

/// The Side chat surface.
pub fn surface(app: &App, palette: &Palette) -> El {
    if let Some(reason) = unavailable_reason(app) {
        return empty_state(
            "surfaces/side-chat/unavailable",
            crate::view::surfaces::icon(Surface::SideChat),
            Surface::SideChat.label(),
            reason,
            None,
            palette,
        );
    }
    let Some(model) = app.vm.side_chat.as_ref() else {
        return note(
            "surfaces/side-chat/starting",
            "Starting side chat…",
            palette,
        );
    };
    let mut pane = col()
        .key("surfaces/side-chat")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(header(model, palette));
    if model.deleted {
        return pane.child(note(
            "surfaces/side-chat/deleted",
            "This side chat was deleted.",
            palette,
        ));
    }
    let Some(conversation) = model.conversation.as_ref() else {
        return pane.child(note(
            "surfaces/side-chat/starting",
            "Starting side chat…",
            palette,
        ));
    };
    let kit = palette.kit();
    let body = if !conversation.loaded {
        note(
            "surfaces/side-chat/loading",
            conversation
                .load_error
                .as_deref()
                .unwrap_or("Loading conversation…"),
            palette,
        )
        .grow(1.0)
    } else if conversation.entries.is_empty() {
        col()
            .key("surfaces/side-chat/empty")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .padding(24.0)
            .child(
                text("Ask a side question while this thread keeps working.")
                    .font(type_::SMALL)
                    .color(palette.muted)
                    .wrap()
                    .align(rune::Align::Center),
            )
    } else {
        // The open thread's "Working for" row owns its key while it runs.
        let main_working = app
            .vm
            .conversation
            .as_ref()
            .is_some_and(|conversation| conversation.working);
        let working = conversation
            .working
            .then_some(conversation.working_since)
            .filter(|_| !main_working);
        col()
            .key("surfaces/side-chat/timeline")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::stick_bottom())
            .scroll_fade(ScrollFade::strength(16.0))
            .child(
                col()
                    .w_full()
                    .gap(18.0)
                    .px(16.0)
                    .pt(16.0)
                    .pb(16.0)
                    .children(timeline::thread_rows(
                        app,
                        &conversation.entries,
                        working,
                        &kit,
                        palette,
                    )),
            )
    };
    pane = pane.child(body).child(composer(app, model, palette));
    pane.cursor(Cursor::Default)
}
