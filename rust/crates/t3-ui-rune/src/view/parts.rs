//! Pieces the standalone panels (git, MCP, keybindings, environments) share: the [`Bind`] that
//! connects a panel to whatever state hosts it, and the pills, banners and fields they draw.

use rune::{Align, Color, El, Icon, Shadow, TextEdit, col, el, row, text};
use rune_kit::TextInput;

use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::{ButtonLook, button, button_chrome, glyph};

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
    SUN,
    "sun",
    r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.93 4.93 1.41 1.41"/><path d="m17.66 17.66 1.41 1.41"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.34 17.66-1.41 1.41"/><path d="m19.07 4.93-1.41 1.41"/>"#
);
lucide!(
    MOON,
    "moon",
    r#"<path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/>"#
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
        control.disabled(true).opacity(0.64)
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
    let control = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(metrics::CONTROL_HEIGHT_SM)
        .px(9.0)
        .gap(6.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
        .press_scale(0.97)
        .child(glyph(glyph_icon, 14.0, palette.icon_muted))
        .child(
            text(label.to_owned())
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        );
    button_chrome(control, ButtonLook::Outline, palette)
}

/// A badge (`ui/badge.tsx`, a tone variant): `ink` on its own tint, `rounded-sm`.
pub fn pill(key: Option<String>, words: &str, ink: Color) -> El {
    let mut tag = row()
        .h(20.0)
        .min_w(20.0)
        .px(6.0)
        .center()
        .radius(metrics::RADIUS_SM)
        .fill(ink.alpha(0.12))
        .child(text(words.to_owned()).font(type_::SMALL_MEDIUM).color(ink));
    if let Some(key) = key {
        tag = tag.key(key);
    }
    tag
}

/// A quiet outlined badge for neutral facts (a transport, a `when` context): `outline`.
pub fn tag(words: &str, mono: bool, palette: &Palette) -> El {
    row()
        .h(20.0)
        .min_w(0.0)
        .shrink()
        .px(6.0)
        .center()
        .radius(metrics::RADIUS_SM)
        .fill(if palette.dark {
            palette.input.alpha(palette.input.a * 0.32)
        } else {
            palette.background
        })
        .border(1.0, palette.input)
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

/// A badge led by a status dot (`● Live`).
pub fn status_pill(key: Option<String>, words: &str, ink: Color) -> El {
    let mut tag = row()
        .h(22.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(11.0)
        .fill(ink.alpha(0.1))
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

/// An alert (`ui/alert.tsx`) across the panel: a glyph, a title and a detail, `rounded-xl`,
/// the tone's surface inside its 32% outline.
pub fn banner(key: &str, tone: Tone, title: &str, detail: &str, palette: &Palette) -> El {
    let (icon_ink, title_ink, detail_ink, surface, outline, glyph_icon) = match tone {
        Tone::Info => (
            palette.info,
            palette.foreground,
            palette.muted,
            palette.info.alpha(0.04),
            palette.info.alpha(0.32),
            &icons::INFO,
        ),
        Tone::Warning => (
            palette.warning,
            palette.warning,
            palette.warning.alpha(0.8),
            palette.warning_surface,
            palette.warning.alpha(0.32),
            &TRIANGLE_ALERT,
        ),
        Tone::Error => (
            palette.error,
            palette.error,
            palette.error.alpha(0.8),
            palette.error_surface,
            palette.error.alpha(0.32),
            &icons::CIRCLE_X,
        ),
    };
    row()
        .key(key.to_owned())
        .role(if tone == Tone::Error {
            "alert"
        } else {
            "status"
        })
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(metrics::RADIUS_LG)
        .fill(surface)
        .border(1.0, outline)
        .child(glyph(glyph_icon, 16.0, icon_ink).mt(2.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title.to_owned())
                        .font(type_::BODY_MEDIUM)
                        .color(title_ink)
                        .wrap(),
                )
                .child(
                    text(detail.to_owned())
                        .font(type_::BODY)
                        .color(detail_ink)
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

/// The centred message of a panel with nothing to show (`ui/empty.tsx`): an outlined icon
/// tile, a title, a muted line and an optional call to action.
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
        .max_w(384.0)
        .items_center()
        .child(
            el().size(36.0, 36.0)
                .radius(metrics::RADIUS_MD - 2.0)
                .center()
                .fill(palette.card)
                .border(1.0, palette.border)
                .shadow(1.0, 2.0, Color::BLACK.alpha(0.05))
                .child(glyph(glyph_icon, 18.0, palette.foreground))
                .mb(24.0),
        )
        .child(
            text(title.to_owned())
                .font(type_::HEADING)
                .color(palette.foreground),
        )
        .child(
            text(detail.to_owned())
                .font(type_::BODY)
                .color(palette.muted)
                .wrap()
                .align(Align::Center)
                .mt(4.0),
        );
    if let Some(action) = action {
        block = block.child(action.mt(16.0));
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

/// The outlined surface panels group content in (`SettingsGroup`): `rounded-xl`, the card at
/// 40% inside a 60% hairline, with the faint control drop.
pub fn card(key: String, palette: &Palette) -> El {
    col()
        .key(key)
        .w_full()
        .radius(metrics::RADIUS_LG)
        .fill(palette.card.alpha(palette.card.a * 0.4))
        .border(1.0, palette.hairline(0.6))
        .box_shadow(Shadow {
            y: 1.0,
            blur: 2.0,
            color: Color::BLACK.alpha(0.05),
            ..Shadow::default()
        })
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

/// `color` at `factor` of its own opacity, as Tailwind's `/60` scales a translucent token.
pub fn fade(color: Color, factor: f32) -> Color {
    color.alpha(color.a * factor)
}

/// How a [`badge`] reads: the web `Badge`'s tinted variants, or its outline.
#[derive(Debug, Clone, Copy)]
pub enum Badge {
    /// `ink` on its own 8% tint (16% in the dark).
    Tint(Color),
    /// A neutral outlined fact.
    Outline,
}

/// The web's `Badge`: 18 points tall with 4-point corners, never a rounded pill.
pub fn badge(key: Option<String>, words: &str, look: Badge, palette: &Palette) -> El {
    let (fill, ink) = match look {
        Badge::Tint(ink) => (ink.alpha(if palette.dark { 0.16 } else { 0.08 }), ink),
        Badge::Outline => (
            if palette.dark {
                fade(palette.input, 0.32)
            } else {
                palette.background
            },
            palette.foreground,
        ),
    };
    let mut chip = row()
        .h(18.0)
        .px(5.0)
        .gap(4.0)
        .center_y()
        .radius(4.0)
        .fill(fill)
        .child(text(words.to_owned()).font(type_::SMALL_MEDIUM).color(ink));
    if matches!(look, Badge::Outline) {
        chip = chip.border(1.0, palette.input);
    }
    if let Some(key) = key {
        chip = chip.key(key);
    }
    chip
}

/// A tinted [`badge`] led by a status dot (`● Live`).
pub fn dot_badge(key: Option<String>, words: &str, ink: Color, palette: &Palette) -> El {
    let chip = row()
        .h(18.0)
        .pl(5.0)
        .pr(6.0)
        .gap(5.0)
        .center_y()
        .radius(4.0)
        .fill(ink.alpha(if palette.dark { 0.16 } else { 0.08 }))
        .child(dot(ink))
        .child(text(words.to_owned()).font(type_::SMALL_MEDIUM).color(ink));
    match key {
        Some(key) => chip.key(key),
        None => chip,
    }
}

/// The web's `SettingsSection` heading: a semibold title, an optional muted line under it, and
/// `trailing` at the right, inset to line up with the rows below.
pub fn heading(
    title: &str,
    description: Option<&str>,
    trailing: Option<El>,
    palette: &Palette,
) -> El {
    col()
        .w_full()
        .px(16.0)
        .gap(2.0)
        .child(
            row()
                .w_full()
                .min_h(28.0)
                .gap(12.0)
                .center_y()
                .child(
                    text(title.to_owned())
                        .font(type_::TITLE)
                        .color(palette.foreground)
                        .truncate()
                        .grow(1.0)
                        .shrink(),
                )
                .children(trailing),
        )
        .children(description.map(|line| {
            text(line.to_owned())
                .font(type_::SMALL)
                .color(palette.muted)
                .wrap()
        }))
}

/// The web's grouped `SettingsGroup`: a faint card whose rows a hairline divides.
pub fn group(key: String, rows: Vec<El>, palette: &Palette) -> El {
    let divider = fade(palette.border, 0.5);
    let mut surface = col()
        .key(key)
        .w_full()
        .radius(metrics::RADIUS_LG)
        .fill(fade(palette.card, 0.4))
        .border(1.0, fade(palette.border, 0.6))
        .clip_rounded(metrics::RADIUS_LG);
    if !palette.dark {
        surface = surface.shadow(1.0, 2.0, Color::BLACK.alpha(0.05));
    }
    for (index, item) in rows.into_iter().enumerate() {
        surface = surface.child(if index == 0 {
            item
        } else {
            item.border_sides([1.0, 0.0, 0.0, 0.0], divider)
        });
    }
    surface
}
