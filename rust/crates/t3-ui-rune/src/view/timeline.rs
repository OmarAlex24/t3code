//! The conversation timeline: user turns, assistant replies, reasoning, tool calls and notices.

use std::borrow::Cow;
use std::collections::HashSet;
use std::f32::consts::FRAC_PI_2;
use std::ops::RangeInclusive;
use std::time::Duration;

use rune::tok::TextStyle;
use rune::{
    Align, Color, Cursor, Curve, Easing, Edge, El, LinkPaint, ScrollSpec, Span, TextEdit,
    Transition, Tx, col, el, row, text,
};
use rune_kit::{CodeFrame, Kit, Markdown, MarkdownStyle, TextInput};
use serde_json::Value;
use t3_client_runtime::commands::ApprovalDecision;
use t3_client_runtime::view_model::background_work::BackgroundWork;
use t3_client_runtime::view_model::requests::{
    ApprovalCard, InputQuestion, RequestState, UserInputCard,
};
use t3_client_runtime::view_model::work_log::{WorkIcon, live_thought_line};
use t3_client_runtime::view_model::{
    MessageImage, ReplySource, SubagentCard, SubagentState, TimelineEntry, Tone, ToolCard,
    ToolKind, ToolState, card_diff, duration_label,
};

use crate::app::{App, UiCommand};
use crate::icons;
use crate::motion;
use crate::theme::{Palette, metrics, type_};
use crate::view::diff::diff_block;
use crate::view::links;
use crate::view::syntax;
use crate::view::workspace::pointer;
use crate::view::{ButtonLook, button, glyph};

/// How long a code block's Copy button reads "Copied" (`useCopyToClipboard`'s `timeout`).
pub const COPIED_FOR: f64 = 1.2;

/// The heights the terminal drawer's top edge drags between.
pub const TERMINAL_HEIGHTS: RangeInclusive<f32> = 140.0..=520.0;

/// A disclosure opening or shutting: its chevron's quarter turn, the rows below making room
/// and the body's reveal, all on one 150 ms ease-out.
pub const FOLD: Curve = Curve::tween(0.15, Easing::EASE_OUT);

/// What the timeline remembers between frames. Work rows (tool calls, thoughts) and finished
/// turns' "Worked for …" folds start closed, and code blocks start wrapped, as on the web. It
/// also holds the height the user dragged the terminal drawer to, and whether
/// the timeline is scrolled up from its end.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TimelineUiState {
    /// The work rows and turn folds the user opened, by entry id.
    expanded: HashSet<String>,
    /// The code blocks the user stopped wrapping, by owning entry and block index.
    unwrapped: HashSet<(String, usize)>,
    /// The code block that copied last, and the clock it reads "Copied" until.
    copied: Option<(String, usize, f64)>,
    /// The terminal drawer's height, once its edge was dragged.
    terminal_height: Option<f32>,
    /// Whether the timeline sits far enough above its end to offer "Scroll to end".
    scrolled_up: bool,
    /// Whether "Scroll to end" shows: `scrolled_up` as of the last poll.
    scroll_pill: bool,
    /// The row that holds its place while "Load earlier turns" lands older turns above it.
    history_anchor: Option<HistoryAnchor>,
    /// The user turn under the pointer on the turn minimap.
    minimap_hover: Option<usize>,
}

/// The row "Load earlier turns" was pressed above, and what the thread's projection was then.
#[derive(Debug, Clone, PartialEq)]
struct HistoryAnchor {
    thread_id: String,
    key: String,
    revision: u64,
    began: bool,
}

impl TimelineUiState {
    /// The terminal drawer's height: `metrics::TERMINAL_HEIGHT` until its edge is dragged.
    #[must_use]
    pub fn terminal_height(&self) -> f32 {
        self.terminal_height.unwrap_or(metrics::TERMINAL_HEIGHT)
    }

    /// Drags the terminal drawer to `height`, held inside [`TERMINAL_HEIGHTS`].
    pub fn set_terminal_height(&mut self, height: f32) {
        if height.is_finite() {
            self.terminal_height =
                Some(height.clamp(*TERMINAL_HEIGHTS.start(), *TERMINAL_HEIGHTS.end()));
        }
    }

    /// Whether the timeline is scrolled up from its end.
    #[must_use]
    pub fn scrolled_up(&self) -> bool {
        self.scrolled_up
    }

    /// Records whether the timeline is scrolled up; true when that changed. The pill follows
    /// on the next poll ([`TimelineUiState::tick`]).
    pub fn set_scrolled_up(&mut self, up: bool) -> bool {
        let changed = self.scrolled_up != up;
        self.scrolled_up = up;
        if !up {
            // Back at the end, the timeline follows new turns again.
            self.history_anchor = None;
        }
        changed
    }

    /// The user turn the pointer is over on the turn minimap.
    #[must_use]
    pub fn minimap_hover(&self) -> Option<usize> {
        self.minimap_hover
    }

    /// Points the turn minimap at turn `index`, or at none.
    pub fn set_minimap_hover(&mut self, index: Option<usize>) {
        self.minimap_hover = index;
    }

    /// Whether "Scroll to end" shows.
    #[must_use]
    pub fn shows_scroll_to_end(&self) -> bool {
        self.scroll_pill
    }

    /// Whether the work row or turn fold `id` is open.
    #[must_use]
    pub fn is_expanded(&self, id: &str) -> bool {
        self.expanded.contains(id)
    }

    /// Opens or closes the work row or turn fold `id`.
    pub fn toggle(&mut self, id: &str) {
        if !self.expanded.remove(id) {
            self.expanded.insert(id.to_owned());
        }
    }

    /// Turns line wrapping of code block `index` in entry `owner` off or back on.
    pub fn toggle_wrap(&mut self, owner: &str, index: usize) {
        let block = (owner.to_owned(), index);
        if !self.unwrapped.remove(&block) {
            self.unwrapped.insert(block);
        }
    }

    /// The code blocks of entry `owner` that scroll sideways instead of wrapping, in order.
    #[must_use]
    pub fn unwrapped_in(&self, owner: &str) -> Vec<usize> {
        let mut blocks: Vec<usize> = self
            .unwrapped
            .iter()
            .filter(|(entry, _)| entry == owner)
            .map(|(_, index)| *index)
            .collect();
        blocks.sort_unstable();
        blocks
    }

    /// Marks code block `index` of entry `owner` as copied at clock `now`.
    pub fn mark_copied(&mut self, owner: &str, index: usize, now: f64) {
        self.copied = Some((owner.to_owned(), index, now + COPIED_FOR));
    }

    /// The code block of entry `owner` that reads "Copied", if one does.
    #[must_use]
    pub fn copied_in(&self, owner: &str) -> Option<usize> {
        self.copied
            .as_ref()
            .filter(|(entry, _, _)| entry == owner)
            .map(|(_, index, _)| *index)
    }

    /// `AppSpec::poll`'s part: clears a "Copied" mark whose time is up, else asks to be polled
    /// again when it will be; and shows or hides "Scroll to end" as the timeline's scroll
    /// observer last reported. True when the view should redraw.
    pub fn tick(&mut self, now: f64, tx: &mut Tx) -> bool {
        // The observer reports from a scroll glide's frames, which Rune lands without motion;
        // the pill's rise and fade are meant, so this commit asks for them.
        let pill = self.scroll_pill != self.scrolled_up;
        if pill {
            self.scroll_pill = self.scrolled_up;
            tx.animated();
        }
        let copied = match self.copied {
            Some((_, _, until)) if now >= until => {
                self.copied = None;
                true
            }
            Some((_, _, until)) => {
                tx.wake_after(Duration::from_secs_f64(until - now));
                false
            }
            None => false,
        };
        pill || copied
    }
}

/// Lucide `copy`.
static COPY: rune::Icon = rune::Icon {
    name: "t3-copy",
    view: 24.0,
    body: concat!(
        r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
        r#"<rect width="14" height="14" x="8" y="8" rx="2" ry="2"/>"#,
        r#"<path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/></g>"#,
    ),
};

/// Lucide `wrap-text`.
static WRAP_TEXT: rune::Icon = rune::Icon {
    name: "t3-wrap-text",
    view: 24.0,
    body: concat!(
        r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
        r#"<path d="M3 6h18"/><path d="M3 12h15a3 3 0 1 1 0 6h-4"/><path d="m16 16-2 2 2 2"/>"#,
        r#"<path d="M3 18h7"/></g>"#,
    ),
};

/// A reply's prose: `text-sm leading-relaxed`.
const PROSE: TextStyle = TextStyle::new(14.0, 400.0).lh(22.75);

/// Fenced code: `--font-size-code` (13 by default) at `leading-snug`.
const CODE: TextStyle = TextStyle::new(13.0, 400.0).lh(18.0).mono();

/// A code block's language: `font-mono text-2xs`.
const CODE_LABEL: TextStyle = TextStyle::new(11.0, 400.0).lh(16.0).mono();

/// A tool call's output (`toolCallExpandedBodyClassName`): code size at `leading-relaxed`.
const TOOL_OUTPUT: TextStyle = TextStyle::new(13.0, 400.0).lh(21.0).mono();

/// `ChatMarkdown`'s look (`.chat-markdown` in `index.css`) on Rune Kit's renderer, its prose
/// in `ink` at the device's interface size and code at its code size: the heading scale at 1.3
/// line height, `0.65rem` block rhythm, the inline code pill, info-coloured links, a 35% quote
/// rule and row-hairline tables with a semibold header.
pub fn markdown_style(kit: &Kit, palette: &Palette, ink: Color) -> MarkdownStyle {
    const BLOCK: f32 = 10.4;
    let heading = |size: f32| palette.ui(TextStyle::new(size, 600.0).lh(size * 1.3));
    let hairline = palette.hairline(0.6);
    MarkdownStyle::from_kit(kit)
        .text(ink)
        .muted(palette.muted)
        .heading_color(palette.foreground)
        .body_font(palette.ui(PROSE))
        .heading_font(1, heading(20.0))
        .heading_font(2, heading(18.0))
        .heading_font(3, heading(16.0))
        .heading_font(4, heading(14.0))
        .heading_margin(1, 20.0, 8.0)
        .heading_margin(2, 20.0, 8.0)
        .heading_margin(3, 20.0, 8.0)
        .heading_margin(4, 20.0, 8.0)
        .paragraph_margin(BLOCK, BLOCK)
        .list_margin(BLOCK, BLOCK)
        .quote_margin(BLOCK, BLOCK)
        .rule_margin(BLOCK, BLOCK)
        .code_margin(BLOCK, BLOCK)
        .table_margin(BLOCK, BLOCK)
        .list(20.0, 4.0)
        .list_markers_outside(true)
        .strong_weight(700.0)
        .inline_code_bg(palette.foreground.alpha(0.1))
        .inline_code_text(palette.foreground)
        .inline_code_font(0.85, 400.0)
        .inline_code_pad(4.0)
        .link(palette.info)
        .link_underline(Color::TRANSPARENT)
        .link_hover(palette.info)
        .quote(ink.alpha(ink.a * 0.35), 2.0, 12.8, ink)
        .rule(if palette.dark {
            palette.muted
        } else {
            palette.border
        })
        // The frame around each block owns its fill and hairline (`code_frame`).
        .code_block(Color::TRANSPARENT, Color::TRANSPARENT)
        .code_block_radius(metrics::RADIUS_MD)
        .code_block_padding(14.0, 12.0)
        .code_block_font(palette.code(CODE))
        .code_block_text(palette.code_foreground)
        .plain_code_text(palette.code_foreground)
        .table_outline(None)
        .table_column_rules(None)
        .table_rules(hairline)
        .table_header_fill(Color::TRANSPARENT)
        .table_header_rule(hairline)
        .table_header_text(palette.foreground)
        .table_header_weight(600.0)
        .table_cell_padding(12.0, 7.2)
        .table_header_pad(12.0, 8.8)
        .table_flush_left(true)
        .table_full_width(true)
        .table_column_align(false)
}

/// The colours a code frame draws with, as a memo key: a theme change rebuilds settled blocks.
fn palette_key(palette: &Palette) -> Vec<u32> {
    [
        palette.code,
        palette.code_foreground,
        palette.border,
        palette.muted,
        palette.foreground,
        palette.accent,
        palette.surface_secondary,
    ]
    .iter()
    .flat_map(|color| [color.r, color.g, color.b, color.a].map(f32::to_bits))
    .collect()
}

/// A code block's header control (`Button variant="ghost-muted" size="icon-xs"`): 24 points,
/// a muted 12-point glyph that brightens under the pointer on the accent. `pressed` is the
/// wrap toggle's `secondary` look while it is on. A new glyph (Copy turning into its check)
/// pops in as the old one shrinks away.
fn code_action(
    key: String,
    label: &str,
    glyph_icon: &'static rune::Icon,
    pressed: bool,
    palette: &Palette,
) -> El {
    const SWAP_IN: Curve = Curve::tween(0.14, Easing::EASE_OUT);
    const SWAP_OUT: Curve = Curve::tween(0.1, Easing::EASE_IN);
    let face = el()
        .key(format!("{key}/{}", glyph_icon.name))
        .transition(Transition::scale(0.6).allow_small_scale())
        .transition_motion(SWAP_IN, SWAP_OUT)
        .child(glyph(glyph_icon, 12.0, palette.muted).group_color(palette.foreground));
    let action = el()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .size(24.0, 24.0)
        .radius(metrics::CONTROL_RADIUS)
        .center()
        .hover_group()
        .press_scale(0.97)
        .child(face);
    pointer(if pressed {
        action
            .checked(true)
            .fill(palette.surface_secondary)
            .hover_fill(
                palette
                    .surface_secondary
                    .alpha(palette.surface_secondary.a * 0.9),
            )
    } else {
        action.hover_fill(palette.accent).press_fill(palette.accent)
    })
}

/// `MarkdownCodeBlock`: the language over the code on `--code-background` inside a hairline,
/// with the web's Wrap, Run in terminal (a finished reply's one-line shell command) and Copy
/// controls at the right of its header.
fn code_frame(
    card: El,
    frame: &CodeFrame<'_>,
    owner: &str,
    (copied, runnable): (bool, bool),
    palette: &Palette,
) -> El {
    let index = frame.index;
    let block = format!("code/{owner}/{index}");
    let language = frame.language.unwrap_or("text").to_owned();
    let (wrap_owner, copy_owner) = (owner.to_owned(), owner.to_owned());
    let source = frame
        .source
        .strip_suffix('\n')
        .unwrap_or(frame.source)
        .to_owned();
    let wrap = code_action(
        format!("{block}/wrap"),
        if frame.wrapped {
            "Disable line wrap"
        } else {
            "Wrap lines"
        },
        &WRAP_TEXT,
        frame.wrapped,
        palette,
    )
    .on_press(move |app: &mut App| app.timeline_ui.toggle_wrap(&wrap_owner, index));
    let copy = code_action(
        format!("{block}/copy"),
        if copied { "Copied" } else { "Copy code" },
        if copied { &icons::CHECK } else { &COPY },
        false,
        palette,
    )
    .on_press_tx(move |app: &mut App, tx: &mut Tx| {
        tx.copy(source.clone());
        app.timeline_ui.mark_copied(&copy_owner, index, tx.clock());
        tx.wake_after(Duration::from_secs_f64(COPIED_FOR));
    });
    let run = (runnable && !frame.open)
        .then(|| runnable_command(frame.language.unwrap_or_default(), frame.source))
        .flatten()
        .map(|command| {
            code_action(
                format!("{block}/run"),
                "Run in terminal",
                &icons::PLAY,
                false,
                palette,
            )
            .on_press(move |app: &mut App| app.run_project_script(&command))
        });
    // Inset by the hairline so a block scrolling sideways never paints over it.
    col()
        .key(block.clone())
        .w_full()
        .padding(1.0)
        .radius(metrics::RADIUS_MD)
        .fill(palette.code)
        .border(1.0, palette.border)
        .clip_rounded(metrics::RADIUS_MD)
        .child(
            row()
                .w_full()
                .pl(11.0)
                .pr(5.0)
                .pt(5.0)
                .gap(8.0)
                .center_y()
                .child(language_mark(&block, language, palette))
                .child(el().grow(1.0))
                .child(
                    row()
                        .role("toolbar")
                        .label("Code block actions")
                        .gap(2.0)
                        .center_y()
                        .child(wrap)
                        .children(run)
                        .child(copy),
                ),
        )
        .child(card)
}

/// `MarkdownCodeBlock`'s `canRun`: a shell block's one-line command, trimmed, unless it
/// continues past its line or holds a control or invisible format character, which would make
/// what the terminal receives differ from what the block shows.
fn runnable_command(language: &str, source: &str) -> Option<String> {
    if !is_shell(language) {
        return None;
    }
    let body = source.strip_suffix('\n').unwrap_or(source);
    if body.chars().any(|c| c.is_control() || is_format_char(c)) {
        return None;
    }
    let command = body.trim();
    (!command.is_empty() && !command.ends_with('\\')).then(|| command.to_owned())
}

/// Unicode's `Cf` (format) characters: bidi controls, zero-width marks and the like.
fn is_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{600}'..='\u{605}'
            | '\u{61c}'
            | '\u{6dd}'
            | '\u{70f}'
            | '\u{890}'..='\u{891}'
            | '\u{8e2}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{110cd}'
            | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}

/// The languages `MarkdownCodeBlock` draws the shell file glyph for instead of their name.
fn is_shell(language: &str) -> bool {
    matches!(
        language,
        "sh" | "bash" | "zsh" | "fish" | "shell" | "powershell" | "pwsh"
    )
}

/// Pierre's shell-script glyph: a `$` prompt over its cursor.
static SHELL_PROMPT: rune::Icon = rune::Icon {
    name: "t3-shell-prompt",
    view: 16.0,
    body: concat!(
        r#"<g fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
        r#"<path d="M8.5 4.5C8.1 3.9 7.4 3.5 6.5 3.5 5.3 3.5 4.5 4.2 4.5 5.1 4.5 7.3 8.5 6.2 8.5 8.6 8.5 9.6 7.6 10.3 6.5 10.3 5.5 10.3 4.8 9.9 4.4 9.2"/>"#,
        r#"<path d="M6.5 2v1.5M6.5 10.3V12"/><path d="M10 12.5h3.5"/></g>"#,
    ),
};

/// A code block's language at the left of its header (`MarkdownCodeBlockLanguage`): the shell
/// glyph, named for assistive tech and its tooltip, for a shell; the name otherwise.
fn language_mark(block: &str, language: String, palette: &Palette) -> El {
    if !is_shell(&language) {
        return text(language)
            .font(palette.ui(CODE_LABEL))
            .color(palette.code_foreground.alpha(0.72))
            .truncate()
            .shrink();
    }
    el().key(format!("{block}/shell"))
        .role("img")
        .label(format!("Language: {language}"))
        .help(language)
        .size(16.0, 16.0)
        .center()
        .child(glyph(&SHELL_PROMPT, 14.0, palette.success))
}

/// Whose words a Markdown body holds: the agent's reply (whose shell blocks run in the
/// terminal), its thought, or the user's prompt in its bubble (`user-message-markdown`: typed
/// line breaks kept, inline code tinted with the bubble's ink).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Voice {
    Reply,
    Thought,
    User,
}

/// Markdown `body` the way `ChatMarkdown` draws it, prose in `ink`, fenced code in the web's
/// code colours. `owner` keys its code blocks' wrap and copy state.
#[allow(clippy::too_many_arguments)]
fn chat_markdown(
    app: &App,
    owner: &str,
    body: &str,
    streaming: bool,
    voice: Voice,
    ink: Color,
    kit: &Kit,
    palette: &Palette,
) -> El {
    let ui = &app.timeline_ui;
    let copied = ui.copied_in(owner);
    let runnable = voice == Voice::Reply && !streaming;
    let unwrapped = ui.unwrapped_in(owner);
    let scrolling = unwrapped.clone();
    let frame_palette = *palette;
    let frame_owner = owner.to_owned();
    let mut style = markdown_style(kit, palette, ink);
    if voice == Voice::User {
        style = style.inline_code_bg(ink.alpha(0.1)).inline_code_text(ink);
    }
    // Tables fit the lane, wrapping at words, and scroll only when their words alone are wider
    // (`.chat-markdown table`); a thought sits 30 points in from it.
    let lane = app.lane_width.get();
    let text_width = match voice {
        Voice::Reply => lane,
        Voice::Thought => lane - 30.0,
        Voice::User => 0.0,
    };
    if text_width > 0.0 {
        style = style.text_width(text_width);
    }
    // `MarkdownFileLink`: file links and path-shaped code spans as labelled chips.
    let body = if voice == Voice::User {
        Cow::Borrowed(body)
    } else {
        let cwd = app
            .vm
            .conversation
            .as_ref()
            .and_then(|conversation| conversation.cwd.as_deref());
        links::file_chip_markdown(body, cwd)
    };
    let body = body.as_ref();
    let linked = body.contains("://") || body.contains("](/") || body.contains("www.");
    let body = if linked {
        style = style.link_icons(14.0, 2.8);
        let environment = environment_id(app);
        links::normalize_thread_links(body, &environment, &|link| {
            thread_title(app, link, &environment)
        })
        .into_owned()
    } else {
        body.to_owned()
    };
    let markdown = Markdown::new(body);
    let markdown = if linked {
        // A chip in the user's own bubble takes the bubble's ink where it is the canvas's
        // opposite; one whose context is gone takes the text's.
        let image = links::image_ink(palette);
        let image = if voice == Voice::User {
            links::message_chip_ink(palette, image)
        } else {
            image
        };
        wire_links(app, markdown, (image, ink), palette)
    } else {
        markdown
    };
    markdown
        .streaming(streaming)
        .hard_breaks(voice == Voice::User)
        .selectable(true)
        .wrap_anywhere(true)
        .scroll_wide(true)
        .wrap_code(true)
        .code_wrap(move |index, _| !scrolling.contains(&index))
        .code_wrap_key(&unwrapped)
        .highlighter(syntax::highlighter(palette.dark))
        .style(style)
        .code_frame(move |card, frame| {
            code_frame(
                card,
                frame,
                &frame_owner,
                (copied == Some(frame.index), runnable),
                &frame_palette,
            )
        })
        .code_frame_key((palette_key(palette), copied, runnable))
        .build(kit)
}

/// This client's environment (`""` before the server said).
fn environment_id(app: &App) -> String {
    app.store
        .read(|state| {
            state
                .config()
                .map(|config| config.environment.environment_id.to_string())
        })
        .unwrap_or_default()
}

/// The workspace root of the open thread's project.
fn open_project_root(app: &App) -> Option<String> {
    let thread_id = &app.vm.conversation.as_ref()?.thread_id;
    app.store.read(|state| {
        let thread = state.thread_or_archived(thread_id)?;
        state
            .project(thread.project_id.as_ref())
            .map(|project| project.workspace_root.to_string())
    })
}

/// The current title of the thread `link` names, when it is one of this environment's.
fn thread_title(app: &App, link: &links::ThreadLink, environment: &str) -> Option<String> {
    let here = link
        .environment_id
        .as_deref()
        .is_none_or(|linked| environment.is_empty() || linked == environment);
    here.then(|| {
        app.store.read(|state| {
            state
                .thread_or_archived(&link.thread_id)
                .map(|thread| thread.title.trim().to_owned())
                .filter(|title| !title.is_empty())
        })
    })
    .flatten()
}

/// `ChatMarkdown`'s anchors on `markdown`: thread and file links in their chips' ink and
/// weight, a thread's project favicon (or Lucide `messages-square`) before it, image chips
/// ([`links::context_chip_markdown`]) in `image_ink` with their thumbnail (Lucide `image` while
/// it loads) and their size in `text-3xs`, unresolved chips in `text_ink` behind Lucide
/// `circle-dashed`, and presses that open the thread, the file or the page.
fn wire_links(
    app: &App,
    markdown: Markdown,
    (image_ink, text_ink): (Color, Color),
    palette: &Palette,
) -> Markdown {
    let (thread_ink, file_ink) = (links::thread_ink(palette), links::file_ink(palette));
    let rasterize = |icon: &rune::Icon, ink: Color| {
        app.link_images.svg(
            glyph_svg(icon, ink).into_bytes(),
            14.0,
            crate::favicons::DECODE_SCALE,
        )
    };
    let glyph = rasterize(&icons::MESSAGES_SQUARE, thread_ink);
    let file_glyphs = file_glyphs(app, palette);
    let image_glyph = rasterize(&icons::IMAGE, image_ink);
    let unresolved_glyph = rasterize(&icons::CIRCLE_DASHED, text_ink);
    let (store, favicons) = (app.store.clone(), app.favicons.clone());
    let (here, open_root) = (environment_id(app), open_project_root(app));
    let (attachments, thumbnails) = (
        app.attachment_images.clone(),
        std::sync::Arc::clone(&app.chip_thumbnails),
    );
    let help_store = app.store.clone();
    markdown
        .link_style(move |url| {
            let (ink, size, hover) = if url.starts_with(links::IMAGE_CHIP_LINKS) {
                (image_ink, None, true)
            } else if url.starts_with(links::CONTEXT_LINKS) {
                (image_ink, Some(type_::CHIP_SIZE.size), true)
            } else if url.starts_with(links::UNRESOLVED_CHIP_LINKS) {
                (text_ink, None, false)
            } else if links::parse_thread_link(url).is_some() {
                (thread_ink, None, true)
            } else if links::file_link_path(url).is_some() {
                (file_ink, None, true)
            } else {
                return None;
            };
            let resting = Span {
                color: Some(ink),
                weight: Some(500.0),
                size,
                underline: Some(Color::TRANSPARENT),
                ..Span::default()
            };
            let paint = if hover {
                LinkPaint::new().underline(ink)
            } else {
                LinkPaint::new()
            };
            Some((resting, paint))
        })
        .link_favicon(move |url| {
            if let Some(attachment) = links::image_chip_attachment(url) {
                let thumbnail = attachments.as_ref().and_then(|cache| {
                    let image = cache.image(&attachment)?;
                    thumbnails
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(&format!("attachment/{attachment}"), &image)
                });
                return Some(thumbnail.unwrap_or_else(|| image_glyph.pixels().clone()));
            }
            if url.starts_with(links::UNRESOLVED_CHIP_LINKS) {
                return Some(unresolved_glyph.pixels().clone());
            }
            if let Some(glyph) = file_chip_glyph(url, &file_glyphs) {
                return Some(glyph);
            }
            let link = links::parse_thread_link(url)?;
            let root = store
                .read(|state| {
                    let thread = state.thread_or_archived(&link.thread_id)?;
                    state
                        .project(thread.project_id.as_ref())
                        .map(|project| project.workspace_root.to_string())
                })
                .or_else(|| {
                    // A thread on another machine this client doesn't hold, such as a task this
                    // thread delegated there, wears the open thread's project favicon.
                    let elsewhere = link
                        .environment_id
                        .as_deref()
                        .is_some_and(|linked| !here.is_empty() && linked != here);
                    elsewhere.then(|| open_root.clone()).flatten()
                });
            let favicon = root.and_then(|root| favicons.as_ref()?.image(&root));
            Some(favicon.as_ref().unwrap_or(&glyph).pixels().clone())
        })
        .link_help(move |url| {
            if url.starts_with(links::UNRESOLVED_CHIP_LINKS) {
                return Some(links::UNRESOLVED_HELP.to_owned());
            }
            if let Some(link) = links::parse_thread_link(url) {
                return help_store.read(|state| {
                    state
                        .thread_or_archived(&link.thread_id)
                        .map(|thread| format!("Thread, {}", thread.title.trim()))
                });
            }
            links::file_link_path(url)
        })
        .on_link_tx(|app: &mut App, url: &str, tx: &mut Tx| open_link(app, url, tx))
}

/// The icons file chips draw ahead of their label (`PierreEntryIcon`): folder (an app bundle's
/// too), Rust, document.
fn file_glyphs(app: &App, palette: &Palette) -> [rune::Image; 3] {
    [
        links::FileIcon::Folder,
        links::FileIcon::Rust,
        links::FileIcon::Document,
    ]
    .map(|icon| {
        app.link_images.svg(
            icon.svg(palette.dark, palette.icon_muted).into_bytes(),
            14.0,
            crate::favicons::DECODE_SCALE,
        )
    })
}

/// A file chip link's icon from [`file_glyphs`], by what its path names.
fn file_chip_glyph(url: &str, glyphs: &[rune::Image; 3]) -> Option<rune::Pixels> {
    let path = links::split_file_position(&links::file_chip_target(url)?).path;
    let glyph = match links::FileIcon::of(&path, links::is_local_dir(&path)) {
        links::FileIcon::Folder | links::FileIcon::AppBundle => &glyphs[0],
        links::FileIcon::Rust => &glyphs[1],
        links::FileIcon::Document => &glyphs[2],
    };
    Some(glyph.pixels().clone())
}

/// A Lucide `icon` stroked in `ink`, for Rune to rasterize ahead of a chat link.
fn glyph_svg(icon: &rune::Icon, ink: Color) -> String {
    let body = icon.body.replace("currentColor", &ink.hex());
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">{body}</svg>"#)
}

/// A press on a chat link: a thread link opens the thread, a file link the file, and a web
/// link the browser. A context chip's links go nowhere.
fn open_link(app: &mut App, url: &str, tx: &mut Tx) {
    if url.starts_with(links::IMAGE_CHIP_LINKS)
        || url.starts_with(links::UNRESOLVED_CHIP_LINKS)
        || url.starts_with(links::CONTEXT_LINKS)
    {
        return;
    }
    if let Some(link) = links::parse_thread_link(url) {
        app.open_thread_link(&link);
    } else if let Some(path) = links::file_link_path(url) {
        app.open_file_link(&path, tx);
    } else {
        crate::view::pull_requests_panel::open_link::<App>(url.to_owned())(app, tx);
    }
}

/// The user's turn (`UserMessageRow`): right-aligned, the images it carried in their own rounded
/// shape above the bubble (`mediaAboveText`), then the `max-w-[80%] rounded-2xl bg-message p-3`
/// bubble its Markdown sizes, its top-right corner tightened under the media, and the footer the
/// pointer reveals: when it was sent, Copy, and the prompt's link. Images sent without words show
/// alone, without a bubble (`mediaOnly`).
fn user_turn(
    app: &App,
    id: &str,
    (body, images, at): (&str, &[MessageImage], Option<i64>),
    kit: &Kit,
    palette: &Palette,
) -> El {
    let lane = palette.tuning.chat_max_width_pt * 0.8;
    let media_only = !images.is_empty() && body.trim().is_empty();
    let mut turn = col()
        .key(format!("turn/{id}"))
        .w_full()
        .items_end()
        .gap(4.0)
        .hover_group();
    if !images.is_empty() {
        turn = turn.child(
            row()
                .key(format!("turn/{id}/media"))
                .max_w(lane)
                .justify_end()
                .child(message_media(app, id, images, !media_only, lane, palette)),
        );
    }
    if !media_only {
        let body = links::context_chip_markdown(body, images);
        let top_right = if images.is_empty() {
            MEDIA_RADIUS
        } else {
            MEDIA_TIGHT_RADIUS
        };
        turn = turn.child(
            col()
                .key(format!("turn/{id}/bubble"))
                .max_w(lane)
                .min_w(0.0)
                .padding(12.0)
                .corners([MEDIA_RADIUS, top_right, MEDIA_RADIUS, MEDIA_RADIUS])
                .fill(palette.message)
                .child(
                    chat_markdown(
                        app,
                        id,
                        &body,
                        false,
                        Voice::User,
                        palette.message_foreground,
                        kit,
                        palette,
                    )
                    .min_w(0.0),
                ),
        );
    }
    turn.child(user_meta(app, id, body, at, palette).max_w(lane).pr(4.0))
}

/// The user turn's footer (`messageActions`): when it was sent (`formatDayAwareTimestamp`), Copy,
/// and Copy prompt link while the prompt fits one, revealed under the pointer.
fn user_meta(app: &App, id: &str, body: &str, at: Option<i64>, palette: &Palette) -> El {
    let copy_button = |owner: String, key: String, label: &str, glyph_icon, text: String| {
        let copied = app.timeline_ui.copied_in(&owner).is_some();
        footer_action(
            key,
            if copied { "Copied" } else { label },
            if copied { &icons::CHECK } else { glyph_icon },
            if copied {
                palette.primary
            } else {
                palette.muted
            },
            palette,
        )
        .on_press_tx(move |app: &mut App, tx: &mut Tx| {
            tx.copy(text.clone());
            app.timeline_ui.mark_copied(&owner, 0, tx.clock());
            tx.wake_after(Duration::from_secs_f64(COPIED_FOR));
        })
    };
    let copy = (!body.trim().is_empty()).then(|| {
        copy_button(
            format!("{id}/message"),
            format!("turn/{id}/copy"),
            "Copy message",
            &COPY,
            body.to_owned(),
        )
    });
    let link = links::prompt_link(body).map(|link| {
        copy_button(
            format!("{id}/prompt-link"),
            format!("turn/{id}/link"),
            "Copy prompt link",
            &icons::LINK,
            link,
        )
    });
    motion::reveal(
        row()
            .key(format!("turn/{id}/meta"))
            .w_full()
            .justify_end()
            .gap(8.0)
            .center_y()
            .children(at.map(|at| {
                text(clock_label(at, app.now_ms, None))
                    .key(format!("turn/{id}/time"))
                    .font(palette.ui(type_::SMALL))
                    .color(palette.muted)
                    .font_features([(*b"tnum", 1)])
            }))
            .child(row().gap(2.0).center_y().children(copy).children(link)),
    )
}

/// `rounded-2xl`: the bubble's and the media's corners.
const MEDIA_RADIUS: f32 = 16.0;
/// `rounded-*-md`: the corners where the media meets the bubble.
const MEDIA_TIGHT_RADIUS: f32 = 6.0;
/// A lone image's height (`h-48`); it keeps its own shape, at least `min-w-24` wide.
const LONE_IMAGE_HEIGHT: f32 = 192.0;
/// The collage's width (`w-80`).
const COLLAGE_WIDTH: f32 = 320.0;
/// The collage's row height (`auto-rows-[6rem]`), doubled for two images (`12rem`).
const COLLAGE_ROW: f32 = 96.0;
/// The hairline between collage tiles (`gap-px`).
const COLLAGE_GAP: f32 = 1.0;

/// `MEDIA_EDGE_CLASS_NAME`'s inset ring and the collage's hairlines (`bg-black/9`,
/// `dark:bg-white/12`).
fn media_edge(palette: &Palette) -> Color {
    if palette.dark {
        Color::WHITE.alpha(0.12)
    } else {
        Color::BLACK.alpha(0.09)
    }
}

/// Each collage tile's `[x, y, w, h]` inside a collage `width` wide: two side by side twelve
/// rems tall; three as a tall first beside two stacked (`grid-cols-[3fr_2fr]`); more in pairs
/// six rems tall, an odd last one spanning both columns. One hairline parts every tile.
#[must_use]
pub fn collage_tiles(count: usize, width: f32) -> Vec<[f32; 4]> {
    let half = (width - COLLAGE_GAP) / 2.0;
    match count {
        0 | 1 => Vec::new(),
        2 => vec![
            [0.0, 0.0, half, 2.0 * COLLAGE_ROW],
            [half + COLLAGE_GAP, 0.0, half, 2.0 * COLLAGE_ROW],
        ],
        3 => {
            let lead = (width - COLLAGE_GAP) * 0.6;
            let side = width - COLLAGE_GAP - lead;
            let short = COLLAGE_ROW - COLLAGE_GAP / 2.0;
            vec![
                [0.0, 0.0, lead, 2.0 * COLLAGE_ROW],
                [lead + COLLAGE_GAP, 0.0, side, short],
                [lead + COLLAGE_GAP, short + COLLAGE_GAP, side, short],
            ]
        }
        _ => {
            let (mut tiles, mut y) = (Vec::with_capacity(count), 0.0);
            for index in 0..count {
                if index % 2 == 1 {
                    tiles.push([half + COLLAGE_GAP, y, half, COLLAGE_ROW]);
                    y += COLLAGE_ROW + COLLAGE_GAP;
                } else if index == count - 1 {
                    tiles.push([0.0, y, width, COLLAGE_ROW]);
                } else {
                    tiles.push([0.0, y, half, COLLAGE_ROW]);
                }
            }
            tiles
        }
    }
}

/// The images a prompt carried (`mediaBlock` standing on its own): a lone one at its own shape,
/// several in one rounded collage split by hairlines, each tile cropped to fill it; the bottom
/// right corner tightens when the bubble follows (`rounded-br-md`). An image that has not
/// decoded shows its name on the background (`bg-background/70`).
fn message_media(
    app: &App,
    id: &str,
    images: &[MessageImage],
    above_text: bool,
    lane: f32,
    palette: &Palette,
) -> El {
    let bottom_right = if above_text {
        MEDIA_TIGHT_RADIUS
    } else {
        MEDIA_RADIUS
    };
    let radii = [MEDIA_RADIUS, MEDIA_RADIUS, bottom_right, MEDIA_RADIUS];
    let decoded = |image: &MessageImage| {
        app.attachment_images
            .as_ref()
            .and_then(|cache| cache.image(&image.id))
    };
    let name = |image: &MessageImage| {
        text(image.name.clone())
            .font(palette.ui(TextStyle::new(11.0, 400.0).lh(16.0)))
            .color(palette.muted.alpha(palette.muted.a * 0.7))
            .align(Align::Center)
            .wrap_anywhere()
    };
    if let [image] = images {
        let shown = el()
            .key(format!("turn/{id}/image/{}", image.id))
            .role("img")
            .label(image.name.clone())
            .corners(radii)
            .clip_corners(radii)
            .border(1.0, media_edge(palette));
        return match decoded(image) {
            Some(decoded) => shown
                .h(LONE_IMAGE_HEIGHT)
                .min_w(96.0)
                .max_w(lane)
                .pixels_fit(decoded.pixels(), rune::SurfaceFit::Fit),
            None => shown
                .size(256.0_f32.min(lane), LONE_IMAGE_HEIGHT)
                .fill(palette.background.alpha(0.7))
                .center()
                .px(8.0)
                .child(name(image)),
        };
    }
    let width = COLLAGE_WIDTH.min(lane);
    let tiles = collage_tiles(images.len(), width);
    let height = tiles.iter().map(|[_, y, _, h]| y + h).fold(0.0, f32::max);
    let mut collage = el()
        .key(format!("turn/{id}/images"))
        .role("group")
        .label(format!("{} images", images.len()))
        .size(width, height)
        .fill(media_edge(palette))
        .corners(radii)
        .clip_corners(radii);
    for (image, [x, y, w, h]) in images.iter().zip(tiles) {
        let tile = el()
            .key(format!("turn/{id}/image/{}", image.id))
            .role("img")
            .label(image.name.clone())
            .absolute(x, y)
            .size(w, h)
            .fill(palette.background);
        collage = collage.child(match decoded(image) {
            Some(decoded) => tile.pixels_fit(decoded.pixels(), rune::SurfaceFit::Fill),
            None => tile.center().px(8.0).child(name(image)),
        });
    }
    collage.child(
        el().key(format!("turn/{id}/images/edge"))
            .a11y_hidden()
            .absolute(0.0, 0.0)
            .size(width, height)
            .corners(radii)
            .border(1.0, media_edge(palette)),
    )
}

/// `TurnFoldTimelineRow`: "Worked for …" over a finished turn's folded work, muted until the
/// pointer brightens it, with a chevron saying which way it opens.
fn worked_for(id: &str, label: &str, open: bool, palette: &Palette) -> El {
    let fold = id.to_owned();
    col()
        .key(format!("worked/{id}"))
        .w_full()
        .pt(4.0)
        .pb(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.hairline(0.6))
        .child(pointer(
            row()
                .key(format!("worked/{id}/toggle"))
                .role("button")
                .label(label.to_owned())
                .expanded(open)
                .px(4.0)
                .gap(4.0)
                .center_y()
                .radius(6.0)
                .hover_group()
                .on_press_tx(fold_toggle(fold, format!("worked/{id}/toggle")))
                .child(
                    text(label.to_owned())
                        .font(palette.ui(PROSE))
                        .color(palette.muted)
                        .group_color(palette.foreground),
                )
                .child(
                    glyph(&icons::CHEVRON_RIGHT, 14.0, palette.muted)
                        .group_color(palette.foreground)
                        .key(format!("worked/{id}/chevron"))
                        .rotate(if open { FRAC_PI_2 } else { 0.0 })
                        .rotate_motion(FOLD),
                ),
        ))
}

/// A disclosure's press: opens or shuts `id` on [`FOLD`], holding its `header` where it shows
/// so the body opens below it rather than pushing it up a stuck-to-bottom timeline.
fn fold_toggle(id: String, header: String) -> impl Fn(&mut App, &mut Tx) + 'static {
    move |app: &mut App, tx: &mut Tx| {
        tx.motion_curve(FOLD);
        tx.keep_on_screen(header.clone());
        app.timeline_ui.toggle(&id);
    }
}

/// A disclosure's body: wiped open from its top edge and faded in on [`FOLD`], and folded
/// back the same way, its room closing as it goes.
fn fold_body(body: El) -> El {
    body.transition(
        Transition::reveal(Edge::Top)
            .combined(Transition::opacity())
            .hold_layout(),
    )
    .transition_motion(FOLD, FOLD)
}

/// A reply (`AssistantTimelineRow`); `meta` puts the turn's footer under it, shown while the
/// pointer is over the reply as on the web (`group-hover/assistant`).
fn assistant_turn(
    app: &App,
    id: &str,
    body: &str,
    (streaming, at, meta, source): (bool, Option<i64>, bool, Option<&ReplySource>),
    kit: &Kit,
    palette: &Palette,
) -> El {
    let reply = if body.is_empty() {
        text(if streaming { "Thinking…" } else { "" })
            .font(palette.ui(type_::BODY))
            .color(palette.muted)
    } else {
        chat_markdown(
            app,
            id,
            body,
            streaming,
            Voice::Reply,
            palette.foreground.alpha(0.9),
            kit,
            palette,
        )
    };
    let turn = col()
        .key(format!("turn/{id}"))
        .w_full()
        .hover_group()
        .child(reply);
    if !meta || streaming || body.trim().is_empty() {
        return turn;
    }
    turn.child(motion::reveal(
        reply_meta(app, id, body, (at, source), palette).mt(6.0),
    ))
}

/// A reply footer's button (`Button size="xs"` around a `size-3` glyph): 24 points tall, its
/// 7-point inline padding less the glyph's 2-point bleed each side, so 22 wide; the glyph in
/// `ink` brightens to the foreground on the accent under the pointer.
fn footer_action(
    key: String,
    label: &str,
    glyph_icon: &'static rune::Icon,
    ink: Color,
    palette: &Palette,
) -> El {
    pointer(
        el().key(key)
            .role("button")
            .label(label.to_owned())
            .help(label.to_owned())
            .size(22.0, 24.0)
            .radius(metrics::CONTROL_RADIUS)
            .center()
            .hover_group()
            .press_scale(0.97)
            .hover_fill(palette.accent)
            .press_fill(palette.accent)
            .child(glyph(glyph_icon, 12.0, ink).group_color(palette.foreground)),
    )
}

/// `AssistantMessageMeta` under a turn's final reply: Copy, Fork when the reply completed in a
/// run (`canForkProjectedAssistantItem`), Reply, then when it last changed.
fn reply_meta(
    app: &App,
    id: &str,
    body: &str,
    (at, source): (Option<i64>, Option<&ReplySource>),
    palette: &Palette,
) -> El {
    let owner = format!("{id}/message");
    let copied = app.timeline_ui.copied_in(&owner).is_some();
    let copy_text = body.to_owned();
    let copy = footer_action(
        format!("turn/{id}/copy"),
        if copied { "Copied" } else { "Copy message" },
        if copied { &icons::CHECK } else { &COPY },
        if copied {
            palette.primary
        } else {
            palette.muted
        },
        palette,
    )
    .on_press_tx(move |app: &mut App, tx: &mut Tx| {
        tx.copy(copy_text.clone());
        app.timeline_ui.mark_copied(&owner, 0, tx.clock());
        tx.wake_after(Duration::from_secs_f64(COPIED_FOR));
    });
    let fork = source
        .filter(|source| source.completed && source.run_id.is_some())
        .map(|source| {
            let source = source.clone();
            footer_action(
                format!("turn/{id}/fork"),
                "Fork from this response",
                &icons::GIT_FORK,
                palette.muted,
                palette,
            )
            .on_press(move |app: &mut App| app.fork_reply(&source))
        });
    let reply = source.filter(|_| !body.trim().is_empty()).map(|source| {
        let (source, item_id, body) = (source.clone(), id.to_owned(), body.to_owned());
        footer_action(
            format!("turn/{id}/reply"),
            "Reply to this response",
            &icons::REPLY,
            palette.muted,
            palette,
        )
        .on_press(move |app: &mut App| app.reply_to_response(&source, &item_id, &body))
    });
    row()
        .key(format!("turn/{id}/meta"))
        .gap(8.0)
        .center_y()
        .child(copy)
        .children(fork)
        .children(reply)
        .children(at.map(|at| {
            text(clock_label(at, app.now_ms, None))
                .key(format!("turn/{id}/time"))
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
        }))
}

/// `formatDayAwareTimestamp` on a 12-hour clock: `6:02 PM` today, `yesterday at 6:02 PM`, then
/// `12/3 6:02 PM` (`12/3/2025 …` in another year). `offset` pins the zone (seconds east of UTC)
/// for tests; `None` reads the OS time zone.
pub fn clock_label(at_ms: i64, now_ms: i64, offset: Option<i32>) -> String {
    let local = |ms: i64| match offset {
        Some(offset) => rune::time::LocalTime::at_offset(ms, offset),
        None => rune::time::LocalTime::at(ms),
    };
    let (at, now) = (local(at_ms), local(now_ms));
    let hour = match at.hour % 12 {
        0 => 12,
        hour => hour,
    };
    let time = format!(
        "{hour}:{:02} {}",
        at.minute,
        if at.hour < 12 { "AM" } else { "PM" }
    );
    let day = |time: &rune::time::LocalTime| (time.year, time.month, time.day);
    let yesterday = local(now_ms - 86_400_000);
    if day(&at) >= day(&now) {
        time
    } else if day(&at) == day(&yesterday) {
        format!("yesterday at {time}")
    } else if at.year == now.year {
        format!("{}/{} {time}", at.month, at.day)
    } else {
        format!("{}/{}/{} {time}", at.month, at.day, at.year)
    }
}

/// `formatWorkingTimerNow`: whole seconds under a minute, then the duration's own words.
fn working_timer(elapsed_ms: i64) -> String {
    let seconds = elapsed_ms.max(0) / 1_000;
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        duration_label(seconds * 1_000)
    }
}

/// `WorkingTimelineRow` at the head of the running turn: "Working for 7s", ticking, on the
/// "Worked for …" row's hairline (`border-b border-border/60 pb-2 pt-1`).
fn working_row(since: Option<i64>, now_ms: i64, palette: &Palette) -> El {
    let label = since.map_or_else(
        || "Working...".to_owned(),
        |since| format!("Working for {}", working_timer(now_ms - since)),
    );
    col()
        .key("timeline/working")
        .w_full()
        .pt(4.0)
        .pb(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.hairline(0.6))
        .child(
            row().h(24.0).px(4.0).center_y().child(
                text(label)
                    .key("timeline/working/label")
                    .role("status")
                    .font(palette.ui(PROSE))
                    .color(palette.muted)
                    .font_features([(*b"tnum", 1)]),
            ),
        )
}

/// `AgentElapsed`'s `formatElapsedSeconds`: `42s`, `3m 07s`, then `1h 05m`.
fn agent_elapsed(elapsed_ms: i64) -> String {
    let seconds = elapsed_ms.max(0) / 1_000;
    let minutes = seconds / 60;
    if minutes == 0 {
        return format!("{seconds}s");
    }
    let hours = minutes / 60;
    if hours == 0 {
        return format!("{minutes}m {:02}s", seconds % 60);
    }
    format!("{hours}h {:02}m", minutes % 60)
}

/// `STATUS_VISUALS`' dot.
fn subagent_dot(state: SubagentState, palette: &Palette) -> Color {
    match state {
        SubagentState::Queued | SubagentState::Running | SubagentState::Waiting => palette.info,
        SubagentState::Idle => palette.muted.alpha(0.5),
        SubagentState::Completed => palette.success,
        SubagentState::Failed => palette.destructive,
        SubagentState::Stopped => palette.muted.alpha(0.6),
    }
}

/// A subagent's status dot (`STATUS_VISUALS`): `size` points in its state's colour, ringed in
/// the surface it sits on, pulsing while the agent works.
pub fn subagent_status_dot(
    key: String,
    state: SubagentState,
    size: f32,
    ring: Color,
    palette: &Palette,
) -> El {
    let dot = el()
        .key(key)
        .size(size, size)
        .radius(size / 2.0)
        .fill(subagent_dot(state, palette))
        .border(2.0, ring);
    if state.active() {
        motion::status_pulse(dot)
    } else {
        dot
    }
}

/// `SubagentAvatar`: a 24-point muted disc holding the agent's provider mark (Lucide `bot`
/// without one), its status dot on the bottom right edge.
fn subagent_avatar(app: &App, card: &SubagentCard, palette: &Palette) -> El {
    let id = &card.id;
    let mark = crate::provider_icons::agent_mark(
        &app.vm.settings.providers,
        (&card.driver, &card.provider_instance_id),
        14.0,
        palette,
    )
    .unwrap_or_else(|| glyph(&icons::BOT, 14.0, palette.muted))
    .key(format!("turn/{id}/mark"));
    el().key(format!("turn/{id}/avatar"))
        .size(24.0, 24.0)
        .radius(12.0)
        .center()
        .fill(palette.surface_muted)
        .border(1.0, palette.hairline(0.7))
        .child(mark)
        .child(
            subagent_status_dot(
                format!("turn/{id}/dot"),
                card.state,
                8.0,
                palette.background,
                palette,
            )
            .pin(None, None, Some(-1.0), Some(-1.0)),
        )
}

/// `SubagentTimelineLink`: the agent's avatar (its provider's mark, or Lucide `bot`) with its
/// status dot, its title and `on <environment>` for a task in a linked environment, over its
/// result or progress; the status, how long it ran, and a chevron when its thread opens.
fn subagent_row(app: &App, card: &SubagentCard, palette: &Palette) -> El {
    let id = &card.id;
    let failed = card.state == SubagentState::Failed;
    let tone = if failed {
        palette.destructive
    } else {
        palette.muted
    };
    let detail = card.detail.clone();
    let title = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(card.title.clone())
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(palette.foreground)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .children(card.remote.as_ref().map(|remote| {
            text(format!("on {}", remote.label))
                .key(format!("turn/{id}/environment"))
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
        }));
    let lines = col().grow(1.0).min_w(0.0).child(title).child(
        text(
            detail
                .clone()
                .unwrap_or_else(|| card.state.label().to_owned()),
        )
        .font(palette.ui(TextStyle::new(11.0, 400.0).lh(17.875)))
        .color(tone)
        .truncate()
        .w_full(),
    );
    let local = card.child_thread_id.clone().filter(|child| {
        app.store
            .read(|state| state.thread_or_archived(child).is_some())
    });
    let open = local
        .map(|thread_id| links::ThreadLink {
            environment_id: None,
            thread_id,
        })
        .or_else(|| {
            card.remote.as_ref().map(|remote| links::ThreadLink {
                environment_id: Some(remote.environment_id.clone()),
                thread_id: remote.thread_id.clone(),
            })
        });
    let mut line = row()
        .key(format!("turn/{id}"))
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(6.0)
        .gap(10.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .child(subagent_avatar(app, card, palette))
        .child(lines);
    if detail.is_some() && card.state != SubagentState::Completed {
        line = line.child(
            text(card.state.label())
                .font(palette.ui(type_::SMALL))
                .color(tone)
                .shrink(),
        );
    }
    line = line.children(card.elapsed_ms(app.now_ms).map(|elapsed| {
        text(agent_elapsed(elapsed))
            .key(format!("turn/{id}/elapsed"))
            .font(palette.ui(type_::SMALL))
            .color(palette.muted)
            .font_features([(*b"tnum", 1)])
    }));
    let Some(target) = open else {
        return line.label(card.state.label());
    };
    line = line.child(
        glyph(
            &icons::CHEVRON_RIGHT,
            14.0,
            palette.muted.alpha(palette.muted.a * 0.6),
        )
        .key(format!("turn/{id}/chevron"))
        .group_color(palette.foreground),
    );
    pointer(
        line.role("button")
            .label(format!("Open {}", card.title))
            .help(card.state.label().to_owned())
            .hover_group()
            .hover_fill(palette.accent.alpha(palette.accent.a * 0.2))
            .on_press(move |app: &mut App| app.open_thread_link(&target)),
    )
}

/// `AppSpec::poll`'s part while the open thread works or a subagent of it runs: moves the clock
/// the "Working for" and elapsed labels read once a second, and the sidebar's durations when
/// theirs change. True when the view should redraw.
pub fn tick_clock(app: &mut App, tx: &mut Tx) -> bool {
    let live = app.background_stopping()
        || app.vm.conversation.as_ref().is_some_and(|conversation| {
            (conversation.working && conversation.working_since.is_some())
                || conversation
                    .background_work
                    .as_ref()
                    .is_some_and(|work| work.started_at.is_some())
                || conversation.entries.iter().rev().any(|entry| {
                    matches!(entry, TimelineEntry::Subagent(card)
                    if card.state.active() && card.started_at.is_some())
                })
        });
    // The sidebar's Working and Waiting durations wake the window only when a label they show
    // changes: each second in a status's first minute, each minute after.
    let rows_due = crate::view::sidebar::next_duration_change(&app.vm.sidebar, app.now_ms);
    if !live && rows_due.is_none() {
        return false;
    }
    let now = crate::app::now_ms();
    let next_second = now + 1_000 - now.rem_euclid(1_000);
    let wake = if live {
        next_second
    } else {
        crate::view::sidebar::next_duration_change(&app.vm.sidebar, now).unwrap_or(next_second)
    };
    tx.wake_after(Duration::from_millis(
        u64::try_from(wake - now).unwrap_or(1_000).max(1),
    ));
    let changed = if live {
        now.div_euclid(1_000) != app.now_ms.div_euclid(1_000)
    } else {
        rows_due.is_some_and(|due| due <= now)
    };
    if !changed {
        return false;
    }
    app.now_ms = now;
    true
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

/// The row's trailing `ChevronRightIcon`: 12 points at 70%, turning a quarter while open.
fn disclosure(key: String, open: bool, palette: &Palette) -> El {
    el().size(16.0, 16.0).center().child(
        glyph(
            &icons::CHEVRON_RIGHT,
            12.0,
            palette.icon_muted.alpha(palette.icon_muted.a * 0.7),
        )
        .group_color(palette.muted)
        .key(key)
        .rotate(if open { FRAC_PI_2 } else { 0.0 })
        .rotate_motion(FOLD),
    )
}

/// A work line that opens its details (`WorkLogRow`'s toggle): the pointing hand, a quiet wash
/// and a brighter label under the pointer, and `id`'s open state flipped on a press.
fn toggle_line(
    line: El,
    key: String,
    label: String,
    id: &str,
    open: bool,
    palette: &Palette,
) -> El {
    pointer(
        line.key(key.clone())
            .role("button")
            .label(label)
            .expanded(open)
            .radius(6.0)
            .hover_group()
            .hover_fill(palette.wash(0.04))
            .on_press_tx(fold_toggle(id.to_owned(), key)),
    )
}

/// A thought's collapsed label (`sliceThoughtPreviewSource`): its first line without the
/// Markdown marks around it, or "Thought" when it says nothing.
#[must_use]
pub fn thought_preview(body: &str) -> String {
    let line = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let line = line.trim_start_matches('#').trim_start();
    let line = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .unwrap_or(line);
    let preview = line.replace("**", "").replace("__", "").replace('`', "");
    let preview = preview.trim();
    if preview.is_empty() {
        "Thought".to_owned()
    } else {
        preview.to_owned()
    }
}

/// The running turn's thought (`LiveWorkEntryTimelineRow`'s thought line): the brain glyph at
/// the top of its first sentence or heading (`liveThoughtLine`), wrapped over at most four lines
/// (`line-clamp-4`) with no chevron. A press opens the whole thought.
fn live_thought(id: &str, body: &str, palette: &Palette) -> El {
    let line = live_thought_line(body);
    let words = if line.is_empty() {
        "Thinking".to_owned()
    } else {
        line
    };
    let row_el = row()
        .w_full()
        .min_h(24.0)
        .px(2.0)
        .gap(6.0)
        .items_start()
        .child(
            el().size(24.0, 24.0)
                .center()
                .child(glyph(&icons::BRAIN, 16.0, palette.icon_muted)),
        )
        .child(
            text(words.clone())
                .key(format!("turn/{id}/thought-line"))
                .font(palette.ui(PROSE))
                .color(palette.secondary)
                .group_color(palette.foreground)
                .max_lines(4)
                .grow(1.0)
                .min_w(0.0)
                .pt(1.0),
        );
    col().key(format!("turn/{id}")).w_full().child(toggle_line(
        row_el,
        format!("turn/{id}/row"),
        words,
        id,
        false,
        palette,
    ))
}

/// A reasoning item: its first line under the brain glyph, opening onto the whole thought
/// (`ReasoningTraceContent`), headed "Thinking" while open and still `active`, then "Thought".
/// In the running turn (`running`) a closed thought wraps instead ([`live_thought`]).
fn reasoning(
    app: &App,
    id: &str,
    (body, active, running): (&str, bool, bool),
    kit: &Kit,
    palette: &Palette,
) -> El {
    let has_detail = !body.trim().is_empty();
    let open = has_detail && app.timeline_ui.is_expanded(id);
    if running && has_detail && !open {
        return live_thought(id, body, palette);
    }
    let headline = if open {
        if active { "Thinking" } else { "Thought" }.to_owned()
    } else {
        thought_preview(body)
    };
    let mut line = work_line(
        &icons::BRAIN,
        palette.icon_muted,
        text(headline.clone())
            .font(palette.ui(type_::BODY))
            .color(palette.secondary)
            .group_color(palette.foreground)
            .truncate(),
    );
    let mut item = col().key(format!("turn/{id}")).w_full();
    if !has_detail {
        return item.child(line);
    }
    line = line.child(disclosure(format!("turn/{id}/chevron"), open, palette));
    item = item.child(toggle_line(
        line,
        format!("turn/{id}/row"),
        headline,
        id,
        open,
        palette,
    ));
    if open {
        item = item.child(fold_body(
            col()
                .key(format!("turn/{id}/thought"))
                .w_full()
                .max_h(384.0)
                .scroll(ScrollSpec::default())
                .child(col().w_full().pl(28.0).pr(2.0).py(4.0).child(chat_markdown(
                    app,
                    id,
                    body,
                    false,
                    Voice::Thought,
                    palette.foreground,
                    kit,
                    palette,
                ))),
        ));
    }
    item
}

/// `WorkEntryIcon`: the Lucide glyph (or T3's own mark) each work row's icon names.
fn work_glyph(icon: WorkIcon) -> &'static rune::Icon {
    match icon {
        WorkIcon::Bot => &icons::BOT,
        WorkIcon::Brain => &icons::BRAIN,
        WorkIcon::Browser => &icons::BROWSER_APP,
        WorkIcon::CircleAlert => &icons::CIRCLE_ALERT,
        WorkIcon::Code => &icons::CODE_XML,
        WorkIcon::Device => &icons::SMARTPHONE,
        WorkIcon::Eye => &icons::EYE,
        WorkIcon::Globe => &icons::GLOBE,
        WorkIcon::Hammer => &icons::HAMMER,
        WorkIcon::ListTodo => &icons::LIST_TODO,
        WorkIcon::MessageCircle => &icons::MESSAGE_CIRCLE,
        WorkIcon::PullRequest => &icons::GIT_PULL_REQUEST_ARROW,
        WorkIcon::Search => &icons::SEARCH,
        WorkIcon::SquarePen => &icons::SQUARE_PEN,
        WorkIcon::T3Code => &icons::T3_WORDMARK,
        WorkIcon::Terminal => &icons::TERMINAL,
        WorkIcon::Wrench => &icons::WRENCH,
        WorkIcon::Zap => &icons::ZAP,
    }
}

/// `InlineButton`: a medium-weight text action, underlined under the pointer, at 64% while
/// disabled.
fn inline_button(
    key: String,
    words: &str,
    ink: Color,
    enabled: bool,
    font: TextStyle,
    palette: &Palette,
) -> El {
    let control = col()
        .key(key)
        .role("button")
        .label(words.to_owned())
        .child(text(words.to_owned()).font(palette.ui(font)).color(ink))
        // `hover:underline underline-offset-2`.
        .child(
            el().h(1.0)
                .w_full()
                .mt(-2.0)
                .fill(if enabled { palette.foreground } else { ink })
                .group_opacity(0.0, if enabled { 1.0 } else { 0.0 }),
        );
    if enabled {
        crate::view::control_feel(pointer(control.hover_group()))
    } else {
        control
            .disabled(true)
            .opacity(0.64)
            .cursor(Cursor::NotAllowed)
    }
}

/// A work row as Nightly's `WorkEntryLogRow` draws it: the item's muted glyph, its words
/// (`Ran ssh`, `Read t3code/src/app.ts`, `Watching PR #3625`), the line counts and a status
/// mark. One with a command, diff or output starts closed; a press opens it onto the whole
/// command, then the rest, indented under the label.
fn tool_card(app: &App, card: &ToolCard, palette: &Palette) -> El {
    let has_detail = card.diff.is_some() || !card.output.is_empty() || card.command.is_some();
    let open = has_detail && app.timeline_ui.is_expanded(&card.id);
    let failed = card.state == ToolState::Failed;
    let icon_ink = if failed {
        palette.error.alpha(0.7)
    } else {
        palette.icon_muted
    };
    let mut label = row().gap(6.0).center_y().child(
        text(card.label.clone())
            .key(format!("tool/{}/label", card.id))
            .font(palette.ui(type_::BODY))
            .color(palette.secondary)
            .group_color(palette.foreground)
            .truncate()
            .shrink(),
    );
    label = label.child(el().grow(1.0));
    if let (Some(additions), Some(deletions)) = (card.additions, card.deletions) {
        label = label
            .child(
                text(format!("+{additions}"))
                    .font(palette.ui(type_::MONO_SMALL))
                    .color(palette.addition),
            )
            .child(
                text(format!("-{deletions}"))
                    .font(palette.ui(type_::MONO_SMALL))
                    .color(palette.deletion),
            );
    }
    if let Some(child) = card.child_thread_id.clone().filter(|child| {
        app.store
            .read(|state| state.thread_or_archived(child).is_some())
    }) {
        label = label.child(
            inline_button(
                format!("tool/{}/open", card.id),
                "Open subagent",
                palette.foreground,
                true,
                type_::BODY_MEDIUM,
                palette,
            )
            .on_press(move |app: &mut App| app.select_thread(&child)),
        );
    }
    label = match card.state {
        ToolState::Running => label.child(motion::spin(
            glyph(&icons::LOADER, 13.0, palette.info).key(format!("tool/{}/spinner", card.id)),
        )),
        ToolState::Failed if card.kind == ToolKind::Notification => label,
        ToolState::Failed => {
            let code = card
                .exit_code
                .map_or_else(|| "Failed".to_owned(), |code| format!("exit {code}"));
            label
                .child(
                    text(code)
                        .font(palette.ui(type_::SMALL))
                        .color(palette.error),
                )
                .child(glyph(&icons::CIRCLE_X, 13.0, palette.error.alpha(0.7)))
        }
        ToolState::Done => label,
    };
    let mut line = work_line(work_glyph(card.icon), icon_ink, label);
    let mut card_el = col().key(format!("tool/{}", card.id)).w_full();
    if !has_detail {
        return card_el.child(line);
    }
    line = line.child(disclosure(
        format!("tool/{}/chevron", card.id),
        open,
        palette,
    ));
    card_el = card_el.child(toggle_line(
        line,
        format!("tool/{}/row", card.id),
        if failed {
            format!("{}, tool call failed", card.label)
        } else {
            card.label.clone()
        },
        &card.id,
        open,
        palette,
    ));
    if open {
        card_el = card_el.child(fold_body(
            col()
                .key(format!("tool/{}/details", card.id))
                .w_full()
                .children(tool_details(card, palette)),
        ));
    }
    card_el
}

/// An open tool call's details: its diff (`compact-panel`), then its output in a scrolling
/// monospace panel indented under the label.
fn tool_details(card: &ToolCard, palette: &Palette) -> Vec<El> {
    let mut details = Vec::new();
    if let Some(command) = &card.command {
        details.push(
            el().key(format!("tool/{}/command-block", card.id))
                .w_full()
                .pl(28.0)
                .pr(2.0)
                .pt(2.0)
                .pb(4.0)
                .child(
                    text(command.clone())
                        .font(palette.code(TOOL_OUTPUT))
                        .color(palette.foreground.alpha(0.85))
                        .wrap_anywhere()
                        .selectable(true)
                        .cursor(Cursor::Text)
                        .w_full(),
                ),
        );
    }
    if let Some(diff) = &card.diff {
        let path = card.path.as_deref();
        details.push(el().w_full().pl(4.0).pt(2.0).pb(6.0).child(diff_block(
            &format!("tool/{}/diff", card.id),
            &card_diff(diff),
            path,
            palette,
        )));
    }
    if !card.output.is_empty() {
        let mut lines = col().w_full().pl(28.0).pr(2.0).py(4.0);
        for line in &card.output {
            lines = lines.child(
                text(if line.is_empty() {
                    " ".to_owned()
                } else {
                    line.clone()
                })
                .font(palette.code(TOOL_OUTPUT))
                .color(palette.secondary)
                .wrap()
                .selectable(true)
                .cursor(Cursor::Text),
            );
        }
        details.push(
            col()
                .key(format!("tool/{}/output", card.id))
                .w_full()
                .max_h(256.0)
                .scroll(ScrollSpec::default())
                .child(lines),
        );
    }
    details
}

/// `HTML_RENDER_TOOL_NAME`.
const HTML_RENDER_TOOL: &str = "html_render";

/// The MCP server names T3 Code's own tools come under (`resolveT3McpToolId`).
const T3_MCP_SERVERS: [&str; 5] = [
    "t3-code",
    "t3_code",
    "t3code",
    "t3-code-direct",
    "t3_code_direct",
];

/// `HTML_RENDER_MIN_HEIGHT`..=`HTML_RENDER_MAX_HEIGHT`: a page frame's height bounds.
const HTML_RENDER_HEIGHTS: RangeInclusive<f32> = 80.0..=2000.0;

/// `HTML_RENDER_COLUMN_WIDTH`: the column width the agent measured its page at.
const HTML_RENDER_COLUMN_WIDTH: f32 = 728.0;

/// The page an `html_render` call published (`HtmlRenderReference` in
/// `packages/shared/src/htmlRender.ts`): its attachment, title, the agent's height and the
/// heights it measured at each width, narrowest first.
#[derive(Debug, Clone, PartialEq)]
pub struct HtmlRenderItem {
    /// The `text/html` attachment the page is served from.
    pub attachment_id: String,
    /// The page's title, trimmed to 200 characters (`HTML` when blank).
    pub title: String,
    /// The agent's height for the page, held to [`HTML_RENDER_HEIGHTS`].
    pub height: f32,
    /// `(width, height)` measurements, sorted by width.
    pub heights: Vec<(u16, f32)>,
}

impl HtmlRenderItem {
    /// `htmlRenderFrameHeight` before the live page reports its own: the measurement at
    /// `width` (the taller neighbour between two), capped at the agent's height when the
    /// column-width measurement overshoots it.
    #[must_use]
    pub fn frame_height(&self, width: f32) -> f32 {
        let clamp = |height: f32| {
            height
                .round()
                .clamp(*HTML_RENDER_HEIGHTS.start(), *HTML_RENDER_HEIGHTS.end())
        };
        let measured = |at: f32| {
            let above = self.heights.iter().position(|&(w, _)| f32::from(w) >= at);
            let Some(above) = above else {
                return self.heights.last().map_or(self.height, |&(_, h)| h);
            };
            let low = if f32::from(self.heights[above].0) > at {
                above.saturating_sub(1)
            } else {
                above
            };
            self.heights[low].1.max(self.heights[above].1)
        };
        if self.heights.is_empty() {
            return clamp(self.height);
        }
        let cap = if measured(HTML_RENDER_COLUMN_WIDTH) > self.height {
            self.height
        } else {
            *HTML_RENDER_HEIGHTS.end()
        };
        clamp(cap.min(measured(width)))
    }
}

/// Whether `name` is T3 Code's `html_render` tool, bare or under one of its MCP servers
/// (`mcp__t3-code__html_render`, `t3-code.html_render`).
fn is_html_render_tool(name: &str) -> bool {
    let name = name.trim();
    if name == HTML_RENDER_TOOL {
        return true;
    }
    if let Some((server, tool)) = name
        .strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
    {
        return tool == HTML_RENDER_TOOL
            && T3_MCP_SERVERS.contains(&server.to_ascii_lowercase().as_str());
    }
    T3_MCP_SERVERS.iter().any(|server| {
        name.get(..server.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(server))
            && name[server.len()..]
                .strip_prefix(['.', ':', '/'])
                .is_some_and(|tool| tool == HTML_RENDER_TOOL)
    })
}

/// `readHtmlRenderReference`: a well-formed reference, its title and heights held in bounds.
fn read_html_render(value: &Value) -> Option<HtmlRenderItem> {
    let number = |value: &Value| {
        serde_json::from_value::<f32>(value.clone())
            .ok()
            .filter(|n| n.is_finite())
    };
    let attachment_id = value.get("attachmentId")?.as_str()?;
    let height = number(value.get("height")?)?;
    if attachment_id.is_empty() || attachment_id.len() > 256 {
        return None;
    }
    let title: String = value
        .get("title")?
        .as_str()?
        .trim()
        .chars()
        .take(200)
        .collect();
    let clamp = |h: f32| {
        h.round()
            .clamp(*HTML_RENDER_HEIGHTS.start(), *HTML_RENDER_HEIGHTS.end())
    };
    let measured = value
        .get("heights")
        .and_then(Value::as_array)
        .filter(|entries| (1..=24).contains(&entries.len()))
        .and_then(|entries| {
            entries
                .iter()
                .map(|entry| match entry.as_array()?.as_slice() {
                    [width, height] => {
                        let width = u16::try_from(width.as_u64()?).ok()?;
                        (1..=10_000)
                            .contains(&width)
                            .then(|| Some((width, clamp(number(height)?))))
                            .flatten()
                    }
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
        });
    let mut heights = measured.unwrap_or_default();
    heights.sort_by_key(|&(width, _)| width);
    Some(HtmlRenderItem {
        attachment_id: attachment_id.to_owned(),
        title: if title.is_empty() {
            "HTML".to_owned()
        } else {
            title
        },
        height: clamp(height),
        heights,
    })
}

/// The page a tool's `output` publishes: an `htmlRender` reference on the output itself, on
/// its `structuredContent`, or in a text block's JSON. A failed call publishes none.
fn html_render_output(output: &Value) -> Option<HtmlRenderItem> {
    let parsed;
    let output = match output {
        Value::String(text) => {
            parsed = serde_json::from_str::<Value>(text).ok()?;
            &parsed
        }
        other => other,
    };
    if output.get("isError") == Some(&Value::Bool(true)) {
        return None;
    }
    let texts = output
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .filter_map(|text| serde_json::from_str::<Value>(text).ok());
    std::iter::once(output.clone())
        .chain(output.get("structuredContent").cloned())
        .chain(texts)
        .find_map(|candidate| candidate.get("htmlRender").and_then(read_html_render))
}

/// The page an `html_render` call named `tool_name` published in `output`; none for any other
/// tool.
#[must_use]
pub fn html_render_item(tool_name: &str, output: &Value) -> Option<HtmlRenderItem> {
    is_html_render_tool(tool_name)
        .then(|| html_render_output(output))
        .flatten()
}

/// The page a finished T3 tool card carries. The view model keeps a call's output, not its
/// tool name, but only `html_render` answers with an `htmlRender` reference.
fn card_html_render(card: &ToolCard) -> Option<HtmlRenderItem> {
    if card.kind != ToolKind::Tool
        || card.state != ToolState::Done
        || card.icon != WorkIcon::T3Code
        || !card.output.iter().any(|line| line.contains("htmlRender"))
    {
        return None;
    }
    html_render_output(&Value::String(card.output.join("\n"))).or_else(|| {
        card.output
            .iter()
            .find_map(|line| html_render_output(&Value::String(line.clone())))
    })
}

/// `HtmlRenderFrame`'s slot: a box as tall as the page will be at `width`, titled, with the
/// full-screen control where the live page puts it. The live page lands here.
#[must_use]
pub fn render_html_card(item: &HtmlRenderItem, width: f32, palette: &Palette) -> El {
    let key = format!("html-render/{}", item.attachment_id);
    let expand = el()
        .key(format!("{key}/expand"))
        .role("button")
        .label("Open full screen")
        .size(24.0, 24.0)
        .radius(metrics::RADIUS_MD)
        .center()
        .fill(palette.background.alpha(0.8))
        .backdrop_blur(12.0)
        .border(1.0, palette.hairline(0.6))
        .group_opacity(0.0, 1.0)
        .child(glyph(&icons::MAXIMIZE_2, 14.0, palette.muted));
    col()
        .key(key)
        .role("figure")
        .label(item.title.clone())
        .w_full()
        .h(item.frame_height(width))
        .radius(metrics::RADIUS_LG)
        .fill(palette.card)
        .border(1.0, palette.hairline(0.6))
        .clip_rounded(metrics::RADIUS_LG)
        .hover_group()
        .center()
        .px(24.0)
        .gap(8.0)
        .child(glyph(&icons::CODE_XML, 20.0, palette.icon_muted))
        .child(
            text(item.title.clone())
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .truncate()
                .shrink(),
        )
        .child(expand.pin(None, Some(8.0), Some(8.0), None))
}

fn notice(id: &str, body: &str, tone: Tone, palette: &Palette) -> El {
    let (glyph_icon, icon_ink, ink, font) = match tone {
        Tone::Info => (
            &icons::INFO,
            palette.icon_muted,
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
        text(body.to_owned())
            .font(palette.ui(font))
            .color(ink)
            .wrap(),
    )
    .key(format!("notice/{id}"))
}

/// A request's card: the neutral `--card` surface in a hairline that firms to `--input` and
/// lifts while it waits on the user.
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
        card = card.shadow(1.0, 2.0, palette.foreground.alpha(0.05));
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
                    .font(palette.ui(type_::BODY_MEDIUM))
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
    let mark = glyph(glyph_icon, 13.0, color);
    let sending = matches!(state, RequestState::Pending { can_respond: true }) && responding;
    row()
        .gap(6.0)
        .center_y()
        .child(if sending { motion::spin(mark) } else { mark })
        .child(
            text(words)
                .font(palette.ui(type_::SMALL_MEDIUM))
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

/// `ComposerPendingApprovalActions`: Accept in the theme's action colour, every other answer
/// outlined.
fn approval_look(decision: ApprovalDecision) -> ButtonLook {
    match decision {
        ApprovalDecision::Accept => ButtonLook::Primary,
        ApprovalDecision::Decline
        | ApprovalDecision::Cancel
        | ApprovalDecision::AcceptForSession
        | ApprovalDecision::AcceptAlways => ButtonLook::Outline,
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
                        .font(palette.ui(type_::MONO))
                        .color(palette.code_foreground)
                        .wrap()
                        .selectable(true)
                        .cursor(Cursor::Text),
                ),
        );
    }
    if let Some(reason) = &card.reason {
        shell = shell.child(
            text(reason.clone())
                .font(palette.ui(type_::SMALL))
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
            let request_id = card.request_id.clone();
            let decision = choice.decision;
            actions = actions.child(
                pointer(button(
                    &format!("approval/{}/{}", card.request_id, decision.as_str()),
                    &choice.label,
                    approval_look(decision),
                    palette,
                ))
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
            .help(option.description.clone())
            .child(
                text(option.label.clone())
                    .font(palette.ui(type_::SMALL_MEDIUM))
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
            chip = pointer(
                chip.hover(palette.accent)
                    .hover_border(if selected {
                        palette.primary
                    } else {
                        palette.ring
                    })
                    .press_scale(0.97)
                    .on_press(move |app: &mut App| {
                        app.choose_option(&request_id, &question_owned, &value);
                    }),
            );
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
                    .font(palette.ui(type_::LABEL))
                    .color(palette.muted),
            );
        }
        block = block.child(
            text(question.question.clone())
                .font(palette.ui(type_::BODY))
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
        let submit = button(
            &format!("input/{}/submit", card.request_id),
            "Submit",
            ButtonLook::Primary,
            palette,
        );
        actions = actions.child(if ready {
            pointer(submit).on_press(move |app: &mut App| app.submit_input(&request_id, &questions))
        } else {
            submit.disabled(true).opacity(0.64)
        });
    }
    shell.child(actions)
}

/// How many characters of the background line fit beside its actions before it is cut off,
/// which reveals a Details that would otherwise only repeat it (`data-text-cut-off`).
const BACKGROUND_LINE_FITS: usize = 88;

/// `ThreadNowLine` of `backgroundWorkNowItem`: at the end of the timeline, the dashed circle (or
/// the terminal glyph when only commands run), "Waiting on 1 subagent and 1 monitor", the work's
/// progress or labels in a fainter ink, then how long a lone task has run, Details and Stop.
fn background_line(app: &App, work: &BackgroundWork, palette: &Palette) -> El {
    let (run_live, stopping) = (
        app.vm
            .conversation
            .as_ref()
            .is_some_and(|conversation| conversation.run_live),
        app.background_stopping(),
    );
    let ink = palette.muted;
    let faint = palette
        .muted
        .alpha(palette.muted.a * if palette.dark { 0.6 } else { 0.8 });
    let mut words = row()
        .key("timeline/background/text")
        .grow(1.0)
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(
            text(work.title.clone())
                .key("timeline/background/title")
                .role("status")
                .font(palette.ui(type_::SMALL))
                .color(ink)
                .truncate()
                .shrink(),
        );
    if let Some(detail) = &work.detail {
        words = words.child(
            text(detail.clone())
                .key("timeline/background/detail")
                .font(palette.ui(type_::SMALL))
                .color(faint)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .ml(2.0),
        );
    }
    let cut_off = work.title.chars().count()
        + work.detail.as_deref().map_or(0, |d| d.chars().count() + 1)
        > BACKGROUND_LINE_FITS;
    let mut actions = row()
        .key("timeline/background/actions")
        .gap(10.0)
        .ml(6.0)
        .center_y();
    if let Some(started) = work.started_at {
        actions = actions.child(
            text(duration_label((app.now_ms - started).max(1_000)))
                .key("timeline/background/elapsed")
                .font(palette.ui(type_::SMALL))
                .color(ink)
                .font_features([(*b"tnum", 1)]),
        );
    }
    if work.details_add || cut_off {
        actions = actions.child(
            inline_button(
                "timeline/background/details".to_owned(),
                "Details",
                palette.foreground,
                true,
                type_::SMALL_MEDIUM,
                palette,
            )
            .on_press(|app: &mut App| app.open_overlay(crate::app::Overlay::BackgroundWork)),
        );
    }
    let stop = inline_button(
        "timeline/background/stop".to_owned(),
        if stopping { "Stopping..." } else { "Stop" },
        palette.foreground,
        !(run_live || stopping),
        type_::SMALL_MEDIUM,
        palette,
    );
    actions = actions.child(if run_live || stopping {
        stop
    } else {
        stop.on_press(App::stop_background_work)
    });
    row()
        .key("timeline/background")
        .w_full()
        .min_w(0.0)
        .px(4.0)
        .pb(8.0)
        .gap(6.0)
        .center_y()
        .child(el().size(14.0, 14.0).center().child(glyph(
            if work.commands_only {
                &icons::TERMINAL
            } else {
                &icons::CIRCLE_DASHED
            },
            14.0,
            ink,
        )))
        .child(words)
        .child(actions)
}

/// One timeline entry; `meta` puts the turn's footer under a reply, and `live` marks the
/// running turn's work.
fn entry(
    app: &App,
    item: &TimelineEntry,
    (meta, live): (bool, bool),
    kit: &Kit,
    palette: &Palette,
) -> El {
    match item {
        TimelineEntry::User {
            id,
            text: body,
            images,
            at,
        } => user_turn(app, id, (body, images, *at), kit, palette),
        TimelineEntry::WorkedFor { id, label } => {
            worked_for(id, label, app.timeline_ui.is_expanded(id), palette)
        }
        TimelineEntry::Assistant {
            id,
            text: body,
            streaming,
            at,
            source,
        } => assistant_turn(
            app,
            id,
            body,
            (*streaming, *at, meta, source.as_ref()),
            kit,
            palette,
        ),
        TimelineEntry::Reasoning {
            id,
            text: body,
            active,
        } => reasoning(app, id, (body, *active, live), kit, palette),
        TimelineEntry::Tool(card) => match card_html_render(card) {
            Some(page) => {
                let lane = app.lane_width.get();
                let width = if lane > 0.0 {
                    lane
                } else {
                    HTML_RENDER_COLUMN_WIDTH
                };
                render_html_card(&page, width, palette)
            }
            None => tool_card(app, card, palette),
        },
        TimelineEntry::Subagent(card) => subagent_row(app, card, palette),
        TimelineEntry::Notice {
            id,
            text: body,
            tone,
        } => notice(id, body, *tone, palette),
        TimelineEntry::Approval(card) => approval(app, card, palette),
        TimelineEntry::UserInput(card) => user_input(app, card, kit, palette),
    }
}

/// `timelineEntryStartsResponse`: a prompt, or background work reporting back, which the agent
/// answers in a response of its own and which no fold hides.
fn starts_response(item: &TimelineEntry) -> bool {
    matches!(item, TimelineEntry::User { .. })
        || matches!(item, TimelineEntry::Tool(card) if card.kind == ToolKind::Notification)
}

/// Which "Worked for …" row folds each entry away (`MessagesTimeline.logic.ts`'s turn folds):
/// a finished turn's work before its last reply, thoughts and settled tool calls after it.
/// Requests, errors and failed tool calls after the reply stay in sight. A fold that hides
/// nothing is not drawn.
#[must_use]
pub fn turn_folds(entries: &[TimelineEntry]) -> Vec<Option<usize>> {
    let mut folded = vec![None; entries.len()];
    for (start, item) in entries.iter().enumerate() {
        if !matches!(item, TimelineEntry::WorkedFor { .. }) {
            continue;
        }
        let end = entries[start + 1..]
            .iter()
            .position(|item| {
                starts_response(item) || matches!(item, TimelineEntry::WorkedFor { .. })
            })
            .map_or(entries.len(), |offset| start + 1 + offset);
        let reply = (start + 1..end)
            .rev()
            .find(|&index| matches!(entries[index], TimelineEntry::Assistant { .. }));
        for (index, slot) in folded.iter_mut().enumerate().take(end).skip(start + 1) {
            if Some(index) == reply {
                continue;
            }
            let before_reply = reply.is_none_or(|reply| index < reply);
            let folds = match &entries[index] {
                TimelineEntry::Reasoning { .. } => true,
                // A rendered page stays in sight, as Nightly never folds `html-render` rows.
                TimelineEntry::Tool(card) if card_html_render(card).is_some() => false,
                TimelineEntry::Tool(card) => before_reply || card.state == ToolState::Done,
                // A live subagent stays in sight (`liveSubagentEntryIds`).
                TimelineEntry::Subagent(card) => before_reply && !card.state.active(),
                TimelineEntry::Assistant { .. }
                | TimelineEntry::Notice {
                    tone: Tone::Info, ..
                } => before_reply,
                TimelineEntry::Notice {
                    tone: Tone::Error, ..
                }
                | TimelineEntry::Approval(_)
                | TimelineEntry::UserInput(_)
                | TimelineEntry::User { .. }
                | TimelineEntry::WorkedFor { .. } => false,
            };
            if folds {
                *slot = Some(start);
            }
        }
    }
    folded
}

/// Where each turn's footer sits (`showAssistantMeta`, `attachTrailingToolGroupsToAssistant`):
/// `(reply, after)` for a turn's final finished reply, `after` being the last tool call or error
/// of the turn still in sight below it, else the reply itself. The running turn has none.
fn turn_footers(
    entries: &[TimelineEntry],
    folded: &[Option<usize>],
    working: bool,
) -> Vec<(usize, usize)> {
    let mut footers = Vec::new();
    let mut start = 0;
    while start < entries.len() {
        let end = entries[start + 1..]
            .iter()
            .position(starts_response)
            .map_or(entries.len(), |offset| start + 1 + offset);
        let reply = (start..end)
            .rev()
            .find(|&index| matches!(entries[index], TimelineEntry::Assistant { .. }));
        if !(working && end == entries.len())
            && let Some(reply) = reply
            && let TimelineEntry::Assistant {
                text: body,
                streaming: false,
                ..
            } = &entries[reply]
            && !body.trim().is_empty()
        {
            let after = (reply + 1..end)
                .rev()
                .find(|&index| {
                    folded[index].is_none()
                        && matches!(
                            entries[index],
                            TimelineEntry::Tool(_)
                                | TimelineEntry::Notice {
                                    tone: Tone::Error,
                                    ..
                                }
                        )
                })
                .unwrap_or(reply);
            footers.push((reply, after));
        }
        start = end;
    }
    footers
}

/// `AssistantMetaTimelineRow`: a turn's footer below the work that followed its final reply,
/// always shown.
fn footer_row(app: &App, reply: &TimelineEntry, palette: &Palette) -> Option<El> {
    let TimelineEntry::Assistant {
        id,
        text: body,
        at,
        source,
        ..
    } = reply
    else {
        return None;
    };
    Some(reply_meta(app, id, body, (*at, source.as_ref()), palette).px(4.0))
}

/// `AppSpec::poll`'s part while "Load earlier turns" runs: each commit that brings the open
/// thread's older turns keeps the row the press was above where it shows, so they land above
/// it instead of pushing it down. It lets go once the load settled or failed.
pub fn hold_history_anchor(app: &mut App, tx: &mut Tx) {
    let Some(anchor) = &mut app.timeline_ui.history_anchor else {
        return;
    };
    let (revision, paging) = app.store.read(|state| {
        (
            state.projection_revision(&anchor.thread_id),
            state.thread_history(&anchor.thread_id).cloned(),
        )
    });
    if revision != anchor.revision {
        tx.keep_on_screen(anchor.key.clone());
        anchor.revision = revision;
    }
    let loading = paging.as_ref().is_some_and(|paging| paging.loading);
    anchor.began |= loading;
    let open = app
        .vm
        .conversation
        .as_ref()
        .is_some_and(|conversation| conversation.thread_id == anchor.thread_id);
    let failed = paging.is_none_or(|paging| paging.error.is_some());
    if !open || failed || (anchor.began && !loading) {
        app.timeline_ui.history_anchor = None;
    }
}

/// `TimelineHistoryControl`: above the oldest turn of a thread whose timeline is a window of a
/// longer history, the muted "Load earlier turns" divider (`TimelineHistoryDivider`), its text
/// brightening on hover, idle while a page loads; why the last page failed, under it.
fn history_control(app: &App, anchor: Option<&str>, palette: &Palette) -> Option<El> {
    let thread_id = app.vm.conversation.as_ref()?.thread_id.clone();
    let paging = app
        .store
        .read(|state| state.thread_history(&thread_id).cloned())?;
    if !paging.shows_control() {
        return None;
    }
    let mut lane = col().key("timeline/history").w_full().gap(6.0).pb(8.0);
    if paging.has_more {
        let label = if paging.loading {
            "Loading earlier turns…"
        } else {
            "Load earlier turns"
        };
        let rule = |side: &str| {
            el().key(format!("timeline/history/rule/{side}"))
                .h(1.0)
                .grow(1.0)
                .fill(palette.hairline(0.7))
        };
        let mut divider = row()
            .key("timeline/history/load")
            .role("button")
            .label("Load earlier turns")
            .w_full()
            .py(6.0)
            .gap(12.0)
            .center_y()
            .child(rule("start"))
            .child(
                text(label)
                    .font(palette.ui(type_::SMALL))
                    .color(palette.muted)
                    .group_color(palette.foreground),
            )
            .child(rule("end"));
        if paging.loading {
            divider = divider.disabled(true).busy(true);
        } else {
            let anchor = anchor.map(str::to_owned);
            divider = pointer(divider.hover_group().on_press(move |app: &mut App| {
                load_earlier(app, &thread_id, anchor.clone());
            }));
        }
        lane = lane.child(divider);
    }
    if let Some(error) = paging.error {
        lane = lane.child(
            text(error)
                .key("timeline/history/error")
                .role("status")
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .align(Align::Center)
                .wrap_anywhere()
                .w_full(),
        );
    }
    Some(lane)
}

/// The press: remembers the row under the control to hold, then asks for the older turns.
fn load_earlier(app: &mut App, thread_id: &str, anchor: Option<String>) {
    app.timeline_ui.history_anchor = anchor.map(|key| HistoryAnchor {
        thread_id: thread_id.to_owned(),
        key,
        revision: app.store.read(|state| state.projection_revision(thread_id)),
        began: false,
    });
    app.send(UiCommand::LoadEarlierHistory {
        thread_id: thread_id.to_owned(),
    });
}

/// The timeline's rows: "Load earlier turns" while older turns exist, then every entry, less
/// the work folded under a closed "Worked for …" row. An open fold's work comes in one group per
/// unbroken run, so it opens and shuts as one.
pub fn rows(app: &App, entries: &[TimelineEntry], kit: &Kit, palette: &Palette) -> Vec<El> {
    let conversation = app.vm.conversation.as_ref();
    let mut rows = thread_rows(
        app,
        entries,
        conversation
            .filter(|conversation| conversation.working)
            .map(|conversation| conversation.working_since),
        kit,
        palette,
    );
    if let Some(work) = conversation.and_then(|conversation| conversation.background_work.as_ref())
    {
        rows.push(background_line(app, work, palette));
    }
    let anchor = rows.first().and_then(El::key_ref);
    if let Some(control) = history_control(app, anchor, palette) {
        rows.insert(0, control);
    }
    rows
}

/// [`rows`] of any thread's `entries` (a side chat's beside the open one), `working` heading
/// its running turn; the open thread's own background line and history paging stay out.
pub fn thread_rows(
    app: &App,
    entries: &[TimelineEntry],
    working: Option<Option<i64>>,
    kit: &Kit,
    palette: &Palette,
) -> Vec<El> {
    let folded = turn_folds(entries);
    let footers = turn_footers(entries, &folded, working.is_some());
    // The running turn's "Working for" row heads it, under what started it.
    let head = entries.iter().rposition(starts_response);
    let entry_id = |index: usize| match &entries[index] {
        TimelineEntry::WorkedFor { id, .. } => id.as_str(),
        _ => "",
    };
    let mut rows = Vec::new();
    if let Some(since) = working
        && head.is_none()
    {
        rows.push(working_row(since, app.now_ms, palette));
    }
    let mut run: Option<(usize, usize, Vec<El>)> = None;
    let close = |rows: &mut Vec<El>, run: &mut Option<(usize, usize, Vec<El>)>| {
        if let Some((fold, start, group)) = run.take() {
            rows.push(fold_body(
                col()
                    .key(format!("fold/{}/{start}", entry_id(fold)))
                    .w_full()
                    .gap(18.0)
                    .children(group),
            ));
        }
    };
    for (index, item) in entries.iter().enumerate() {
        if matches!(item, TimelineEntry::WorkedFor { .. }) {
            close(&mut rows, &mut run);
            if folded.contains(&Some(index)) {
                rows.push(entry(app, item, (false, false), kit, palette));
            }
            continue;
        }
        match folded[index] {
            None => {
                close(&mut rows, &mut run);
                let inline = footers.contains(&(index, index));
                let live = working.is_some() && head.is_none_or(|head| index > head);
                rows.push(entry(app, item, (inline, live), kit, palette));
                if let Some(&(reply, _)) = footers
                    .iter()
                    .find(|&&(reply, after)| after == index && reply != index)
                {
                    rows.extend(footer_row(app, &entries[reply], palette));
                }
                if let Some(since) = working
                    && head == Some(index)
                {
                    rows.push(working_row(since, app.now_ms, palette));
                }
            }
            Some(fold) if app.timeline_ui.is_expanded(entry_id(fold)) => {
                if run.as_ref().is_some_and(|(open, _, _)| *open != fold) {
                    close(&mut rows, &mut run);
                }
                run.get_or_insert_with(|| (fold, index, Vec::new()))
                    .2
                    .push(entry(app, item, (false, false), kit, palette));
            }
            Some(_) => close(&mut rows, &mut run),
        }
    }
    close(&mut rows, &mut run);
    rows
}

#[cfg(test)]
mod tests {
    use rune::{Cx, Env, Runtime, col};
    use t3_client_runtime::view_model::diff::parse_unified_diff;

    use super::*;

    const REPLY: &str = "# Plan\n\nWe **ship** the `ttl` change, see [the docs](https://t3.codes).\n\n\
        - first\n- second\n\n1. one\n2. two\n\n> quoted\n\n| Key | Value |\n| --- | --- |\n| ttl | 7 |\n\n\
        ---\n\n```ts\nexport const ttlDays = 7;\n```\n";

    fn tool(id: &str, state: ToolState, output: &[&str]) -> ToolCard {
        ToolCard {
            id: id.to_owned(),
            kind: ToolKind::Command,
            label: "Ran pnpm".to_owned(),
            icon: WorkIcon::Terminal,
            command: None,
            path: None,
            child_thread_id: None,
            output: output.iter().map(ToString::to_string).collect(),
            state,
            additions: None,
            deletions: None,
            exit_code: None,
            diff: None,
        }
    }

    fn turn() -> Vec<TimelineEntry> {
        let mut edit = tool("edit", ToolState::Done, &[]);
        edit.kind = ToolKind::FileChange;
        edit.label = "postplan/src/links.ts".to_owned();
        edit.icon = WorkIcon::SquarePen;
        edit.path = Some("src/links.ts".to_owned());
        edit.diff = Some(parse_unified_diff(
            "@@ -1 +1 @@\n-export const ttlDays = 30;\n+export const ttlDays = 7;\n",
            100,
        ));
        vec![
            TimelineEntry::User {
                id: "ask".into(),
                text: "Shorten the links".into(),
                images: Vec::new(),
                at: None,
            },
            TimelineEntry::WorkedFor {
                id: "run".into(),
                label: "Worked for 1m 2s".into(),
            },
            TimelineEntry::Reasoning {
                id: "think".into(),
                text: "**Planning** the change\nthen the rest".into(),
                active: false,
            },
            TimelineEntry::Tool(tool("cmd", ToolState::Done, &["12 passed", "done"])),
            TimelineEntry::Tool(edit),
            TimelineEntry::Assistant {
                id: "reply".into(),
                text: REPLY.into(),
                streaming: false,
                at: None,
                source: None,
            },
        ]
    }

    fn view(app: &App, _: &mut Cx<App>) -> El {
        timeline_of(app, &turn())
    }

    fn timeline_of(app: &App, entries: &[TimelineEntry]) -> El {
        let palette = app.palette(true);
        let kit = palette.kit();
        col()
            .key("timeline")
            .w_full()
            .h_full()
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .gap(18.0)
                    .children(rows(app, entries, &kit, &palette)),
            )
    }

    const LONG_PROMPT: &str = "Make the **share links** expire after `ttlDays`, and *keep* the \
        old ones working until they lapse on their own schedule.\n\n- read `links.ts`\n\
        - add a test\n\n```rust\nfn ttl() -> u32 { 7 }\n```";

    fn prompts(app: &App, _: &mut Cx<App>) -> El {
        timeline_of(
            app,
            &[
                TimelineEntry::User {
                    id: "short".into(),
                    text: "va".into(),
                    images: Vec::new(),
                    at: None,
                },
                TimelineEntry::User {
                    id: "long".into(),
                    text: LONG_PROMPT.into(),
                    images: Vec::new(),
                    at: None,
                },
            ],
        )
    }

    fn with_images(app: &App, _: &mut Cx<App>) -> El {
        let image = |id: &str, name: &str| MessageImage {
            id: id.into(),
            name: name.into(),
            mime_type: "image/png".into(),
            size_bytes: None,
            context_id: None,
        };
        timeline_of(
            app,
            &[
                TimelineEntry::User {
                    id: "shot".into(),
                    text: String::new(),
                    images: vec![image("att_1", "shot.png")],
                    at: None,
                },
                TimelineEntry::User {
                    id: "both".into(),
                    text: "These two".into(),
                    images: vec![image("att_2", "before.png"), image("att_3", "after.png")],
                    at: None,
                },
            ],
        )
    }

    #[test]
    fn collage_tiles_follow_nightlys_grid_for_two_three_and_more_images() {
        let close = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01);
        let check = |count: usize, want: &[[f32; 4]]| {
            let tiles = collage_tiles(count, 320.0);
            assert_eq!(tiles.len(), want.len(), "{count} images");
            for (tile, want) in tiles.iter().zip(want) {
                assert!(close(*tile, *want), "{count} images: {tile:?} != {want:?}");
            }
        };
        check(1, &[]);
        check(2, &[[0.0, 0.0, 159.5, 192.0], [160.5, 0.0, 159.5, 192.0]]);
        check(
            3,
            &[
                [0.0, 0.0, 191.4, 192.0],
                [192.4, 0.0, 127.6, 95.5],
                [192.4, 96.5, 127.6, 95.5],
            ],
        );
        check(
            4,
            &[
                [0.0, 0.0, 159.5, 96.0],
                [160.5, 0.0, 159.5, 96.0],
                [0.0, 97.0, 159.5, 96.0],
                [160.5, 97.0, 159.5, 96.0],
            ],
        );
        let five = collage_tiles(5, 320.0);
        assert!(
            close(five[4], [0.0, 194.0, 320.0, 96.0]),
            "an odd last image spans both columns: {:?}",
            five[4]
        );
    }

    #[test]
    fn prompt_images_sit_above_the_text_named_until_they_load() {
        let runtime = runtime_of(with_images);
        let elements = runtime.elements();
        for (key, name) in [
            ("turn/shot/image/att_1", "shot.png"),
            ("turn/both/image/att_2", "before.png"),
            ("turn/both/image/att_3", "after.png"),
        ] {
            let chip = elements
                .iter()
                .find(|element| element.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("{key} is drawn"));
            assert_eq!(chip.label.as_deref(), Some(name));
            assert!(
                elements
                    .iter()
                    .any(|element| element.text.as_deref() == Some(name)),
                "{name} names the chip"
            );
        }
        let images = runtime
            .presented("turn/both/images")
            .expect("the image row")
            .0;
        let words = elements
            .iter()
            .find(|element| element.text.as_deref() == Some("These two"))
            .expect("the prompt")
            .rect;
        assert!(
            images[1] + images[3] <= words[1] + 0.5,
            "images above the text"
        );
    }

    fn with_inline_images(app: &App, _: &mut Cx<App>) -> El {
        timeline_of(
            app,
            &[TimelineEntry::User {
                id: "inline".into(),
                text: "Compare ![image.png](t3-context://v1/image/image_l1) with \
                    [Image: design.png; ref=image_gone] please"
                    .into(),
                images: vec![MessageImage {
                    id: "att_1".into(),
                    name: "image.png".into(),
                    mime_type: "image/png".into(),
                    size_bytes: Some(168_000),
                    context_id: Some("image_l1".into()),
                }],
                at: None,
            }],
        )
    }

    #[test]
    fn inline_image_references_read_as_chips_never_as_their_ids() {
        let runtime = runtime_of(with_inline_images);
        let shown = texts(&runtime);
        let prose = shown
            .iter()
            .find(|text| text.starts_with("Compare"))
            .unwrap_or_else(|| panic!("the prompt is drawn: {shown:?}"));
        assert_eq!(
            prose.replace(['\u{2066}', '\u{2069}'], ""),
            "Compare image.png\u{a0}165 KB with design.png please",
            "each reference reads as its chip's name (and size), the chips bidi-isolated"
        );
        for leaked in [
            "ref=",
            "t3-context",
            "image_l1",
            "image_gone",
            ".invalid",
            "](",
        ] {
            assert!(
                shown.iter().all(|text| !text.contains(leaked)),
                "{leaked} leaked into {shown:?}"
            );
        }
        assert!(
            runtime.presented("turn/inline/image/att_1").is_some(),
            "the image still shows above the words, as the web's media block does"
        );
    }

    /// The timeline alone, over the app's own `poll`.
    fn runtime() -> Runtime<App> {
        runtime_of(view)
    }

    fn runtime_of(view: fn(&App, &mut Cx<App>) -> El) -> Runtime<App> {
        let spec = rune::AppSpec {
            poll: Some(crate::app::poll),
            ..rune::AppSpec::new("timeline", (900.0, 2400.0), App::default, view)
        };
        let mut runtime =
            rune::App::new(spec).headless_runtime((900.0, 2400.0), Env::new(true, 1.0));
        settle(&mut runtime);
        runtime
    }

    fn settle(runtime: &mut Runtime<App>) {
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
    }

    fn texts(runtime: &Runtime<App>) -> Vec<String> {
        runtime
            .elements()
            .into_iter()
            .filter(|element| element.opacity > 0.01)
            .filter_map(|element| element.text)
            .collect()
    }

    fn center(runtime: &Runtime<App>, key: &str) -> (f32, f32) {
        let ([x, y, w, h], _) = runtime
            .presented(key)
            .unwrap_or_else(|| panic!("{key} is on screen"));
        (x + w / 2.0, y + h / 2.0)
    }

    fn page_reference() -> serde_json::Value {
        serde_json::json!({
            "attachmentId": "thread-1-att-9",
            "title": "  Weekly chart ",
            "height": 2400.4,
            "heights": [[728, 420], [320, 610.6]],
        })
    }

    #[test]
    fn html_render_items_come_from_structured_or_direct_output_of_html_render_only() {
        let structured = serde_json::json!({
            "content": [{ "type": "text", "text": "Rendered." }],
            "structuredContent": { "htmlRender": page_reference() },
        });
        let page = html_render_item("mcp__t3-code__html_render", &structured).expect("a page");
        assert_eq!(
            page,
            HtmlRenderItem {
                attachment_id: "thread-1-att-9".into(),
                title: "Weekly chart".into(),
                height: 2000.0,
                heights: vec![(320, 611.0), (728, 420.0)],
            },
            "trimmed, held to 80–2000 and sorted narrowest first"
        );
        let direct = serde_json::json!({ "htmlRender": page_reference() });
        assert_eq!(html_render_item("html_render", &direct), Some(page.clone()));
        assert_eq!(
            html_render_item("t3-code.html_render", &direct.to_string().into()),
            Some(page.clone()),
            "a JSON string output, under a dotted server alias"
        );
        let in_text = serde_json::json!({
            "content": [{ "type": "text", "text": direct.to_string() }],
        });
        assert_eq!(
            html_render_item("html_render", &in_text),
            Some(page.clone())
        );

        for other in [
            "html_preview",
            "mcp__github__html_render",
            "Read",
            "t3-codex.html_render",
        ] {
            assert_eq!(html_render_item(other, &structured), None, "{other}");
        }
        let failed = serde_json::json!({ "isError": true, "htmlRender": page_reference() });
        assert_eq!(
            html_render_item("html_render", &failed),
            None,
            "a failed call"
        );
        let blank =
            serde_json::json!({ "htmlRender": { "attachmentId": "", "title": "x", "height": 90 } });
        assert_eq!(
            html_render_item("html_render", &blank),
            None,
            "no attachment"
        );
        let untitled = serde_json::json!({ "htmlRender": { "attachmentId": "a", "title": " ", "height": 10 } });
        assert_eq!(
            html_render_item("html_render", &untitled).map(|page| (page.title, page.height)),
            Some(("HTML".into(), 80.0))
        );

        assert_eq!(page.frame_height(320.0), 611.0);
        assert_eq!(page.frame_height(500.0), 611.0, "the taller neighbour");
        assert_eq!(
            page.frame_height(1000.0),
            420.0,
            "past the widest measurement"
        );
        let lone = HtmlRenderItem {
            heights: Vec::new(),
            ..page
        };
        assert_eq!(lone.frame_height(320.0), 2000.0, "the agent's height alone");
    }

    #[test]
    fn a_rendered_page_takes_its_tool_row_s_place_and_stays_out_of_the_fold() {
        fn page_card(id: &str) -> ToolCard {
            let output =
                serde_json::json!({ "structuredContent": { "htmlRender": page_reference() } });
            ToolCard {
                kind: ToolKind::Tool,
                label: "Rendered an HTML page".into(),
                icon: WorkIcon::T3Code,
                ..tool(id, ToolState::Done, &[&output.to_string()])
            }
        }
        fn entries() -> Vec<TimelineEntry> {
            let mut entries = turn();
            entries.insert(3, TimelineEntry::Tool(page_card("page")));
            entries
        }
        assert!(card_html_render(&page_card("page")).is_some());
        let running = ToolCard {
            state: ToolState::Running,
            ..page_card("page")
        };
        assert!(
            card_html_render(&running).is_none(),
            "not until it finishes"
        );
        let other_tool = ToolCard {
            icon: WorkIcon::Wrench,
            ..page_card("page")
        };
        assert!(
            card_html_render(&other_tool).is_none(),
            "only T3's own tools"
        );
        assert_eq!(turn_folds(&entries())[3], None, "the page stays in sight");

        let runtime = runtime_of(|app, _| timeline_of(app, &entries()));
        assert!(
            runtime.presented("tool/page").is_none(),
            "no work row for it"
        );
        let ([_, _, width, height], _) = runtime
            .presented("html-render/thread-1-att-9")
            .expect("the page's frame");
        assert!(
            width > 300.0 && (height - 420.0).abs() < 0.5,
            "as tall as the page measured at the 728-point column: {width}×{height}"
        );
        assert!(texts(&runtime).iter().any(|text| text == "Weekly chart"));
    }

    #[test]
    fn a_finished_turn_folds_its_work_under_worked_for_and_keeps_the_reply() {
        let entries = turn();
        let folds = turn_folds(&entries);
        assert_eq!(folds, [None, None, Some(1), Some(1), Some(1), None]);

        let mut runtime = runtime();
        assert!(runtime.presented("worked/run/toggle").is_some());
        assert!(runtime.presented("turn/reply").is_some(), "the reply stays");
        assert!(
            runtime.presented("tool/cmd").is_none(),
            "the work folds away"
        );

        runtime.click("worked/run/toggle");
        settle(&mut runtime);
        assert!(runtime.state.timeline_ui.is_expanded("run"));
        assert!(runtime.presented("tool/cmd/row").is_some());
        assert!(runtime.presented("turn/think/row").is_some());
    }

    #[test]
    fn requests_errors_and_failures_after_the_reply_stay_out_of_the_fold() {
        let mut entries = turn();
        entries.push(TimelineEntry::Tool(tool("late", ToolState::Failed, &[])));
        entries.push(TimelineEntry::Notice {
            id: "oops".into(),
            text: "Provider crashed".into(),
            tone: Tone::Error,
        });
        entries.push(TimelineEntry::Reasoning {
            id: "after".into(),
            text: "tidy up".into(),
            active: false,
        });
        let folds = turn_folds(&entries);
        assert_eq!(&folds[6..], [None, None, Some(1)]);
        let quiet = vec![
            TimelineEntry::WorkedFor {
                id: "run".into(),
                label: "Worked for 3s".into(),
            },
            TimelineEntry::Assistant {
                id: "reply".into(),
                text: "Done.".into(),
                streaming: false,
                at: None,
                source: None,
            },
        ];
        assert_eq!(
            turn_folds(&quiet),
            [None, None],
            "a fold with nothing to hide"
        );
    }

    #[test]
    fn tool_rows_start_closed_and_a_press_opens_their_output_and_diff() {
        let mut runtime = runtime();
        runtime.click("worked/run/toggle");
        settle(&mut runtime);
        assert!(runtime.presented("tool/cmd/output").is_none());
        assert!(runtime.presented("tool/edit/diff").is_none());

        runtime.click("tool/cmd/row");
        runtime.click("tool/edit/row");
        settle(&mut runtime);
        assert!(runtime.presented("tool/cmd/output").is_some());
        assert!(runtime.presented("tool/edit/diff").is_some());
        assert!(texts(&runtime).iter().any(|text| text == "12 passed"));

        runtime.click("tool/cmd/row");
        settle(&mut runtime);
        assert!(runtime.presented("tool/cmd/output").is_none(), "and closes");
    }

    #[test]
    fn a_thought_shows_its_first_line_and_opens_onto_the_whole_of_it() {
        assert_eq!(
            thought_preview("\n## **Planning** the `ttl` change\nmore"),
            "Planning the ttl change"
        );
        assert_eq!(thought_preview("  \n"), "Thought");
        let mut runtime = runtime();
        runtime.click("worked/run/toggle");
        settle(&mut runtime);
        assert!(
            texts(&runtime)
                .iter()
                .any(|text| text == "Planning the change")
        );
        runtime.click("turn/think/row");
        settle(&mut runtime);
        assert!(runtime.presented("turn/think/thought").is_some());
        assert!(texts(&runtime).iter().any(|text| text == "Thought"));
    }

    #[test]
    fn replies_render_markdown_blocks_and_inline_marks() {
        let runtime = runtime();
        // Inline code pads its chip with narrow spaces inside bidi isolates.
        let texts: Vec<String> = texts(&runtime)
            .into_iter()
            .map(|text| text.replace(['\u{2066}', '\u{2069}', '\u{202f}'], ""))
            .collect();
        let has = |needle: &str| texts.iter().any(|text| text.contains(needle));
        assert!(has("Plan"), "the heading");
        assert!(!has("# Plan"), "without its marker");
        assert!(
            has("We ship the ttl change, see the docs."),
            "inline marks drop"
        );
        assert!(has("first") && has("second") && has("one"), "list items");
        assert!(texts.iter().any(|text| text == "2."), "numbered markers");
        assert!(has("quoted") && !has("> quoted"), "the quote");
        assert!(has("ttl") && has("Key") && has("Value"), "the table cells");
        assert!(has("export const ttlDays = 7;"), "the fenced code");
        assert!(!has("```"), "without its fences");
        assert!(texts.iter().any(|text| text == "ts"), "its language");
        assert!(
            runtime.presented("code/reply/0/copy").is_some(),
            "its header"
        );
        assert!(
            runtime.presented("turn/reply/copy").is_some(),
            "a finished reply offers Copy under it"
        );
    }

    #[test]
    fn copy_puts_the_code_on_the_clipboard_and_reads_copied_for_a_moment() {
        let clipboard = rune::clipboard::memory();
        let mut runtime = runtime();
        runtime.use_clipboard(&clipboard);
        let copy = "code/reply/0/copy";
        let label = |runtime: &Runtime<App>| {
            runtime
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some(copy))
                .and_then(|element| element.label)
        };
        assert_eq!(label(&runtime).as_deref(), Some("Copy code"));
        runtime.click(copy);
        settle(&mut runtime);
        assert_eq!(
            clipboard.text().as_deref().map(String::as_str),
            Some("export const ttlDays = 7;"),
            "the code without its closing newline"
        );
        assert_eq!(label(&runtime).as_deref(), Some("Copied"));
        for _ in 0..90 {
            runtime.frame(1.0 / 60.0);
        }
        assert_eq!(label(&runtime).as_deref(), Some("Copy code"));
    }

    #[test]
    fn code_wraps_until_the_wrap_toggle_turns_it_off() {
        let mut runtime = runtime();
        assert!(runtime.state.timeline_ui.unwrapped_in("reply").is_empty());
        runtime.click("code/reply/0/wrap");
        settle(&mut runtime);
        assert_eq!(runtime.state.timeline_ui.unwrapped_in("reply"), [0]);
        runtime.click("code/reply/0/wrap");
        settle(&mut runtime);
        assert!(runtime.state.timeline_ui.unwrapped_in("reply").is_empty());
    }

    #[test]
    fn controls_point_and_prose_takes_the_text_cursor() {
        let mut runtime = runtime();
        for key in [
            "worked/run/toggle",
            "code/reply/0/copy",
            "code/reply/0/wrap",
        ] {
            let (x, y) = center(&runtime, key);
            runtime.pointer_move(x, y);
            runtime.frame(1.0 / 60.0);
            assert_eq!(runtime.cursor(), Cursor::Pointer, "{key}");
        }
        let prompt = runtime
            .elements()
            .into_iter()
            .find(|element| element.text.as_deref() == Some("Shorten the links"))
            .expect("the prompt is on screen");
        let [x, y, w, h] = prompt.rect;
        runtime.pointer_move(x + w / 2.0, y + h / 2.0);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.cursor(), Cursor::Text, "the prompt is selectable");
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.5
    }

    #[test]
    fn a_short_prompt_stays_a_snug_bubble_and_a_long_one_wraps_at_80_percent() {
        let runtime = runtime_of(prompts);
        let ([_, _, short, _], _) = runtime.presented("turn/short/bubble").expect("the bubble");
        assert!(short < 60.0, "\"va\" hugs its text: {short}");
        let ([x, _, long, _], _) = runtime.presented("turn/long/bubble").expect("the bubble");
        // Rune wraps text to its longest line, where CSS would fill the cap.
        let cap = metrics::CHAT_MAX_WIDTH * 0.8;
        assert!(
            long > cap * 0.95 && long <= cap + 0.5,
            "a long prompt wraps at 80%: {long}"
        );
        assert!(close(x + long, 900.0), "right-aligned");
        let texts: Vec<String> = texts(&runtime)
            .into_iter()
            .map(|text| text.replace(['\u{2066}', '\u{2069}', '\u{202f}'], ""))
            .collect();
        let has = |needle: &str| texts.iter().any(|text| text.contains(needle));
        assert!(has("Make the share links expire after ttlDays, and keep"));
        assert!(
            !has("**") && !has("`ttlDays`"),
            "its marks render, not show"
        );
        assert!(has("read links.ts") && has("add a test"), "its list");
        assert!(has("fn ttl() -> u32 { 7 }"), "its fenced code");
        assert!(
            runtime.presented("code/long/0/copy").is_some(),
            "with the code header"
        );
    }

    #[test]
    fn a_disclosure_turns_its_chevron_and_reveals_its_body_on_one_curve() {
        let mut runtime = runtime();
        runtime.click("worked/run/toggle");
        settle(&mut runtime);
        let turn = |runtime: &Runtime<App>, key: &str| {
            runtime
                .presented_pose(key)
                .map_or(-1.0, |pose| pose.rotation())
        };
        assert!(
            close(turn(&runtime, "worked/run/chevron"), FRAC_PI_2),
            "the fold points down"
        );
        assert!(
            close(turn(&runtime, "tool/cmd/chevron"), 0.0),
            "a closed row points right"
        );

        let opacity = |runtime: &Runtime<App>, key: &str| {
            runtime
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some(key))
                .map(|element| element.opacity)
        };
        runtime.click("tool/cmd/row");
        for _ in 0..4 {
            runtime.frame(1.0 / 60.0);
        }
        let midway = turn(&runtime, "tool/cmd/chevron");
        assert!(
            midway > 0.05 && midway < FRAC_PI_2 - 0.05,
            "the chevron turns: {midway}"
        );
        let shown = opacity(&runtime, "tool/cmd/details").expect("the body mounts at once");
        assert!(shown > 0.0 && shown < 1.0, "the body fades in: {shown}");
        settle(&mut runtime);
        assert!(close(turn(&runtime, "tool/cmd/chevron"), FRAC_PI_2));
        assert_eq!(opacity(&runtime, "tool/cmd/details"), Some(1.0));

        runtime.click("tool/cmd/row");
        for _ in 0..4 {
            runtime.frame(1.0 / 60.0);
        }
        assert!(
            runtime.presented("tool/cmd/details").is_some(),
            "the body folds away rather than vanishing"
        );
        settle(&mut runtime);
        assert!(runtime.presented("tool/cmd/details").is_none());
        assert!(close(turn(&runtime, "tool/cmd/chevron"), 0.0));
    }

    fn reply(id: &str, body: &str) -> TimelineEntry {
        TimelineEntry::Assistant {
            id: id.into(),
            text: body.into(),
            streaming: false,
            at: None,
            source: None,
        }
    }

    fn ask(id: &str) -> TimelineEntry {
        TimelineEntry::User {
            id: id.into(),
            text: format!("Prompt {id}"),
            images: Vec::new(),
            at: None,
        }
    }

    /// Two turns: the first says something, works, then answers; the second answers and then
    /// fails a command.
    fn two_turns() -> Vec<TimelineEntry> {
        vec![
            ask("ask1"),
            reply("note1", "Looking at the links first."),
            TimelineEntry::Tool(tool("cmd1", ToolState::Done, &["ok"])),
            reply(
                "final1",
                "Shortened to 7 days.\n\n```bash\npnpm test\n```\n",
            ),
            ask("ask2"),
            reply("final2", "Ran the suite."),
            TimelineEntry::Tool(tool("late", ToolState::Failed, &[])),
        ]
    }

    fn two_turns_view(app: &App, _: &mut Cx<App>) -> El {
        timeline_of(app, &two_turns())
    }

    #[test]
    fn a_turn_ends_with_one_footer_under_its_final_reply_or_the_work_after_it() {
        let entries = two_turns();
        let folds = turn_folds(&entries);
        assert_eq!(
            turn_footers(&entries, &folds, false),
            [(3, 3), (5, 6)],
            "the first turn's under its final reply, the second's under the failed command"
        );
        assert_eq!(
            turn_footers(&entries, &folds, true),
            [(3, 3)],
            "the running turn has none yet"
        );
        let runtime = runtime_of(two_turns_view);
        for (key, shown) in [
            ("turn/note1/meta", false),
            ("turn/final1/meta", true),
            ("turn/final2/meta", true),
        ] {
            assert_eq!(runtime.presented(key).is_some(), shown, "{key}");
        }
        let failed = rect_of(&runtime, "tool/late");
        let footer = rect_of(&runtime, "turn/final2/meta");
        assert!(footer[1] >= failed[1] + failed[3], "{footer:?} {failed:?}");
    }

    fn rect_of(runtime: &Runtime<App>, key: &str) -> [f32; 4] {
        runtime
            .presented(key)
            .unwrap_or_else(|| panic!("{key} is on screen"))
            .0
    }

    #[test]
    fn a_finished_replys_one_line_shell_block_runs_in_the_terminal() {
        assert_eq!(
            runnable_command("bash", "pnpm test\n").as_deref(),
            Some("pnpm test")
        );
        for (language, source) in [
            ("ts", "pnpm test\n"),
            ("sh", "cd web &&\\\n"),
            ("sh", "one\ntwo\n"),
            ("zsh", "echo \u{202e}evil\n"),
            ("sh", "   \n"),
        ] {
            assert_eq!(runnable_command(language, source), None, "{source:?}");
        }
        let runtime = runtime_of(two_turns_view);
        for control in ["wrap", "run", "copy"] {
            assert!(
                runtime
                    .presented(&format!("code/final1/0/{control}"))
                    .is_some(),
                "{control}"
            );
        }
        let [wrap, run, copy] = ["wrap", "run", "copy"]
            .map(|control| rect_of(&runtime, &format!("code/final1/0/{control}")));
        assert!(wrap[0] < run[0] && run[0] < copy[0], "Wrap, Run, then Copy");
    }

    #[test]
    fn the_running_turn_reads_working_for_under_its_prompt() {
        assert_eq!(working_timer(7_400), "7s");
        assert_eq!(working_timer(134_000), "2m 14s");
        assert_eq!(agent_elapsed(42_000), "42s");
        assert_eq!(agent_elapsed(187_000), "3m 07s");
        assert_eq!(agent_elapsed(3_900_000), "1h 05m");
        let mut runtime = runtime_of(two_turns_view);
        runtime.update(|app, tx| {
            app.vm.conversation = Some(t3_client_runtime::view_model::ConversationModel {
                thread_id: "t1".into(),
                title: "Share links".into(),
                project_title: "postplan".into(),
                badge: t3_client_runtime::view_model::ProjectBadge::for_name("postplan"),
                cwd: None,
                status: t3_client_runtime::view_model::RowStatus::Working,
                entries: std::sync::Arc::new(two_turns()),
                loaded: true,
                load_error: None,
                worktree: false,
                working_since: Some(app.now_ms - 7_000),
                working: true,
                run_live: true,
                background_work: None,
            });
            tx.animated();
        });
        settle(&mut runtime);
        assert!(texts(&runtime).contains(&"Working for 7s".to_owned()));
        let prompt = rect_of(&runtime, "turn/ask2");
        let working = rect_of(&runtime, "timeline/working");
        let answer = rect_of(&runtime, "turn/final2");
        assert!(prompt[1] < working[1] && working[1] < answer[1]);
        assert!(runtime.presented("turn/final2/meta").is_none());
    }

    const THOUGHT: &str = "The error indicates a settings read failure in `lifecycle.ts` when the \
        server boots without its settings file, so the loader falls back to its defaults and the \
        file watcher never starts on the host. I'll trace where the fallback swallows it.";

    fn thinking_turn_view(app: &App, _: &mut Cx<App>) -> El {
        timeline_of(
            app,
            &[
                TimelineEntry::User {
                    id: "ask".into(),
                    text: "Why does the server ignore its settings?".into(),
                    images: Vec::new(),
                    at: None,
                },
                TimelineEntry::Reasoning {
                    id: "think".into(),
                    text: THOUGHT.into(),
                    active: true,
                },
            ],
        )
    }

    #[test]
    fn the_running_turns_thought_wraps_its_first_sentence_without_a_chevron() {
        let mut runtime = runtime_of(thinking_turn_view);
        assert!(
            runtime.presented("turn/think/chevron").is_some(),
            "a settled thought keeps its one-line preview and chevron"
        );
        assert!(runtime.presented("turn/think/thought-line").is_none());
        runtime.update(|app, tx| {
            app.vm.conversation = Some(t3_client_runtime::view_model::ConversationModel {
                thread_id: "t1".into(),
                title: "Settings".into(),
                project_title: "postplan".into(),
                badge: t3_client_runtime::view_model::ProjectBadge::for_name("postplan"),
                cwd: None,
                status: t3_client_runtime::view_model::RowStatus::Working,
                entries: std::sync::Arc::new(Vec::new()),
                loaded: true,
                load_error: None,
                worktree: false,
                working_since: Some(app.now_ms - 3_000),
                working: true,
                run_live: true,
                background_work: None,
            });
            tx.animated();
        });
        settle(&mut runtime);
        assert!(
            runtime.presented("turn/think/chevron").is_none(),
            "no `… >` while the turn runs"
        );
        let line = rect_of(&runtime, "turn/think/thought-line");
        assert!(
            line[3] > 40.0,
            "the sentence wraps over more than one line: {line:?}"
        );
        assert!(texts(&runtime).contains(
            &"The error indicates a settings read failure in lifecycle.ts when the server boots \
              without its settings file, so the loader falls back to its defaults and the file \
              watcher never starts on the host."
                .to_owned()
        ));
        runtime.click("turn/think/row");
        settle(&mut runtime);
        assert!(
            runtime.presented("turn/think/thought").is_some(),
            "a press still opens the whole thought"
        );
    }

    fn failed_subagent() -> SubagentCard {
        SubagentCard {
            id: "sub".into(),
            title: "Fix CI".into(),
            driver: "codex".into(),
            state: SubagentState::Failed,
            detail: Some("Lint failed in ci.yml".into()),
            started_at: Some(0),
            completed_at: Some(42_000),
            child_thread_id: None,
            provider_instance_id: "codex".into(),
            remote: None,
        }
    }

    fn subagent_view(app: &App, _: &mut Cx<App>) -> El {
        timeline_of(
            app,
            &[ask("ask"), TimelineEntry::Subagent(failed_subagent())],
        )
    }

    #[test]
    fn a_subagent_reads_its_title_result_status_and_time() {
        assert_eq!(failed_subagent().elapsed_ms(1_000_000), Some(42_000));
        let runtime = runtime_of(subagent_view);
        let shown = texts(&runtime);
        for words in ["Fix CI", "Lint failed in ci.yml", "Failed", "42s"] {
            assert!(shown.contains(&words.to_owned()), "{words}: {shown:?}");
        }
        assert!(runtime.presented("turn/sub/dot").is_some());
    }

    #[test]
    fn copy_swaps_its_glyph_for_a_check_and_back() {
        let clipboard = rune::clipboard::memory();
        let mut runtime = runtime();
        runtime.use_clipboard(&clipboard);
        assert!(runtime.presented("code/reply/0/copy/t3-copy").is_some());
        runtime.click("code/reply/0/copy");
        settle(&mut runtime);
        assert!(
            runtime.presented("code/reply/0/copy/t3-check").is_some(),
            "the check"
        );
        assert!(
            runtime.presented("code/reply/0/copy/t3-copy").is_none(),
            "the copy glyph left"
        );
        for _ in 0..90 {
            runtime.frame(1.0 / 60.0);
        }
        assert!(
            runtime.presented("code/reply/0/copy/t3-copy").is_some(),
            "and returns"
        );
    }

    #[test]
    fn a_reply_reads_its_time_on_a_day_aware_twelve_hour_clock() {
        // 2026-12-08T18:02:00Z, read on a UTC clock.
        let at = 1_796_752_920_000;
        let hour = 3_600_000;
        assert_eq!(super::clock_label(at, at + hour, Some(0)), "6:02 PM");
        assert_eq!(super::clock_label(at - 18 * hour, at, Some(0)), "12:02 AM");
        assert_eq!(
            super::clock_label(at, at + 24 * hour, Some(0)),
            "yesterday at 6:02 PM"
        );
        assert_eq!(
            super::clock_label(at, at + 72 * hour, Some(0)),
            "12/8 6:02 PM"
        );
        assert_eq!(
            super::clock_label(at, at + 400 * 24 * hour, Some(0)),
            "12/8/2026 6:02 PM"
        );
        assert_eq!(
            super::clock_label(at, at + 4 * hour, Some(-5 * 3600)),
            "1:02 PM",
            "the clock's own zone"
        );
    }

    #[test]
    fn panel_sizes_start_at_the_web_defaults_and_drag_within_bounds() {
        let mut ui = TimelineUiState::default();
        assert!(close(ui.terminal_height(), 280.0));
        ui.set_terminal_height(10.0);
        assert!(close(ui.terminal_height(), 140.0), "the shortest drawer");
        ui.set_terminal_height(900.0);
        assert!(close(ui.terminal_height(), 520.0), "the tallest drawer");
        assert!(ui.set_scrolled_up(true), "a change");
        assert!(!ui.set_scrolled_up(true), "no change");
        assert!(
            ui.scrolled_up() && !ui.shows_scroll_to_end(),
            "the pill waits for a poll"
        );
        assert!(ui.tick(0.0, &mut Tx::default()), "the poll redraws");
        assert!(ui.shows_scroll_to_end());
        assert!(!ui.tick(0.0, &mut Tx::default()), "once");
    }

    mod history {
        use rune::{Cursor, Env, Runtime};
        use serde_json::{Value, json};
        use t3_client_runtime::StoreHandle;
        use t3_client_runtime::wire::{ShellStreamItem, ThreadHistoryPage};
        use tokio::sync::mpsc;

        use crate::app::{App, Link, UiCommand};

        fn sample(schema: &str, name: &str) -> Value {
            let golden = t3_parity_harness::load_golden_json("contracts/orchestration_v2.json");
            golden["schemas"][schema]["samples"]
                .as_array()
                .and_then(|samples| samples.iter().find(|sample| sample["name"] == name))
                .map(|sample| sample["output"].clone())
                .expect("a golden sample")
        }

        fn rows(ids: &[String]) -> Vec<Value> {
            ids.iter()
                .enumerate()
                .map(|(position, id)| {
                    json!({
                        "position": position,
                        "visibility": "local",
                        "sourceThreadId": "t1",
                        "sourceItemId": id,
                        "item": {
                            "id": id, "threadId": "t1", "runId": null, "nodeId": null,
                            "providerThreadId": null, "providerTurnId": null,
                            "nativeItemRef": { "driver": "codex", "nativeId": null, "strength": "none" },
                            "parentItemId": null,
                            "ordinal": id.trim_start_matches('i').parse::<u64>().unwrap_or(0),
                            "status": "completed", "title": null, "startedAt": null,
                            "completedAt": null, "updatedAt": "2026-12-07T10:00:00.000Z",
                            "createdBy": "user", "creationSource": "web", "type": "user_message",
                            "messageId": format!("message-{id}"), "inputIntent": "turn_start",
                            "text": format!("Prompt {id}"), "attachments": [],
                        },
                    })
                })
                .collect()
        }

        fn ids(range: std::ops::RangeInclusive<u32>) -> Vec<String> {
            range.map(|ordinal| format!("i{ordinal}")).collect()
        }

        /// A live shell holding thread `t1`, whose bounded window is prompts 20 to 31 with
        /// earlier turns before `cur-1`.
        fn store() -> StoreHandle {
            let mut thread = sample("OrchestrationV2ThreadShell", "composedA");
            for (key, value) in [
                ("id", json!("t1")),
                ("projectId", json!("p1")),
                ("title", json!("Long thread")),
                ("status", json!("idle")),
                (
                    "lineage",
                    json!({ "parentThreadId": null, "rootThreadId": "t1" }),
                ),
                ("worktreePath", Value::Null),
                ("settledOverride", Value::Null),
                ("settledAt", Value::Null),
                ("archivedAt", Value::Null),
                ("deletedAt", Value::Null),
            ] {
                thread[key] = value;
            }
            let mut project = sample("OrchestrationProjectShell", "sample0");
            project["id"] = json!("p1");
            project["workspaceRoot"] = json!("/w/long");
            let shell = ShellStreamItem::decode(&json!({
                "kind": "snapshot",
                "snapshot": {
                    "schemaVersion": 1, "snapshotSequence": 3, "threads": [thread],
                    "archivedThreads": [], "projects": [project],
                }
            }))
            .expect("a shell snapshot");
            let mut projection = sample("OrchestrationV2ThreadProjection", "withTurnItems");
            projection["thread"]["id"] = json!("t1");
            let window = rows(&ids(20..=31));
            projection["turnItems"] = window.iter().map(|row| row["item"].clone()).collect();
            projection["visibleTurnItems"] = json!(window);
            projection["runs"] = json!([]);
            projection["runtimeRequests"] = json!([]);
            let snapshot = serde_json::from_value(json!({
                "snapshotSequence": 3, "projection": projection,
                "historyCursor": "cur-1", "hasMoreHistory": true,
            }))
            .expect("a bounded snapshot");
            let store = StoreHandle::new();
            store.update(|state| {
                state.apply_shell_item(shell);
                state.set_connection(t3_client_runtime::store::ConnectionStatus::Live);
                state.set_thread_snapshot(snapshot);
            });
            store
        }

        fn page(range: std::ops::RangeInclusive<u32>, next: Option<&str>) -> ThreadHistoryPage {
            serde_json::from_value(json!({
                "snapshotSequence": 3, "items": rows(&ids(range)),
                "nextCursor": next, "hasMoreHistory": next.is_some(),
            }))
            .expect("a history page")
        }

        fn settle(runtime: &mut Runtime<App>) {
            for _ in 0..60 {
                runtime.frame(1.0 / 60.0);
            }
        }

        fn top(runtime: &Runtime<App>, key: &str) -> f32 {
            runtime
                .presented(key)
                .unwrap_or_else(|| panic!("{key} is on screen"))
                .0[1]
        }

        /// Points at `key` where it shows and presses it (`Runtime::click` aims at its unscrolled
        /// layout box).
        fn press(runtime: &mut Runtime<App>, key: &str) {
            let [x, y, w, h] = runtime
                .presented(key)
                .unwrap_or_else(|| panic!("{key} is on screen"))
                .0;
            let (x, y) = (x + w / 2.0, y + h / 2.0);
            runtime.pointer_move(x, y);
            runtime.frame(1.0 / 60.0);
            runtime.pointer_down(x, y);
            runtime.frame(1.0 / 60.0);
            runtime.pointer_up(x, y);
            runtime.frame(1.0 / 60.0);
        }

        fn shows(runtime: &Runtime<App>, wanted: &str) -> bool {
            runtime
                .elements()
                .into_iter()
                .any(|element| element.opacity > 0.01 && element.text.as_deref() == Some(wanted))
        }

        #[test]
        fn load_earlier_turns_sits_atop_the_timeline_and_prepends_older_turns_in_place() {
            let store = store();
            let (commands, mut sent) = mpsc::unbounded_channel();
            let link = Link {
                commands,
                waker: std::sync::Arc::default(),
                favicons: None,
                attachment_images: None,
            };
            let app_store = store.clone();
            let mut runtime = crate::app()
                .init(move || App::new(app_store, Some(link), 1_796_649_600_000))
                .headless_runtime((1200.0, 700.0), Env::new(true, 1.0));
            runtime.frame(0.0);
            runtime.click("thread/t1");
            settle(&mut runtime);
            while sent.try_recv().is_ok() {}

            // The window opens at its end; the control waits above its oldest turn.
            assert!(
                top(&runtime, "timeline/history/load") < top(&runtime, "timeline"),
                "scrolled away at first"
            );
            for _ in 0..40 {
                runtime.wheel(700.0, 300.0, 600.0);
                runtime.frame(1.0 / 60.0);
            }
            settle(&mut runtime);
            assert!(shows(&runtime, "Load earlier turns"));
            assert!(
                top(&runtime, "timeline/history/load") < top(&runtime, "turn/i20"),
                "above the oldest turn"
            );
            press(&mut runtime, "timeline/history/load");
            assert_eq!(runtime.cursor(), Cursor::Pointer);
            assert_eq!(
                sent.try_recv().expect("a command"),
                UiCommand::LoadEarlierHistory {
                    thread_id: "t1".into()
                }
            );
            // The runtime thread takes the cursor; the control waits for the page.
            assert_eq!(
                store
                    .update(|state| state.begin_history_load("t1"))
                    .as_deref(),
                Some("cur-1")
            );
            settle(&mut runtime);
            assert!(shows(&runtime, "Loading earlier turns…"));
            press(&mut runtime, "timeline/history/load");
            assert!(sent.try_recv().is_err(), "no second load while one runs");

            let anchored = top(&runtime, "turn/i20");
            store.update(|state| {
                state.prepend_history_page("t1", "cur-1", page(10..=19, None), false)
            });
            settle(&mut runtime);
            assert!(
                runtime.presented("turn/i10").is_some() && runtime.presented("turn/i19").is_some(),
                "the older turns render"
            );
            assert!(
                top(&runtime, "turn/i19") < top(&runtime, "turn/i20"),
                "above the turns that were there"
            );
            assert!(
                (top(&runtime, "turn/i20") - anchored).abs() < 1.0,
                "the turn that was first holds its place: {} vs {anchored}",
                top(&runtime, "turn/i20")
            );
            assert!(
                runtime.presented("timeline/history/load").is_none(),
                "the whole thread is loaded"
            );
            assert!(!shows(&runtime, "Load earlier turns"));
        }
    }
}
