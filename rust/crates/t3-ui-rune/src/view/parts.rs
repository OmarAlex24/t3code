//! Pieces the standalone panels (git, MCP, keybindings, environments) share: the [`Bind`] that
//! connects a panel to whatever state hosts it, the pills, banners and fields they draw, and the
//! window's hover tooltips.

use rune::{
    Align, Color, Cursor, El, HasPopup, Icon, Shadow, Side, Spring, TextEdit, Tx, col, el, row,
    text,
};
use rune_kit::TextInput;

use crate::app::{ActiveTooltip, App};
use crate::theme::{Palette, metrics, type_};
use crate::view::{ButtonLook, button, button_chrome, glyph, kbd};
use crate::{icons, motion};

/// How long the pointer rests on a control before its tooltip shows (`TooltipProvider`'s delay).
pub const TOOLTIP_DELAY: std::time::Duration = std::time::Duration::from_millis(400);
/// `TooltipPopup`'s `max-w-80`.
const TOOLTIP_MAX_WIDTH: f32 = 320.0;
/// `TooltipPopup`'s `sideOffset`.
const TOOLTIP_GAP: f32 = 4.0;

/// A hover tooltip (`ui/tooltip.tsx`) on `control`: once the pointer has rested on it for
/// [`TOOLTIP_DELAY`] (one scheduled wake, nothing while idle), `words` and the `shortcut`
/// keycap (written the portable way, `Ctrl N`) float above it in the window's top layer
/// ([`tooltip_layer`]) until the pointer leaves. It anchors to `control`'s key, so an unkeyed
/// control is returned as it was; it takes the control's hover handler, so wrap a child of a
/// control that has its own.
pub fn tooltip(control: El, words: impl Into<String>, shortcut: Option<&str>) -> El {
    let Some(target) = control.key_ref().map(str::to_owned) else {
        return control;
    };
    let tip = ActiveTooltip {
        target,
        text: words.into(),
        shortcut: shortcut.map(str::to_owned),
    };
    control
        .on_hover_change(move |app: &mut App, inside: bool, tx: &mut Tx| {
            tx.local_only();
            if inside {
                app.tooltip = Some(tip.clone());
            } else if app
                .tooltip
                .as_ref()
                .is_some_and(|shown| shown.target == tip.target)
            {
                app.tooltip = None;
            }
        })
        .hover_delays(TOOLTIP_DELAY, std::time::Duration::ZERO)
}

/// The tooltip showing (`TooltipPopup`): the popover pill above its control, flipped below it
/// and kept inside the window where it does not fit, the words in `text-xs` then the keycap.
/// It takes no input, so the pointer reaches what is under it.
pub fn tooltip_layer(tip: &ActiveTooltip, palette: &Palette) -> El {
    let pill = row()
        .key("tooltip")
        .role("tooltip")
        .label(tip.text.clone())
        .max_w(TOOLTIP_MAX_WIDTH)
        .px(8.0)
        .py(4.0)
        .gap(6.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .fill(palette.popover)
        .border(1.0, palette.border)
        .shadow(
            4.0,
            6.0,
            Color::BLACK.alpha(if palette.dark { 0.24 } else { 0.05 }),
        )
        .child(
            text(tip.text.clone())
                .font(palette.ui(type_::SMALL))
                .color(palette.foreground)
                .wrap()
                .shrink()
                .min_w(0.0),
        )
        .children(tip.shortcut.as_deref().map(|keys| kbd(keys, palette)))
        .anchored(tip.target.clone(), Side::Top, Align::Center, TOOLTIP_GAP);
    motion::popover_surface(pill, Side::Top, Align::Center)
}

pub use crate::icons::{
    ARROW_DOWN, GIT_COMMIT, GIT_PULL_REQUEST, GLOBE, KEYBOARD, LAPTOP, LINK, LOCK, MOON, PLUG,
    SERVER, SUN, TRIANGLE_ALERT,
};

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

/// `control` pressing `press` under the pointing hand when `enabled`; dimmed, out of reach and
/// under `not-allowed` otherwise (`aria-disabled:cursor-not-allowed aria-disabled:opacity-64`).
pub fn when_enabled<S: 'static>(
    control: El,
    enabled: bool,
    press: impl Fn(&mut S) + 'static,
) -> El {
    if enabled {
        control.on_press(press).cursor(Cursor::Pointer)
    } else {
        control
            .disabled(true)
            .opacity(0.64)
            .cursor(Cursor::NotAllowed)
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
        .child(glyph(glyph_icon, 14.0, palette.icon_muted))
        .child(
            text(label.to_owned())
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        );
    button_chrome(control, ButtonLook::Outline, palette)
}

/// `ui/switch.tsx`'s pill for a `thumb`-point thumb (`--thumb-size` less 2): the action colour
/// when on and the `--input` track when off, the thumb sliding across in 150 ms as the track
/// recolours over 200 ms ([`motion::SWITCH_THUMB`], [`motion::SWITCH_TRACK`]).
fn switch_track(key: &str, checked: bool, thumb: f32, palette: &Palette) -> El {
    let knob = el()
        .key(format!("{key}/thumb"))
        .size(thumb, thumb)
        .radius(thumb / 2.0)
        .ml(if checked { thumb - 2.0 } else { 0.0 })
        .fill(if palette.dark && !checked {
            palette.muted
        } else {
            palette.background
        })
        .shadow(1.0, 2.0, Color::BLACK.alpha(0.05))
        .motion(Spring::NONE)
        .frame_motion(motion::SWITCH_THUMB);
    row()
        .key(key.to_owned())
        .size(thumb * 2.0 + 2.0, thumb + 4.0)
        .padding(2.0)
        .radius(thumb / 2.0 + 2.0)
        .center_y()
        .fill(if checked {
            palette.primary
        } else {
            palette.input
        })
        .motion(motion::SWITCH_TRACK)
        .child(knob)
}

/// `ui/switch.tsx` at desktop size: a 30×18 pill with a 14-point thumb. `label` is what
/// assistive tech reads; the caller attaches the press.
pub fn toggle_switch(key: &str, label: &str, checked: bool, palette: &Palette) -> El {
    switch_track(key, checked, 14.0, palette)
        .role("switch")
        .label(label.to_owned())
        .checked(checked)
}

/// `ui/switch.tsx` at `size="sm"` on desktop: a 26×16 pill with a 12-point thumb, drawn inside a
/// row that is itself the switch (so it takes no role of its own).
pub fn small_switch(key: &str, checked: bool, palette: &Palette) -> El {
    switch_track(key, checked, 12.0, palette)
}

/// `ui/select.tsx`'s trigger as Settings uses it (`size="sm"`): 28 points tall, `rounded-lg`,
/// the `--input` hairline around the canvas (the input at 32% on dark), the picked `value`
/// and a 14-point chevron in the muted icon ink. `label` names the setting; the caller
/// attaches the press that opens the list.
pub fn select_trigger(key: &str, label: &str, value: &str, palette: &Palette) -> El {
    row()
        .key(key.to_owned())
        .role("combobox")
        .has_popup(HasPopup::Listbox)
        .label(label.to_owned())
        .min_h(metrics::CONTROL_HEIGHT_SM)
        .min_w(144.0)
        .pl(10.0)
        .pr(6.0)
        .gap(6.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .fill(if palette.dark {
            fade(palette.input, 0.32)
        } else {
            palette.background
        })
        .border(1.0, palette.input)
        .shadow(1.0, 2.0, Color::BLACK.alpha(0.05))
        .child(
            text(value.to_owned())
                .font(type_::BODY)
                .color(palette.foreground)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(glyph(
            &icons::CHEVRON_DOWN,
            14.0,
            fade(palette.icon_muted, 0.7),
        ))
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

/// `ui/separator.tsx` across its container: a 1-point rule in `--border`.
pub fn hairline(palette: &Palette) -> El {
    el().w_full().h(1.0).fill(palette.border)
}

/// The number that opens a pull request or issue on its host (`NumberLink` in
/// `PullRequestDetailCrumbs`): medium weight in its state's ink, then the `size-2.5` external
/// link glyph.
pub fn number_link(key: &str, label: &str, ink: Color) -> El {
    row()
        .key(key.to_owned())
        .role("link")
        .label(label.to_owned())
        .gap(2.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .child(text(label.to_owned()).font(type_::SMALL_MEDIUM).color(ink))
        .child(glyph(&icons::EXTERNAL_LINK, 10.0, ink))
}

/// The repository or scope before a detail's [`number_link`]: muted, medium, truncating first.
pub fn crumb_scope(key: &str, scope: &str, palette: &Palette) -> El {
    text(scope.to_owned())
        .key(key.to_owned())
        .font(type_::SMALL_MEDIUM)
        .color(palette.muted)
        .truncate()
        .min_w(0.0)
        .shrink()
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

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use crate::app::App;
    use crate::app::tests::{app, rect};

    const DT: f64 = 1.0 / 60.0;

    fn run(runtime: &mut Runtime<App>, seconds: f64) -> bool {
        let (mut animating, mut elapsed) = (false, 0.0);
        while elapsed < seconds - 1e-9 {
            animating = runtime.frame(DT);
            elapsed += DT;
        }
        animating
    }

    #[test]
    fn a_rested_control_shows_its_tooltip_over_it_until_the_pointer_leaves() {
        let (app, _sent) = app();
        let mut runtime = crate::app()
            .init(move || app)
            .headless_runtime((1300.0, 800.0), Env::new(true, 1.0));
        run(&mut runtime, 0.5);
        let control = rect(&runtime, "sidebar/new-thread");
        runtime.pointer_move(control[0] + control[2] / 2.0, control[1] + control[3] / 2.0);
        run(&mut runtime, 0.2);
        assert!(
            runtime.presented("tooltip").is_none(),
            "a pass shorter than the delay shows nothing"
        );
        run(&mut runtime, 0.6);
        let tip = rect(&runtime, "tooltip");
        let shown = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("tooltip"))
            .expect("the tooltip");
        assert_eq!(shown.role, "tooltip");
        assert_eq!(shown.label.as_deref(), Some("New thread"));
        assert!(
            tip[1] + tip[3] <= control[1] + 0.5 || tip[1] >= control[1] + control[3] - 0.5,
            "beside the control, not over it: {tip:?} {control:?}"
        );
        assert!(tip[0] >= 0.0, "inside the window: {tip:?}");
        assert!(!run(&mut runtime, 0.3), "a shown tooltip draws no frames");

        runtime.pointer_move(700.0, 400.0);
        run(&mut runtime, 0.4);
        assert!(runtime.presented("tooltip").is_none(), "leaving hides it");
        assert!(runtime.state.tooltip.is_none());
    }
}
