//! Pieces the standalone panels (git, MCP, keybindings, environments) share: the [`Bind`] that
//! connects a panel to whatever state hosts it, and the pills, banners and fields they draw.

use rune::{Align, Color, El, Icon, TextEdit, col, el, row, text};
use rune_kit::TextInput;

use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::{ButtonLook, button, glyph};

macro_rules! lucide {
    ($name:ident, $id:literal, $body:literal) => {
        #[doc = concat!("Lucide `", $id, "`.")]
        pub static $name: Icon = Icon {
            name: concat!("t3-", $id),
            view: 24.0,
            body: concat!(
                r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
                $body,
                "</g>"
            ),
        };
    };
}

lucide!(
    ARROW_DOWN,
    "arrow-down",
    r#"<path d="M12 5v14"/><path d="m19 12-7 7-7-7"/>"#
);
lucide!(
    GIT_PULL_REQUEST,
    "git-pull-request",
    r#"<circle cx="18" cy="18" r="3"/><circle cx="6" cy="6" r="3"/><path d="M13 6h3a2 2 0 0 1 2 2v7"/><path d="M6 9v12"/>"#
);
lucide!(
    GIT_COMMIT,
    "git-commit-horizontal",
    r#"<circle cx="12" cy="12" r="3"/><path d="M3 12h6"/><path d="M15 12h6"/>"#
);
lucide!(
    SERVER,
    "server",
    r#"<rect width="20" height="8" x="2" y="2" rx="2"/><rect width="20" height="8" x="2" y="14" rx="2"/><path d="M6 6h.01"/><path d="M6 18h.01"/>"#
);
lucide!(
    PLUG,
    "plug",
    r#"<path d="M12 22v-5"/><path d="M9 8V2"/><path d="M15 8V2"/><path d="M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8Z"/>"#
);
lucide!(
    KEYBOARD,
    "keyboard",
    r#"<path d="M10 8h.01"/><path d="M12 12h.01"/><path d="M14 8h.01"/><path d="M16 12h.01"/><path d="M18 8h.01"/><path d="M6 8h.01"/><path d="M7 16h10"/><path d="M8 12h.01"/><rect width="20" height="16" x="2" y="4" rx="2"/>"#
);
lucide!(
    LINK,
    "link",
    r#"<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>"#
);
lucide!(
    LAPTOP,
    "laptop",
    r#"<path d="M18 5a2 2 0 0 1 2 2v8.526a2 2 0 0 0 .212.897l1.068 2.127a1 1 0 0 1-.9 1.45H3.62a1 1 0 0 1-.9-1.45l1.068-2.127A2 2 0 0 0 4 15.526V7a2 2 0 0 1 2-2z"/><path d="M20.054 15.987H3.946"/>"#
);
lucide!(
    TRIANGLE_ALERT,
    "triangle-alert",
    r#"<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"/><path d="M12 9v4"/><path d="M12 17h.01"/>"#
);
lucide!(
    LOCK,
    "lock",
    r#"<rect width="18" height="11" x="3" y="11" rx="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/>"#
);
lucide!(
    GLOBE,
    "globe",
    r#"<circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20"/><path d="M2 12h20"/>"#
);

/// How a panel reaches the state that hosts it: where its model lives, and where its actions go.
///
/// A panel's own state (filters, drafts, what is expanded) lives in its model; everything else is
/// an action the host dispatches, after the model's `reduce` has taken what it handles itself.
pub struct Bind<S, M, A> {
    /// The panel's model inside the host state.
    pub model: fn(&mut S) -> &mut M,
    /// Where the panel's actions go.
    pub dispatch: fn(&mut S, A),
}

impl<S, M, A> Clone for Bind<S, M, A> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S, M, A> Copy for Bind<S, M, A> {}

impl<S: 'static, M: 'static, A: Clone + 'static> Bind<S, M, A> {
    /// A press handler that dispatches `action`.
    pub fn send(self, action: A) -> impl Fn(&mut S) + 'static {
        move |state: &mut S| (self.dispatch)(state, action.clone())
    }

    /// A text field over the model's `field`.
    pub fn field(
        self,
        current: &TextEdit,
        field: fn(&mut M) -> &mut TextEdit,
        placeholder: &str,
        label: &str,
    ) -> TextInput {
        TextInput::new(current)
            .placeholder(placeholder.to_owned())
            .label(label.to_owned())
            .width(None)
            .on_edit(move |state: &mut S| field((self.model)(state)))
    }
}

/// `control` pressing `press` when `enabled`, dimmed and out of reach otherwise.
pub fn when_enabled<S: 'static>(
    control: El,
    enabled: bool,
    press: impl Fn(&mut S) + 'static,
) -> El {
    if enabled {
        control.on_press(press)
    } else {
        control.disabled(true).opacity(0.5)
    }
}

/// A text button (see [`button`]) that sends `press` when `enabled`.
pub fn action_button<S: 'static>(
    key: &str,
    label: &str,
    look: ButtonLook,
    enabled: bool,
    press: impl Fn(&mut S) + 'static,
    palette: &Palette,
) -> El {
    when_enabled(button(key, label, look, palette), enabled, press)
}

/// A compact outlined button led by a glyph (`↓ Pull`); the caller attaches its press.
pub fn glyph_button(key: &str, label: &str, glyph_icon: &'static Icon, palette: &Palette) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(7.0)
        .border(
            1.0,
            if palette.dark {
                palette.input
            } else {
                palette.border
            },
        )
        .hover(palette.accent)
        .child(glyph(glyph_icon, 14.0, palette.muted))
        .child(
            text(label.to_owned())
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        )
}

/// A rounded tag: `ink` on its own 12% tint.
pub fn pill(key: Option<String>, words: &str, ink: Color) -> El {
    let mut tag = row()
        .h(20.0)
        .px(7.0)
        .center()
        .radius(10.0)
        .fill(ink.alpha(0.12))
        .child(text(words.to_owned()).font(type_::SMALL_MEDIUM).color(ink));
    if let Some(key) = key {
        tag = tag.key(key);
    }
    tag
}

/// A quiet outlined tag for neutral facts (a transport, a `when` context).
pub fn tag(words: &str, mono: bool, palette: &Palette) -> El {
    row()
        .h(20.0)
        .min_w(0.0)
        .shrink()
        .px(6.0)
        .center()
        .radius(5.0)
        .border(1.0, palette.border)
        .child(
            text(words.to_owned())
                .font(if mono {
                    type_::MONO_SMALL
                } else {
                    type_::SMALL
                })
                .color(palette.muted)
                .truncate()
                .min_w(0.0),
        )
}

/// A 6-point status dot.
pub fn dot(ink: Color) -> El {
    el().size(6.0, 6.0).radius(3.0).fill(ink)
}

/// A pill led by a status dot (`● Live`).
pub fn status_pill(key: Option<String>, words: &str, ink: Color) -> El {
    let mut tag = row()
        .h(22.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(11.0)
        .fill(ink.alpha(0.12))
        .child(dot(ink))
        .child(text(words.to_owned()).font(type_::SMALL_MEDIUM).color(ink));
    if let Some(key) = key {
        tag = tag.key(key);
    }
    tag
}

/// How loud a banner is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Something to know.
    Info,
    /// Something that may surprise.
    Warning,
    /// Something failed.
    Error,
}

/// A tinted, outlined message across the panel: a glyph, a title and a detail.
pub fn banner(key: &str, tone: Tone, title: &str, detail: &str, palette: &Palette) -> El {
    let (ink, glyph_icon) = match tone {
        Tone::Info => (palette.info, &icons::INFO),
        Tone::Warning => (palette.warning, &TRIANGLE_ALERT),
        Tone::Error => (palette.error, &icons::CIRCLE_X),
    };
    row()
        .key(key.to_owned())
        .role(if tone == Tone::Error {
            "alert"
        } else {
            "status"
        })
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .radius(metrics::RADIUS_MD)
        .fill(ink.alpha(if palette.dark { 0.08 } else { 0.06 }))
        .border(1.0, ink.alpha(0.28))
        .child(glyph(glyph_icon, 15.0, ink).mt(1.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title.to_owned())
                        .font(type_::SMALL_MEDIUM)
                        .color(palette.foreground)
                        .wrap(),
                )
                .child(
                    text(detail.to_owned())
                        .font(type_::SMALL)
                        .color(palette.muted)
                        .wrap(),
                ),
        )
}

/// A panel's 52-point title bar: glyph, title, subtitle, then `trailing` at the right.
pub fn header(
    key: &str,
    glyph_icon: &'static Icon,
    title: &str,
    subtitle: &str,
    trailing: Vec<El>,
    palette: &Palette,
) -> El {
    let title = text(title.to_owned())
        .font(type_::BODY_MEDIUM)
        .color(palette.foreground);
    // Without a subtitle the title takes the free space, so nothing collapses to zero width.
    let (title, subtitle) = if subtitle.is_empty() {
        (title.grow(1.0), None)
    } else {
        let subtitle = text(subtitle.to_owned())
            .font(type_::SMALL)
            .color(palette.secondary)
            .truncate()
            .grow(1.0)
            .shrink();
        (title, Some(subtitle))
    };
    row()
        .key(key.to_owned())
        .w_full()
        .h(metrics::TOPBAR_HEIGHT)
        .px(20.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(glyph(glyph_icon, 16.0, palette.muted))
        .child(title)
        .children(subtitle)
        .children(trailing)
}

/// A quiet section label with an optional count after it.
pub fn section(title: &str, count: Option<usize>, palette: &Palette) -> El {
    let mut label = row().gap(6.0).center_y().child(
        text(title.to_owned())
            .font(type_::LABEL)
            .color(palette.muted),
    );
    if let Some(count) = count {
        label = label.child(
            text(count.to_string())
                .font(type_::SMALL)
                .color(palette.secondary),
        );
    }
    label
}

/// The centred message of a panel with nothing to show, and an optional call to action.
pub fn empty_state(
    key: &str,
    glyph_icon: &'static Icon,
    title: &str,
    detail: &str,
    action: Option<El>,
    palette: &Palette,
) -> El {
    let mut block = col()
        .key(key.to_owned())
        .w_full()
        .max_w(420.0)
        .gap(8.0)
        .items_center()
        .child(
            el().size(40.0, 40.0)
                .radius(10.0)
                .center()
                .fill(palette.foreground.alpha(0.06))
                .child(glyph(glyph_icon, 20.0, palette.muted)),
        )
        .child(
            text(title.to_owned())
                .font(type_::TITLE)
                .color(palette.foreground)
                .mt(4.0),
        )
        .child(
            text(detail.to_owned())
                .font(type_::BODY)
                .color(palette.muted)
                .wrap()
                .align(Align::Center),
        );
    if let Some(action) = action {
        block = block.child(action.mt(8.0));
    }
    col().w_full().grow(1.0).center().padding(32.0).child(block)
}

/// `+12 −3`, each muted when zero.
pub fn line_counts(additions: u32, deletions: u32, palette: &Palette) -> El {
    let ink = |count: u32, color: Color| if count > 0 { color } else { palette.secondary };
    row()
        .gap(6.0)
        .child(
            text(format!("+{additions}"))
                .font(type_::MONO_SMALL)
                .color(ink(additions, palette.addition)),
        )
        .child(
            text(format!("-{deletions}"))
                .font(type_::MONO_SMALL)
                .color(ink(deletions, palette.deletion)),
        )
}

/// The outlined surface panels group content in.
pub fn card(key: String, palette: &Palette) -> El {
    col()
        .key(key)
        .w_full()
        .radius(metrics::RADIUS_LG)
        .fill(palette.card)
        .border(1.0, palette.border)
}

/// Whether `needle` (already lowercased and trimmed) is in any of `haystacks`, ignoring case.
#[must_use]
pub fn matches(needle: &str, haystacks: &[&str]) -> bool {
    needle.is_empty()
        || haystacks
            .iter()
            .any(|haystack| haystack.to_lowercase().contains(needle))
}

/// A field's text, trimmed and lowercased for matching.
#[must_use]
pub fn query(edit: &TextEdit) -> String {
    edit.text.trim().to_lowercase()
}
