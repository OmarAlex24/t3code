//! The Pull requests view (`_chat.pull-requests.tsx`): every project's pull requests from
//! `pullRequests.list`, filtered by state, sorted and searched in place, grouped as the web groups
//! them. A row opens its pull request (`pullRequests.detail`) beside a compact list, where it can
//! be read, commented on (`pullRequests.comment`) and worked on in a thread; only its own link
//! leaves for the host. Also the row, segment, menu and placeholder pieces the Issues view
//! shares, as the web's `IssueRow` shares `PullRequestListRow`.

use rune::tok::TextStyle;
use rune::{
    Align, Color, Cursor, El, HasPopup, Icon, ScrollSpec, Side, TextEdit, Tx, col, el, row, text,
};
use t3_client_runtime::utility_rpc::{
    ChecksState, Feed, Fetched, Label, Mergeability, PullRequestDetail, PullRequestEntry,
    PullRequestGroup, PullRequestList, PullRequestRef, PullRequestState, PullRequestStateFilter,
    ReviewDecision, ThreadLinks, UtilityRequest, Wake,
};
use t3_client_runtime::view_model::age_label;

use super::issues_panel::{
    Dock, LIST_WIDTH, comment_card, comment_dock, fold_heading, markdown, meta_row, selection,
    start_thread, status_pill,
};
use crate::app::{App, Panel, UiCommand};
use crate::icons;
use crate::motion;
use crate::theme::{Palette, metrics, mix_srgb, srgb, srgba, type_};
use crate::view::parts::{self, Bind, Tone, banner, empty_state, fade, line_counts, link_chip};
use crate::view::{ButtonLook, button, button_chrome, control_feel, glyph, icon_button};

/// `text-2xs`: the rows' second line.
const MICRO: TextStyle = TextStyle::new(11.0, 400.0).lh(16.0);

/// `font-mono text-xs`: a row's number.
const NUMBER: TextStyle = TextStyle::new(12.0, 400.0).lh(20.0).mono();

/// `max-w-6xl`: the page's widest column.
pub const PAGE_MAX_WIDTH: f32 = 1152.0;

/// An ink that differs per appearance: Tailwind's `text-x-600 dark:text-x-300/90`.
fn ink(palette: &Palette, light: u32, dark: u32, dark_alpha: f32) -> Color {
    if palette.dark {
        srgba(dark, dark_alpha)
    } else {
        srgb(light)
    }
}

/// `text-emerald-600 dark:text-emerald-300/90`: open, passing, approved.
pub fn open_ink(palette: &Palette) -> Color {
    ink(palette, 0x05_9669, 0x6e_e7b7, 0.9)
}

/// `text-violet-600 dark:text-violet-300/90`: merged, and an issue closed as done.
pub fn merged_ink(palette: &Palette) -> Color {
    ink(palette, 0x7c_3aed, 0xc4_b5fd, 0.9)
}

/// `text-red-600 dark:text-red-300/90`: closed without merging.
fn closed_ink(palette: &Palette) -> Color {
    ink(palette, 0xdc_2626, 0xfc_a5a5, 0.9)
}

/// `text-zinc-500 dark:text-zinc-400/80`: a draft, and an issue closed undone.
pub fn draft_ink(palette: &Palette) -> Color {
    ink(palette, 0x71_717a, 0xa1_a1aa, 0.8)
}

/// `text-amber-600 dark:text-amber-400/90`: checks still running, changes requested.
fn pending_ink(palette: &Palette) -> Color {
    ink(palette, 0xd9_7706, 0xfb_bf24, 0.9)
}

/// A pull request's state glyph and its words (`PULL_REQUEST_STATE_PRESENTATION`).
pub fn state_glyph(
    entry: &PullRequestEntry,
    palette: &Palette,
) -> (&'static Icon, Color, &'static str) {
    state_presentation(entry.state, entry.is_draft, palette)
}

/// `state` (a draft when open and `draft`) as its glyph, ink and words.
fn state_presentation(
    state: PullRequestState,
    draft: bool,
    palette: &Palette,
) -> (&'static Icon, Color, &'static str) {
    match state {
        PullRequestState::Merged => (&icons::GIT_MERGE, merged_ink(palette), "Merged"),
        PullRequestState::Closed => (
            &icons::GIT_PULL_REQUEST_CLOSED,
            closed_ink(palette),
            "Closed",
        ),
        _ if draft => (&icons::GIT_PULL_REQUEST_DRAFT, draft_ink(palette), "Draft"),
        _ => (&icons::GIT_PULL_REQUEST_ARROW, open_ink(palette), "Open"),
    }
}

/// The checks glyph (`CHECK_STATUS_PRESENTATION`): ✓ passing, ✕ failing, ● running.
fn checks_glyph(
    state: ChecksState,
    palette: &Palette,
) -> Option<(&'static Icon, Color, &'static str)> {
    match state {
        ChecksState::Passing => Some((&icons::CIRCLE_CHECK, open_ink(palette), "Checks passing")),
        ChecksState::Failing => Some((&icons::CIRCLE_X, palette.destructive, "Checks failing")),
        ChecksState::Pending => Some((&icons::CIRCLE_DOT, pending_ink(palette), "Checks running")),
        ChecksState::Unknown => None,
    }
}

/// The review glyph (`reviewDecisionPresentation`).
fn review_glyph(
    decision: ReviewDecision,
    palette: &Palette,
) -> Option<(&'static Icon, Color, &'static str)> {
    match decision {
        ReviewDecision::Approved => Some((&icons::USER_CHECK, open_ink(palette), "Approved")),
        ReviewDecision::ChangesRequested => Some((
            &icons::USER_ROUND_X,
            ink(palette, 0xd9_7706, 0xfb_bf24, 0.8),
            "Changes requested",
        )),
        ReviewDecision::ReviewRequired => Some((
            &icons::USER_ROUND,
            fade(palette.muted, 0.6),
            "Awaiting review",
        )),
        ReviewDecision::Unknown => None,
    }
}

/// A glyph with its words as tooltip and accessible name.
pub fn signal(
    key: String,
    (icon, color, words): (&'static Icon, Color, &'static str),
    size: f32,
) -> El {
    el().key(key)
        .role("img")
        .label(words.to_owned())
        .help(words.to_owned())
        .size(size, size)
        .center()
        .child(glyph(icon, size, color))
}

/// A label chip (`PullRequestLabelChip`, the `label` badge): the label's colour at 8% (12% in
/// the dark) under its name mixed 30% (45%) into the foreground; neutral without a colour.
pub fn label_chip(key: String, label: &Label, overflow: Option<usize>, palette: &Palette) -> El {
    let colour = label
        .color
        .as_deref()
        .map(|hex| hex.trim_start_matches('#'))
        .filter(|hex| hex.len() == 6)
        .and_then(|hex| u32::from_str_radix(hex, 16).ok())
        .map(srgb);
    let (fill, words) = match colour {
        Some(colour) if palette.dark => (
            colour.alpha(0.12),
            mix_srgb(palette.foreground, colour, 0.45),
        ),
        Some(colour) => (
            colour.alpha(0.08),
            mix_srgb(palette.foreground, colour, 0.3),
        ),
        None => (palette.surface_secondary, palette.secondary_foreground),
    };
    let mut chip = row()
        .key(key)
        .h(18.0)
        .px(5.0)
        .gap(4.0)
        .center_y()
        .radius(4.0)
        .fill(fill)
        .min_w(0.0)
        .max_w(160.0)
        .shrink()
        .child(
            text(label.name.clone())
                .font(type_::MICRO)
                .color(words)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
    if let Some(more) = overflow.filter(|more| *more > 0) {
        chip = chip.child(text(format!("+{more}")).font(type_::MICRO).color(words));
    }
    chip
}

/// A person's 14-point mark: their initial on a quiet disc (`PullRequestActorAvatar`'s
/// fallback).
pub fn avatar(login: &str, palette: &Palette) -> El {
    let initial = login.chars().find(char::is_ascii_alphanumeric).map_or_else(
        || "?".to_owned(),
        |first| first.to_ascii_uppercase().to_string(),
    );
    el().size(14.0, 14.0)
        .radius(7.0)
        .center()
        .fill(fade(palette.muted, 0.22))
        .child(
            text(initial)
                .font(TextStyle::new(8.0, 600.0).lh(10.0))
                .color(palette.foreground),
        )
}

/// `PullRequestRowAuthor`: the avatar and login, `ghost` for a deleted account.
pub fn author(key: String, login: Option<&str>, palette: &Palette) -> El {
    let login = login.unwrap_or("ghost");
    row()
        .key(key)
        .gap(4.0)
        .center_y()
        .min_w(0.0)
        .max_w(160.0)
        .shrink()
        .child(avatar(login, palette))
        .child(
            text(login.to_owned())
                .font(MICRO)
                .color(palette.muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
}

/// Up to three label chips, the last counting the rest.
pub fn labels(key: &str, labels: &[Label], palette: &Palette) -> Option<El> {
    if labels.is_empty() {
        return None;
    }
    let shown = labels.len().min(3);
    Some(
        row()
            .key(format!("{key}/labels"))
            .gap(4.0)
            .center_y()
            .min_w(0.0)
            .shrink()
            .children(labels.iter().take(shown).enumerate().map(|(index, label)| {
                let overflow = (index + 1 == shown).then(|| labels.len() - shown);
                label_chip(format!("{key}/label/{index}"), label, overflow, palette)
            })),
    )
}

/// The age a row ends its second line with (`RelativeTime`).
pub fn age(key: String, updated_at: Option<i64>, now_ms: i64, palette: &Palette) -> Option<El> {
    updated_at.map(|updated| {
        text(age_label(now_ms - updated))
            .key(key)
            .font(MICRO)
            .color(palette.muted)
    })
}

/// `PullRequestRowLines`: number, title and signals over the meta line.
pub fn row_lines(
    number: &str,
    title: &str,
    signals: Vec<El>,
    status: Option<El>,
    meta: Vec<El>,
    age: Option<El>,
    palette: &Palette,
) -> El {
    // The leading cluster takes the free width, so `status` and `age` sit at the end
    // (`ml-auto`) while the title truncates and its signals follow it.
    let lead = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(text(number.to_owned()).font(NUMBER).color(palette.muted))
        .child(
            text(title.to_owned())
                .font(type_::BODY)
                .color(palette.foreground)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .children((!signals.is_empty()).then(|| row().gap(4.0).center_y().children(signals)));
    let first = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(lead)
        .children(status);
    let second = row()
        .w_full()
        .min_h(16.0)
        .gap(6.0)
        .center_y()
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .children(meta),
        )
        .children(age);
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(first)
        .child(second)
}

/// The row frame (`PULL_REQUEST_ROW_CLASS`): `main` pressable across the row, `actions` after
/// it, the accent at 60% under the pointer.
pub fn row_frame(key: String, main: El, actions: Vec<El>, palette: &Palette) -> El {
    row()
        .key(key)
        .w_full()
        .center_y()
        .radius(metrics::RADIUS_MD)
        .hover_group()
        .hover_fill(fade(palette.accent, 0.6))
        .child(main)
        .children(
            (!actions.is_empty()).then(|| row().gap(4.0).pr(8.0).center_y().children(actions)),
        )
}

/// A press that opens `url` in the browser, when it is an `http(s)` link; anything else (empty,
/// a `file:` or `javascript:` URL a tracker handed back) is ignored rather than handed to the OS.
pub fn open_link<S: 'static>(url: String) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |_: &mut S, tx: &mut Tx| {
        let url = url.trim();
        let web = url.split_once("://").is_some_and(|(scheme, rest)| {
            !rest.is_empty() && matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
        });
        if web {
            let _ = tx.open_url(url);
        }
    }
}

/// The pressable body of a row: the state glyph at the top, then the lines.
pub fn row_body<S: 'static>(
    key: String,
    label: String,
    state: El,
    lines: El,
    press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    control_feel(
        row()
            .key(key)
            .role("link")
            .label(label)
            .grow(1.0)
            .min_w(0.0)
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .items_start()
            .cursor(Cursor::Pointer)
            .on_press_tx(press)
            .child(state.mt(2.0))
            .child(lines),
    )
}

/// A section heading (`PullRequestListGroups`): glyph, title, count, then a rule.
pub fn group_heading(
    key: String,
    glyph_icon: &'static Icon,
    title: &str,
    count: usize,
    palette: &Palette,
) -> El {
    let ink = fade(palette.muted, 0.7);
    row()
        .key(key)
        .w_full()
        .px(12.0)
        .pb(4.0)
        .gap(8.0)
        .center_y()
        .child(glyph(glyph_icon, 14.0, ink))
        .child(text(title.to_owned()).font(type_::LABEL).color(ink))
        .child(
            text(count.to_string())
                .font(type_::SMALL)
                .color(fade(palette.muted, 0.5)),
        )
        .child(el().h(1.0).grow(1.0).min_w(8.0).fill(palette.border))
}

/// A `ToggleGroup variant="segmented"` track; its items come from [`segment`].
pub fn segment_track(key: &str, label: &str, palette: &Palette) -> El {
    row()
        .key(key.to_owned())
        .role("radiogroup")
        .label(label.to_owned())
        .padding(2.0)
        .gap(2.0)
        .radius(metrics::RADIUS_MD + 2.0)
        .fill(fade(palette.input, 0.4))
}

/// A segmented `Toggle`: 24 points, muted until hovered, on the background when pressed.
pub fn segment(key: String, label: &str, checked: bool, palette: &Palette) -> El {
    let rest = row()
        .key(key)
        .role("radio")
        .label(label.to_owned())
        .checked(checked)
        .h(24.0)
        .px(10.0)
        .center()
        .radius(metrics::RADIUS_MD - 2.0)
        .cursor(Cursor::Pointer)
        .hover_group();
    let words = text(label.to_owned()).font(type_::SMALL);
    let pressed = if palette.dark {
        fade(palette.input, 0.72)
    } else {
        palette.background
    };
    let hover = if palette.dark {
        fade(palette.input, 0.32)
    } else {
        palette.background.alpha(0.55)
    };
    if checked {
        control_feel(rest.fill(pressed).shadow(1.0, 2.0, Color::BLACK.alpha(0.1)))
            .child(words.color(palette.foreground))
    } else {
        control_feel(rest.hover_fill(hover))
            .child(words.color(palette.muted).group_color(palette.foreground))
    }
}

/// The toolbar's Refresh: a ghost icon button, resting dimmed while a read is out.
pub fn refresh_button<S: 'static>(
    key: &str,
    label: &str,
    busy: bool,
    press: impl Fn(&mut S) + 'static,
    palette: &Palette,
) -> El {
    let control = icon_button(key, label, &icons::REFRESH, palette).help(label.to_owned());
    parts::when_enabled(control, !busy, press)
}

/// `PullRequestListGhost`: still rows where the list will be, and what is loading.
pub fn ghost_rows(key: &str, caption: &str, palette: &Palette) -> El {
    let bar = |width: f32, height: f32| {
        el().w(width)
            .h(height)
            .min_w(0.0)
            .shrink()
            .radius(4.0)
            .fill(fade(palette.muted, 0.14))
    };
    col()
        .key(key.to_owned())
        .role("status")
        .label(caption.to_owned())
        .w_full()
        .gap(2.0)
        .children((0..7).map(|index| {
            row()
                .w_full()
                .px(12.0)
                .py(10.0)
                .gap(8.0)
                .items_start()
                .child(
                    el().size(16.0, 16.0)
                        .radius(8.0)
                        .fill(fade(palette.muted, 0.14))
                        .mt(2.0),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(6.0)
                        .child(bar(if index % 2 == 0 { 340.0 } else { 260.0 }, 12.0).mt(4.0))
                        .child(bar(if index % 3 == 0 { 120.0 } else { 180.0 }, 10.0)),
                )
        }))
        .child(
            text(caption.to_owned())
                .font(type_::SMALL)
                .color(palette.muted)
                .align(Align::Center)
                .w_full()
                .pt(8.0),
        )
}

/// The page column (`WorkspacePageContainer width="expanded"`), scrolling under the toolbar.
pub fn page(key: &str, label: &str, content: Vec<El>, palette: &Palette) -> El {
    col()
        .key(key.to_owned())
        .role("region")
        .label(label.to_owned())
        .w_full()
        .h_full()
        .fill(palette.background)
        .child(
            col()
                .key(format!("{key}/scroll"))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(16.0)
                .child(
                    col()
                        .key(format!("{key}/page"))
                        .w_full()
                        .max_w(PAGE_MAX_WIDTH)
                        .px(24.0)
                        .pt(24.0)
                        .pb(48.0)
                        .gap(16.0)
                        .children(content),
                ),
        )
}

/// A quiet text button for a row's quick action (`PullRequestSpeedActions`).
pub fn quick_action<S: 'static>(
    key: String,
    label: &str,
    press: impl Fn(&mut S) + 'static,
    palette: &Palette,
) -> El {
    let control = row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .h(24.0)
        .px(8.0)
        .center()
        .radius(metrics::RADIUS_MD - 2.0)
        .cursor(Cursor::Pointer)
        .on_press(press)
        .child(
            text(label.to_owned())
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        );
    button_chrome(control, ButtonLook::Outline, palette)
}

/// A toolbar menu trigger (`Button variant="outline"`, 32 points): `icon` and `words`, or the icon
/// alone without them (`iconOnly`), a count badge when `count` is above zero (`IssueFiltersMenu`),
/// expanded while its menu is open. The caller attaches the press that opens it.
pub fn menu_button(
    key: &str,
    label: &str,
    icon: &'static Icon,
    words: Option<&str>,
    count: usize,
    open: bool,
    palette: &Palette,
) -> El {
    let mut control = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .has_popup(HasPopup::Menu)
        .expanded(open)
        .h(metrics::CONTROL_HEIGHT)
        .gap(8.0)
        .center()
        .radius(metrics::CONTROL_RADIUS)
        .cursor(Cursor::Pointer)
        .child(glyph(icon, 16.0, palette.foreground));
    control = match words {
        Some(words) => control.px(11.0).child(
            text(words.to_owned())
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        ),
        None => control.w(metrics::CONTROL_HEIGHT).help(label.to_owned()),
    };
    if count > 0 {
        control = control.child(
            row()
                .key(format!("{key}/count"))
                .px(6.0)
                .center()
                .radius(8.0)
                .fill(palette.surface_muted)
                .child(
                    text(count.to_string())
                        .font(type_::SMALL)
                        .color(palette.muted),
                ),
        );
    }
    let control = button_chrome(control, ButtonLook::Outline, palette);
    if open {
        control.fill(if palette.dark {
            palette.input.alpha(palette.input.a * 0.64)
        } else {
            palette.accent.alpha(palette.accent.a * 0.5)
        })
    } else {
        control
    }
}

/// A menu's popup (`MenuPopup`): the popover surface under the trigger keyed `anchor`, aligned
/// to its `align` edge, dismissed by Escape or a press outside, opening and closing without a
/// transition as the web's menus do.
#[allow(clippy::too_many_arguments)] // reason: the web's `MenuPopup` props, one per argument
pub fn menu_popup<S: 'static>(
    key: &str,
    anchor: &str,
    label: &str,
    align: Align,
    min_width: f32,
    items: Vec<El>,
    close: impl Fn(&mut S) + 'static,
    palette: &Palette,
) -> El {
    motion::cut(
        palette
            .popover(
                col()
                    .key(key.to_owned())
                    .role("menu")
                    .label(label.to_owned())
                    .min_w(min_width)
                    .max_w(320.0)
                    .padding(4.0)
                    .gap(1.0)
                    .children(items),
            )
            .anchored_fit(anchor.to_owned(), Side::Bottom, align, 4.0)
            .modal(true, close)
            .raise(),
    )
}

/// A menu row (`MenuRadioItem`, `MenuCheckboxItem`, `MenuItem`): 28 points, `icon` in its ink, the
/// label; a picked radio item washed, a checkbox item's check at the end, the accent under the
/// pointer. The caller attaches the press.
pub fn menu_item(
    key: String,
    label: &str,
    icon: Option<(&'static Icon, Color)>,
    checked: bool,
    checkbox: bool,
    palette: &Palette,
) -> El {
    let role = if checkbox {
        "menuitemcheckbox"
    } else {
        "menuitemradio"
    };
    let mut item = row()
        .key(key)
        .role(role)
        .label(label.to_owned())
        .checked(checked)
        .w_full()
        .min_h(28.0)
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::RADIUS_SM)
        .cursor(Cursor::Pointer)
        .children(icon.map(|(icon, ink)| glyph(icon, 16.0, ink)))
        .child(
            text(label.to_owned())
                .font(type_::BODY)
                .color(palette.foreground)
                .truncate()
                .min_w(0.0)
                .grow(1.0)
                .shrink(),
        );
    if checkbox {
        let mark = glyph(&icons::CHECK, 14.0, palette.foreground);
        item = item.child(if checked { mark } else { mark.opacity(0.0) });
    }
    let item = motion::hover_surface(item, palette.accent);
    if checked && !checkbox {
        item.fill(palette.wash(0.08))
    } else {
        item
    }
}

/// A submenu's trigger, unfolding its choices in place (`MenuSubTrigger`): `icon`, the name, what
/// it holds, and a chevron that turns as it opens. The caller attaches the press.
pub fn menu_section(
    key: &str,
    icon: &'static Icon,
    label: &str,
    value: &str,
    open: bool,
    palette: &Palette,
) -> El {
    let item = row()
        .key(key.to_owned())
        .role("menuitem")
        .label(format!("{label}: {value}"))
        .has_popup(HasPopup::Menu)
        .expanded(open)
        .w_full()
        .min_h(28.0)
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::RADIUS_SM)
        .cursor(Cursor::Pointer)
        .child(glyph(icon, 14.0, palette.muted))
        .child(
            text(label.to_owned())
                .font(type_::BODY)
                .color(palette.foreground)
                .grow(1.0),
        )
        .child(
            text(value.to_owned())
                .font(type_::SMALL)
                .color(palette.muted)
                .truncate()
                .min_w(0.0)
                .max_w(128.0)
                .shrink(),
        )
        .child(
            glyph(&icons::CHEVRON_RIGHT, 14.0, fade(palette.foreground, 0.8))
                .rotate(if open {
                    std::f32::consts::FRAC_PI_2
                } else {
                    0.0
                })
                .rotate_motion(super::timeline::FOLD),
        );
    motion::hover_surface(item, palette.accent)
}

/// How the list orders each section (`SORT_OPTIONS`, the orders over what is shown).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PullRequestSort {
    /// As the host listed them: the most recently updated first.
    #[default]
    Updated,
    /// The most recently opened first.
    Newest,
    /// The longest open first.
    Oldest,
    /// The most lines changed first.
    Largest,
    /// The fewest lines changed first.
    Smallest,
}

impl PullRequestSort {
    /// Every order, in the web's order.
    pub const ALL: [Self; 5] = [
        Self::Updated,
        Self::Newest,
        Self::Oldest,
        Self::Largest,
        Self::Smallest,
    ];

    /// As the Sort menu labels it.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Updated => "Recently updated",
            Self::Newest => "Newest shown",
            Self::Oldest => "Oldest shown",
            Self::Largest => "Largest shown",
            Self::Smallest => "Smallest shown",
        }
    }

    /// Its key segment.
    #[must_use]
    pub fn slug(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::Newest => "newest",
            Self::Oldest => "oldest",
            Self::Largest => "largest",
            Self::Smallest => "smallest",
        }
    }

    fn icon(self) -> &'static Icon {
        match self {
            Self::Updated => &icons::CLOCK,
            Self::Newest => &icons::CALENDAR_ARROW_DOWN,
            Self::Oldest => &icons::CALENDAR_ARROW_UP,
            Self::Largest => &icons::MAXIMIZE_2,
            Self::Smallest => &icons::MINIMIZE_2,
        }
    }

    /// Orders `entries` (`sortPullRequestGroups`): undated or unmeasured rows last, ties by the
    /// most recent change.
    pub fn apply(self, entries: &mut [&PullRequestEntry]) {
        let recent = |entry: &PullRequestEntry| entry.updated_at.or(entry.created_at).unwrap_or(0);
        let size = |entry: &PullRequestEntry| entry.additions + entry.deletions;
        match self {
            Self::Updated => {}
            Self::Newest | Self::Oldest => entries.sort_by(|left, right| {
                let dated = left
                    .created_at
                    .unwrap_or(0)
                    .cmp(&right.created_at.unwrap_or(0));
                right
                    .created_at
                    .is_some()
                    .cmp(&left.created_at.is_some())
                    .then(if self == Self::Newest {
                        dated.reverse()
                    } else {
                        dated
                    })
                    .then(recent(right).cmp(&recent(left)))
            }),
            Self::Largest | Self::Smallest => entries.sort_by(|left, right| {
                let sized = size(left).cmp(&size(right));
                (size(right) > 0)
                    .cmp(&(size(left) > 0))
                    .then(if self == Self::Largest {
                        sized.reverse()
                    } else {
                        sized
                    })
                    .then(recent(right).cmp(&recent(left)))
            }),
        }
    }
}

/// What the Pull requests view asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullRequestAction {
    /// List another state.
    Filter(PullRequestStateFilter),
    /// Order the list another way.
    Sort(PullRequestSort),
    /// Open the Sort menu, or close it.
    ToggleSortMenu,
    /// Close the open menu.
    CloseMenu,
    /// Read the list again.
    Refresh,
    /// Empty the search.
    ClearSearch,
    /// Open the thread linked to a pull request.
    OpenThread(String),
    /// Start a thread in a project with a draft about a pull request.
    StartThread {
        /// The project the pull request was read for.
        project_id: String,
        /// The composer's draft.
        prompt: String,
    },
    /// Open source control on a pull request's project.
    SourceControl(String),
    /// Open the listed pull request with this [`PullRequestEntry::link_key`] beside the list.
    Select(String),
    /// Close the open pull request; the list fills the view again.
    CloseDetail,
    /// Read the open pull request again from its host.
    RefreshDetail,
    /// Fold or unfold the open pull request's description.
    ToggleDescription,
    /// Fold or unfold its comments.
    ToggleComments,
    /// Post the comment being written.
    Comment,
}

/// The view's model: the filter, order and search, the last listing, and the pull request open
/// beside it.
#[derive(Default)]
pub struct PullRequestsPanel {
    /// The state listed.
    pub state: PullRequestStateFilter,
    /// How each section is ordered.
    pub sort: PullRequestSort,
    /// Whether the Sort menu is open.
    pub sort_open: bool,
    /// The search over the loaded rows.
    pub search: TextEdit,
    /// The last listing that arrived.
    pub list: Option<PullRequestList>,
    /// Why the last read failed.
    pub error: Option<String>,
    /// Whether the server has no `pullRequests.list`.
    pub unsupported: bool,
    /// Where reads land.
    pub feed: Feed<PullRequestList>,
    /// The pull request open beside the list, as its row listed it.
    pub selected: Option<PullRequestEntry>,
    /// The open pull request, once `pullRequests.detail` answered.
    pub detail: Option<PullRequestDetail>,
    /// Why the last detail read failed.
    pub detail_error: Option<String>,
    /// Where detail reads land.
    pub detail_feed: Feed<PullRequestDetail>,
    /// The detail's sections folded away.
    pub folded: Folded,
    /// The comment being written.
    pub comment: TextEdit,
    /// Why the last comment did not post.
    pub comment_error: Option<String>,
    /// Where posted comments land.
    pub comment_feed: Feed<()>,
}

/// The detail's collapsible sections folded away (`PullRequestSection`s start open).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Folded {
    /// The description.
    pub description: bool,
    /// The comments.
    pub comments: bool,
}

fn comment_field(model: &mut PullRequestsPanel) -> &mut TextEdit {
    &mut model.comment
}

impl PullRequestsPanel {
    /// Asks for the listing; the request goes to the runtime thread.
    pub fn request(&mut self, wake: Option<Wake>) -> UtilityRequest {
        UtilityRequest::PullRequests {
            state: self.state,
            ticket: self.feed.ask(wake),
        }
    }

    /// Asks for the open pull request's detail, when one is open.
    pub fn detail_request(&self, refresh: bool, wake: Option<Wake>) -> Option<UtilityRequest> {
        let entry = self.selected.as_ref()?;
        Some(UtilityRequest::PullRequestDetail {
            pull_request: PullRequestRef::of(entry),
            refresh,
            ticket: self.detail_feed.ask(wake),
        })
    }

    /// Asks to post the comment being written, when it can be.
    pub fn comment_request(&self, wake: Option<Wake>) -> Option<UtilityRequest> {
        if !self.can_send_comment() {
            return None;
        }
        Some(UtilityRequest::PullRequestComment {
            pull_request: PullRequestRef::of(self.selected.as_ref()?),
            body: self.comment.text.trim().to_owned(),
            ticket: self.comment_feed.ask(wake),
        })
    }

    /// Takes an answer that landed; whether one did.
    pub fn take_answer(&mut self) -> bool {
        let Some(answer) = self.feed.take() else {
            return false;
        };
        match answer {
            Fetched::Ready(list) => {
                self.list = Some(list);
                self.error = None;
                self.unsupported = false;
            }
            Fetched::Unsupported => {
                self.list = None;
                self.unsupported = true;
            }
            Fetched::Failed(error) => self.error = Some(error),
        }
        true
    }

    /// Takes a detail that landed for the open pull request; whether one did.
    fn take_detail(&mut self) -> bool {
        let Some(answer) = self.detail_feed.take() else {
            return false;
        };
        let Some(entry) = self.selected.as_ref() else {
            return true;
        };
        match answer {
            Fetched::Ready(detail)
                if detail.number == entry.number
                    && detail.repository.eq_ignore_ascii_case(&entry.repository) =>
            {
                self.detail = Some(detail);
                self.detail_error = None;
            }
            Fetched::Ready(_) => {}
            Fetched::Unsupported => {
                self.detail_error = Some(
                    "Update this environment's T3 Code server to read pull requests here.".into(),
                );
            }
            Fetched::Failed(error) => self.detail_error = Some(error),
        }
        true
    }

    /// Takes the answer to a posted comment: `Some(true)` once it posted.
    fn take_comment(&mut self) -> Option<bool> {
        let posted = match self.comment_feed.take()? {
            Fetched::Ready(()) => {
                self.comment = TextEdit::default();
                self.comment_error = None;
                true
            }
            Fetched::Unsupported => {
                self.comment_error =
                    Some("Update this environment's T3 Code server to comment here.".into());
                false
            }
            Fetched::Failed(error) => {
                self.comment_error = Some(error);
                false
            }
        };
        Some(posted)
    }

    /// Whether a read is out.
    #[must_use]
    pub fn loading(&self) -> bool {
        self.feed.is_pending()
    }

    /// Whether a comment can be sent now: something written, on a pull request that takes
    /// comments, with no other still on its way.
    #[must_use]
    pub fn can_send_comment(&self) -> bool {
        self.detail
            .as_ref()
            .is_some_and(PullRequestDetail::can_comment)
            && !self.comment.text.trim().is_empty()
            && !self.comment_feed.is_pending()
    }

    /// The loaded rows the search finds (number, title, repository, branch, author or label), in
    /// the chosen order.
    #[must_use]
    pub fn visible(&self) -> Vec<&PullRequestEntry> {
        let needle = parts::query(&self.search);
        let needle = needle.trim_start_matches('#');
        let mut rows: Vec<&PullRequestEntry> = self
            .list
            .iter()
            .flat_map(|list| &list.entries)
            .filter(|entry| {
                let number = entry.number.to_string();
                let login = entry
                    .author
                    .as_ref()
                    .map_or("", |author| author.login.as_str());
                parts::matches(
                    needle,
                    &[
                        &number,
                        &entry.title,
                        &entry.repository,
                        &entry.head_branch,
                        login,
                    ],
                ) || entry
                    .labels
                    .iter()
                    .any(|label| parts::matches(needle, &[&label.name]))
            })
            .collect();
        self.sort.apply(&mut rows);
        rows
    }

    /// Applies what the view handles itself; whether the host has work to do.
    pub fn reduce(&mut self, action: &PullRequestAction) -> bool {
        match action {
            PullRequestAction::Filter(state) => {
                if *state == self.state {
                    return false;
                }
                self.state = *state;
                self.list = None;
                self.error = None;
                true
            }
            // A radio item keeps its menu open (`MenuRadioItem`), so another order is a press away.
            PullRequestAction::Sort(sort) => {
                self.sort = *sort;
                false
            }
            PullRequestAction::ToggleSortMenu => {
                self.sort_open = !self.sort_open;
                false
            }
            PullRequestAction::CloseMenu => {
                self.sort_open = false;
                false
            }
            PullRequestAction::ClearSearch => {
                self.search = TextEdit::default();
                false
            }
            PullRequestAction::Select(link) => {
                let Some(entry) = self
                    .list
                    .iter()
                    .flat_map(|list| &list.entries)
                    .find(|entry| entry.link_key() == *link)
                else {
                    return false;
                };
                if self.selected.as_ref() == Some(entry) {
                    return false;
                }
                self.selected = Some(entry.clone());
                self.close_detail();
                true
            }
            PullRequestAction::CloseDetail => {
                self.selected = None;
                self.close_detail();
                false
            }
            PullRequestAction::ToggleDescription => {
                self.folded.description = !self.folded.description;
                false
            }
            PullRequestAction::ToggleComments => {
                self.folded.comments = !self.folded.comments;
                false
            }
            PullRequestAction::Comment => self.can_send_comment(),
            _ => true,
        }
    }

    /// Forgets the open pull request's detail and draft, as another opens or it closes.
    fn close_detail(&mut self) {
        self.detail = None;
        self.detail_error = None;
        self.folded = Folded::default();
        self.comment = TextEdit::default();
        self.comment_error = None;
    }
}

/// The draft a thread started from a pull request opens with.
#[must_use]
pub fn thread_prompt(entry: &PullRequestEntry) -> String {
    let mut prompt = format!(
        "Work on {}#{}: {}",
        entry.repository, entry.number, entry.title
    );
    if !entry.url.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(&entry.url);
    }
    prompt
}

/// What the view reads besides its model.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    /// The clock ages count from.
    pub now_ms: i64,
    /// Which thread each pull request and issue is linked to.
    pub links: &'a ThreadLinks,
    /// The workspace's projects: their ids and names.
    pub projects: &'a [(String, String)],
}

/// The row's key, which its parts' keys extend.
fn row_key(entry: &PullRequestEntry) -> String {
    format!("prs/row/{}/{}", entry.repository, entry.number)
}

/// A press that opens `entry` beside the list; it never leaves for the host.
fn select<S: 'static>(
    entry: &PullRequestEntry,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
) -> impl Fn(&mut S, &mut Tx) + 'static {
    let open = bind.send(PullRequestAction::Select(entry.link_key()));
    move |state: &mut S, _: &mut Tx| open(state)
}

fn pull_request_row<S: 'static>(
    entry: &PullRequestEntry,
    show_repository: bool,
    cx: Context<'_>,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let key = row_key(entry);
    let state = state_glyph(entry, palette);
    let mut signals = Vec::new();
    if let Some(checks) = entry
        .checks_state
        .and_then(|state| checks_glyph(state, palette))
    {
        signals.push(signal(format!("{key}/checks"), checks, 14.0));
    }
    if let Some(review) = entry
        .review_decision
        .and_then(|decision| review_glyph(decision, palette))
    {
        signals.push(signal(format!("{key}/review"), review, 14.0));
    }
    if entry.mergeability == Mergeability::Conflicting && entry.state == PullRequestState::Open {
        signals.push(signal(
            format!("{key}/conflict"),
            (
                &icons::TRIANGLE_ALERT,
                palette.destructive,
                "Merge conflicts",
            ),
            14.0,
        ));
    }
    let status = (entry.additions + entry.deletions > 0).then(|| {
        line_counts(
            u32::try_from(entry.additions).unwrap_or(u32::MAX),
            u32::try_from(entry.deletions).unwrap_or(u32::MAX),
            palette,
        )
    });
    let mut meta = vec![author(
        format!("{key}/author"),
        entry.author.as_ref().map(|author| author.login.as_str()),
        palette,
    )];
    if show_repository {
        meta.push(repository_text(entry, palette));
    }
    meta.extend(labels(&key, &entry.labels, palette));
    let lines = row_lines(
        &format!("#{}", entry.number),
        &entry.title,
        signals,
        status,
        meta,
        age(format!("{key}/age"), entry.updated_at, cx.now_ms, palette),
        palette,
    );
    let body = row_body::<S>(
        format!("{key}/open"),
        format!("{} #{}: {}", state.2, entry.number, entry.title),
        signal(format!("{key}/state"), state, 16.0),
        lines,
        select(entry, bind),
    );
    let mut actions = Vec::new();
    if let Some(thread_id) = cx.links.pull_request(entry) {
        actions.push(quick_action(
            format!("{key}/thread"),
            "Open thread",
            bind.send(PullRequestAction::OpenThread(thread_id.to_owned())),
            palette,
        ));
    }
    actions.push(
        icon_button(
            &format!("{key}/git"),
            "Source control",
            &icons::GIT_BRANCH,
            palette,
        )
        .help(format!("Source control for {}", entry.project_title))
        .cursor(Cursor::Pointer)
        .on_press(bind.send(PullRequestAction::SourceControl(entry.project_id.clone()))),
    );
    row_frame(key, body, actions, palette)
}

fn repository_text(entry: &PullRequestEntry, palette: &Palette) -> El {
    text(entry.repository.clone())
        .font(MICRO)
        .color(palette.muted)
        .truncate()
        .min_w(0.0)
        .shrink()
}

/// A row of the list beside an open pull request: number and title over author, repository and
/// age, the open one held in a tonal fill.
fn compact_row<S: 'static>(
    entry: &PullRequestEntry,
    selected: bool,
    show_repository: bool,
    cx: Context<'_>,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let key = row_key(entry);
    let state = state_glyph(entry, palette);
    let title = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            text(format!("#{}", entry.number))
                .font(type_::MONO_SMALL)
                .color(palette.muted),
        )
        .child(
            text(entry.title.clone())
                .font(type_::BODY)
                .color(palette.foreground)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
    let meta = row()
        .w_full()
        .min_h(16.0)
        .gap(6.0)
        .center_y()
        .child(author(
            format!("{key}/author"),
            entry.author.as_ref().map(|author| author.login.as_str()),
            palette,
        ))
        .children(show_repository.then(|| repository_text(entry, palette)))
        .child(el().grow(1.0).h(1.0))
        .children(age(
            format!("{key}/age"),
            entry.updated_at,
            cx.now_ms,
            palette,
        ));
    let lines = col().grow(1.0).min_w(0.0).gap(2.0).child(title).child(meta);
    let body = row_body::<S>(
        format!("{key}/open"),
        format!("{} #{}: {}", state.2, entry.number, entry.title),
        signal(format!("{key}/state"), state, 14.0),
        lines,
        select(entry, bind),
    );
    let frame = row()
        .key(key)
        .w_full()
        .radius(metrics::RADIUS_MD)
        .checked(selected)
        .hover_group()
        .child(body);
    if selected {
        frame.fill(selection(palette))
    } else {
        frame.hover_fill(fade(palette.accent, 0.6))
    }
}

fn group_icon(group: PullRequestGroup) -> &'static Icon {
    match group {
        PullRequestGroup::Authored => &icons::PEN_LINE,
        PullRequestGroup::ReviewRequested => &icons::EYE,
        PullRequestGroup::Others => &icons::USERS,
    }
}

fn group_slug(group: PullRequestGroup) -> &'static str {
    match group {
        PullRequestGroup::Authored => "authored",
        PullRequestGroup::ReviewRequested => "review",
        PullRequestGroup::Others => "others",
    }
}

fn search_field<S: 'static>(
    model: &PullRequestsPanel,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    bind.field(
        &model.search,
        |model| &mut model.search,
        "Search pull requests",
        "Search pull requests",
    )
    .leading_icon(&icons::SEARCH)
    .build(&palette.kit())
}

/// The `Open / Merged / Closed / All` track.
fn states<S: 'static>(
    model: &PullRequestsPanel,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let mut states = segment_track("prs/state", "Filter by state", palette);
    for state in PullRequestStateFilter::ALL {
        states = states.child(
            segment(
                format!("prs/state/{}", state.wire()),
                state.label(),
                state == model.state,
                palette,
            )
            .on_press(bind.send(PullRequestAction::Filter(state))),
        );
    }
    states
}

/// `↕ Sort` (`PullRequestCompactFilterMenu outlined`); only its glyph beside an open pull request.
fn sort_button<S: 'static>(
    model: &PullRequestsPanel,
    compact: bool,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    menu_button(
        "prs/sort",
        &format!("Sort pull requests: {}", model.sort.label()),
        &icons::ARROW_DOWN_UP,
        (!compact).then_some("Sort"),
        0,
        model.sort_open,
        palette,
    )
    .on_press(bind.send(PullRequestAction::ToggleSortMenu))
}

/// The Sort pull requests menu (`SORT_OPTIONS`), under its trigger.
fn sort_menu<S: 'static>(
    model: &PullRequestsPanel,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let items = PullRequestSort::ALL
        .into_iter()
        .map(|sort| {
            menu_item(
                format!("prs/sort/{}", sort.slug()),
                sort.label(),
                Some((sort.icon(), palette.muted)),
                sort == model.sort,
                false,
                palette,
            )
            .on_press(bind.send(PullRequestAction::Sort(sort)))
        })
        .collect();
    menu_popup(
        "prs/sort/menu",
        "prs/sort",
        "Sort pull requests",
        if model.selected.is_some() {
            Align::End
        } else {
            Align::Start
        },
        176.0,
        items,
        bind.send(PullRequestAction::CloseMenu),
        palette,
    )
}

fn refresh_list<S: 'static>(
    model: &PullRequestsPanel,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    refresh_button(
        "prs/refresh",
        "Refresh pull requests",
        model.loading(),
        bind.send(PullRequestAction::Refresh),
        palette,
    )
}

fn toolbar<S: 'static>(
    model: &PullRequestsPanel,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    row()
        .key("prs/toolbar")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            row()
                .key("prs/search")
                .grow(1.0)
                .min_w(200.0)
                .child(search_field(model, bind, palette)),
        )
        .child(states(model, bind, palette))
        .child(sort_button(model, false, bind, palette))
        .child(refresh_list(model, bind, palette))
}

fn notices(list: &PullRequestList, palette: &Palette) -> Vec<El> {
    let mut notices = Vec::new();
    for (index, host) in list
        .hosts
        .iter()
        .filter(|host| !host.configured)
        .enumerate()
    {
        notices.push(banner(
            &format!("prs/host/{index}"),
            Tone::Warning,
            &format!("{} is not set up", host.host),
            host.detail
                .as_deref()
                .unwrap_or("Its pull requests cannot be read right now."),
            palette,
        ));
    }
    for (index, error) in list.errors.iter().enumerate() {
        notices.push(banner(
            &format!("prs/error/{index}"),
            Tone::Warning,
            &format!("Could not read {}", error.project_title),
            &error.message,
            palette,
        ));
    }
    notices
}

fn empty<S: 'static>(
    model: &PullRequestsPanel,
    cx: Context<'_>,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let query = model.search.text.trim();
    if !query.is_empty() {
        return empty_state(
            "prs/empty",
            &icons::SEARCH,
            &format!("No pull requests match “{query}”"),
            "Search covers the loaded pull requests' numbers, titles, branches, authors and labels.",
            Some(
                button(
                    "prs/clear-search",
                    "Clear search",
                    ButtonLook::Outline,
                    palette,
                )
                .cursor(Cursor::Pointer)
                .on_press(bind.send(PullRequestAction::ClearSearch)),
            ),
            palette,
        );
    }
    if cx.projects.is_empty() {
        return empty_state(
            "prs/empty",
            &icons::FOLDER_PLUS,
            "No projects in this workspace",
            "Add a project, and the pull requests from its repository appear here.",
            None,
            palette,
        );
    }
    let filtered = model.state != PullRequestStateFilter::Open;
    empty_state(
        "prs/empty",
        &icons::GIT_PULL_REQUEST,
        if filtered {
            "Nothing under these filters"
        } else {
            "No pull requests"
        },
        if filtered {
            "Widen the state filter to see more."
        } else {
            "Pull requests from every project in this workspace appear here."
        },
        Some(check_again(model, bind, palette)),
        palette,
    )
}

fn check_again<S: 'static>(
    model: &PullRequestsPanel,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    parts::action_button(
        "prs/check-again",
        if model.loading() {
            "Checking..."
        } else {
            "Check again"
        },
        ButtonLook::Outline,
        !model.loading(),
        bind.send(PullRequestAction::Refresh),
        palette,
    )
}

/// What shows before a listing arrives: unavailable, failed, or still loading.
fn placeholder<S: 'static>(
    model: &PullRequestsPanel,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    if model.unsupported {
        empty_state(
            "prs/unsupported",
            &icons::GIT_PULL_REQUEST,
            "Pull requests unavailable",
            "Update your T3 Code server to browse pull requests.",
            None,
            palette,
        )
    } else if let Some(error) = model.error.as_deref().filter(|_| !model.loading()) {
        empty_state(
            "prs/failed",
            &icons::TRIANGLE_ALERT,
            "Could not load pull requests",
            error,
            Some(parts::action_button(
                "prs/retry",
                "Retry",
                ButtonLook::Outline,
                true,
                bind.send(PullRequestAction::Refresh),
                palette,
            )),
            palette,
        )
    } else {
        ghost_rows("prs/loading", "Loading pull requests…", palette)
    }
}

/// The banners over a listing: a stale list, unset hosts, and projects that could not be read.
fn list_banners(model: &PullRequestsPanel, list: &PullRequestList, palette: &Palette) -> Vec<El> {
    let mut banners = Vec::new();
    if let Some(error) = model.error.as_deref() {
        banners.push(banner(
            "prs/stale",
            Tone::Warning,
            "Showing the last pull requests loaded",
            error,
            palette,
        ));
    }
    banners.extend(notices(list, palette));
    banners
}

fn shows_repository(rows: &[&PullRequestEntry]) -> bool {
    rows.iter()
        .any(|entry| !entry.repository.eq_ignore_ascii_case(&rows[0].repository))
}

/// The full-width list: the toolbar, then each section or what stands in for them.
fn list_page<S: 'static>(
    model: &PullRequestsPanel,
    cx: Context<'_>,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> Vec<El> {
    let mut content = vec![toolbar(model, bind, palette)];
    let Some(list) = model.list.as_ref() else {
        content.push(placeholder(model, bind, palette));
        return content;
    };
    content.extend(list_banners(model, list, palette));
    let rows = model.visible();
    if rows.is_empty() {
        content.push(empty(model, cx, bind, palette));
        return content;
    }
    let show_repository = shows_repository(&rows);
    let mut sections = col().key("prs/groups").w_full().gap(12.0);
    for (group, entries) in list.groups(&rows) {
        let slug = group_slug(group);
        sections = sections.child(
            col()
                .key(format!("prs/group/{slug}"))
                .w_full()
                .gap(2.0)
                .child(group_heading(
                    format!("prs/group/{slug}/heading"),
                    group_icon(group),
                    group.label(),
                    entries.len(),
                    palette,
                ))
                .children(
                    entries
                        .into_iter()
                        .map(|entry| pull_request_row(entry, show_repository, cx, bind, palette)),
                ),
        );
    }
    content.push(sections);
    if list.truncated {
        content.push(
            text("Narrow your search to find more pull requests.")
                .key("prs/truncated")
                .font(type_::SMALL)
                .color(palette.muted)
                .align(Align::Center)
                .w_full(),
        );
    }
    content
}

/// The view, filling its parent: the list, or with a pull request open the list beside it.
pub fn render<S: 'static>(
    model: &PullRequestsPanel,
    cx: Context<'_>,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let view = match model.selected.as_ref() {
        Some(entry) => row()
            .key("prs")
            .role("region")
            .label("Pull requests")
            .w_full()
            .h_full()
            .fill(palette.background)
            .child(list_pane(model, cx, bind, palette))
            .child(detail_pane(entry, model, cx, bind, palette)),
        None => page(
            "prs",
            "Pull requests",
            list_page(model, cx, bind, palette),
            palette,
        ),
    };
    // Outside the scrolling list, so nothing clips it.
    view.children(model.sort_open.then(|| sort_menu(model, bind, palette)))
}

/// The list beside an open pull request: its header with Sort, Refresh and the way back to the
/// full list, the search and the state track, then the compact rows per section.
fn list_pane<S: 'static>(
    model: &PullRequestsPanel,
    cx: Context<'_>,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let header = row()
        .key("prs/list/header")
        .w_full()
        .h(44.0)
        .pl(16.0)
        .pr(8.0)
        .gap(8.0)
        .center_y()
        .child(
            text("Pull requests")
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        )
        .children(model.list.as_ref().map(|_| {
            text(model.visible().len().to_string())
                .key("prs/list/count")
                .font(type_::SMALL)
                .color(palette.muted)
        }))
        .child(el().grow(1.0).h(1.0))
        .child(sort_button(model, true, bind, palette))
        .child(refresh_list(model, bind, palette))
        .child(
            icon_button(
                "prs/close-detail",
                "Close the pull request",
                &icons::PANEL_RIGHT,
                palette,
            )
            .help("Close the pull request".to_owned())
            .cursor(Cursor::Pointer)
            .on_press(bind.send(PullRequestAction::CloseDetail)),
        );
    let controls = col()
        .key("prs/list/controls")
        .w_full()
        .px(12.0)
        .pb(8.0)
        .gap(8.0)
        .child(search_field(model, bind, palette))
        .child(states(model, bind, palette));
    col()
        .key("prs/list")
        .role("navigation")
        .label("Pull requests")
        .w(LIST_WIDTH)
        .min_w(240.0)
        .shrink()
        .h_full()
        .border_sides([0.0, 1.0, 0.0, 0.0], palette.border)
        .child(header)
        .child(controls)
        .child(
            col()
                .key("prs/list/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(16.0)
                .child(compact_rows(model, cx, bind, palette)),
        )
}

/// The compact rows per section, or what stands in for them.
fn compact_rows<S: 'static>(
    model: &PullRequestsPanel,
    cx: Context<'_>,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let mut rows = col()
        .key("prs/list/rows")
        .w_full()
        .px(8.0)
        .pt(4.0)
        .pb(16.0)
        .gap(2.0);
    let Some(list) = model.list.as_ref() else {
        return rows.child(placeholder(model, bind, palette));
    };
    rows = rows.children(list_banners(model, list, palette));
    let visible = model.visible();
    if visible.is_empty() {
        return rows.child(
            text(if model.search.text.trim().is_empty() {
                "No pull requests under these filters."
            } else {
                "Nothing matches that."
            })
            .key("prs/list/empty")
            .font(type_::BODY)
            .color(palette.muted)
            .px(12.0),
        );
    }
    let show_repository = shows_repository(&visible);
    let selected = model.selected.as_ref();
    for (index, (group, entries)) in list.groups(&visible).into_iter().enumerate() {
        let slug = group_slug(group);
        rows = rows.child(
            col()
                .key(format!("prs/group/{slug}"))
                .w_full()
                .gap(2.0)
                .pt(if index == 0 { 0.0 } else { 12.0 })
                .child(group_heading(
                    format!("prs/group/{slug}/heading"),
                    group_icon(group),
                    group.label(),
                    entries.len(),
                    palette,
                ))
                .children(entries.into_iter().map(|entry| {
                    compact_row(
                        entry,
                        selected == Some(entry),
                        show_repository,
                        cx,
                        bind,
                        palette,
                    )
                })),
        );
    }
    rows
}

/// Start thread, or Open thread once one works on the pull request.
fn thread_action<S: 'static>(
    entry: &PullRequestEntry,
    cx: Context<'_>,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    match cx.links.pull_request(entry) {
        Some(thread_id) => quick_action(
            "prs/detail/thread".to_owned(),
            "Open thread",
            bind.send(PullRequestAction::OpenThread(thread_id.to_owned())),
            palette,
        ),
        None => quick_action(
            "prs/detail/start".to_owned(),
            "Start thread",
            bind.send(PullRequestAction::StartThread {
                project_id: entry.project_id.clone(),
                prompt: thread_prompt(entry),
            }),
            palette,
        ),
    }
}

/// The detail's top strip: the number, `owner/repo #number ↗` out to the host, then the checks,
/// the state, the thread action and Refresh.
fn strip<S: 'static>(
    entry: &PullRequestEntry,
    model: &PullRequestsPanel,
    cx: Context<'_>,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let detail = model.detail.as_ref();
    let url = detail.map_or(&entry.url, |detail| &detail.url).clone();
    let (state, draft) = detail.map_or((entry.state, entry.is_draft), |detail| {
        (detail.state, detail.is_draft)
    });
    let (glyph_icon, state_ink, words) = state_presentation(state, draft, palette);
    let link = link_chip(
        "prs/detail/link",
        &format!("{} #{}", entry.repository, entry.number),
        palette,
    )
    .label(format!("Open pull request #{} on host", entry.number))
    .help("Open on host".to_owned())
    .on_press_tx(open_link::<S>(url))
    .min_w(0.0)
    .shrink();
    row()
        .key("prs/detail/strip")
        .w_full()
        .h(44.0)
        .pl(20.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(
            text(format!("#{}", entry.number))
                .key("prs/detail/number")
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        )
        .child(link)
        .child(el().grow(1.0).min_w(8.0).h(1.0))
        .child(status_pill(
            "prs/detail/state",
            (glyph_icon, state_ink, words),
            None,
        ))
        .child(thread_action(entry, cx, bind, palette))
        .child(refresh_button(
            "prs/detail/refresh",
            "Refresh pull request",
            model.detail_feed.is_pending(),
            bind.send(PullRequestAction::RefreshDetail),
            palette,
        ))
}

/// The detail's title, who opened it and when it last changed (`PullRequestDetailHeaderBody`),
/// then `base ← head` beside the files and lines it changes.
fn heading(
    entry: &PullRequestEntry,
    detail: Option<&PullRequestDetail>,
    now_ms: i64,
    palette: &Palette,
) -> El {
    let login = detail
        .map_or(&entry.author, |detail| &detail.author)
        .as_ref()
        .map(|author| author.login.as_str());
    let updated = detail.map_or(entry.updated_at, |detail| detail.updated_at);
    let meta = row()
        .key("prs/detail/meta")
        .w_full()
        .min_h(20.0)
        .gap(6.0)
        .center_y()
        .child(author("prs/detail/author".to_owned(), login, palette))
        .children(updated.map(|at| {
            text(format!("updated {}", relative(now_ms - at)))
                .key("prs/detail/updated")
                .font(type_::SMALL)
                .color(palette.muted)
        }));
    let (base, head) = detail.map_or((&entry.base_branch, &entry.head_branch), |detail| {
        (&detail.base_branch, &detail.head_branch)
    });
    let (additions, deletions) = detail.map_or((entry.additions, entry.deletions), |detail| {
        (detail.additions, detail.deletions)
    });
    let branch_ink = fade(palette.muted, 0.7);
    let branch = |key: &str, name: &str| {
        text(name.to_owned())
            .key(key.to_owned())
            .font(type_::MONO_SMALL)
            .color(branch_ink)
            .truncate()
            .min_w(0.0)
            .shrink()
    };
    let mut changes = row().key("prs/detail/changes").gap(8.0).center_y();
    if let Some(files) = detail.map(|detail| detail.changed_files) {
        changes = changes.child(
            row()
                .key("prs/detail/files")
                .label(if files == 1 {
                    "1 changed file".to_owned()
                } else {
                    format!("{files} changed files")
                })
                .gap(6.0)
                .center_y()
                .child(glyph(&icons::FILE_DIFF, 14.0, palette.muted))
                .child(
                    text(if files == 1 {
                        "1 file".to_owned()
                    } else {
                        format!("{files} files")
                    })
                    .font(type_::SMALL)
                    .color(palette.muted),
                ),
        );
    }
    let changes = changes.child(line_counts(
        u32::try_from(additions).unwrap_or(u32::MAX),
        u32::try_from(deletions).unwrap_or(u32::MAX),
        palette,
    ));
    let branches = row()
        .key("prs/detail/branches")
        .w_full()
        .min_h(20.0)
        .gap(8.0)
        .center_y()
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(branch("prs/detail/base", base))
                .child(
                    glyph(&icons::ARROW_LEFT, 14.0, fade(branch_ink, 0.6))
                        .label("receives changes from".to_owned()),
                )
                .child(branch("prs/detail/head", head)),
        )
        .child(changes);
    col()
        .w_full()
        .gap(8.0)
        .child(
            text(detail.map_or(&entry.title, |detail| &detail.title).clone())
                .key("prs/detail/title")
                .font(type_::TITLE)
                .color(palette.foreground)
                .wrap(),
        )
        .child(meta)
        .child(branches.mt(8.0))
}

/// `RelativeTime`: `just now`, else `5m ago`.
fn relative(elapsed_ms: i64) -> String {
    match age_label(elapsed_ms).as_str() {
        "now" => "just now".to_owned(),
        age => format!("{age} ago"),
    }
}

/// The `Reviewers`, `Labels` and `Checks` lines (`PullRequestMetaRow`).
fn people(entry: &PullRequestEntry, detail: Option<&PullRequestDetail>, palette: &Palette) -> El {
    let labels_of = detail.map_or(&entry.labels, |detail| &detail.labels);
    let checks = detail
        .map_or(entry.checks_state, PullRequestDetail::checks_state)
        .and_then(|checks| checks_glyph(checks, palette))
        .map(|(icon, ink, words)| {
            meta_row(
                "prs/detail/checks",
                Some(&icons::LIST_CHECKS),
                "Checks",
                96.0,
                vec![
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(glyph(icon, 14.0, ink))
                        .child(text(words).font(type_::SMALL).color(palette.foreground)),
                ],
                palette,
            )
        });
    let reviewers = detail.map(|detail| {
        detail
            .reviewers
            .iter()
            .enumerate()
            .map(|(index, reviewer)| {
                author(
                    format!("prs/detail/reviewer/{index}"),
                    Some(&reviewer.login),
                    palette,
                )
            })
            .collect::<Vec<_>>()
    });
    col()
        .w_full()
        .gap(6.0)
        .children(reviewers.map(|reviewers| {
            meta_row(
                "prs/detail/reviewers",
                Some(&icons::USERS),
                "Reviewers",
                96.0,
                reviewers,
                palette,
            )
        }))
        .children((!labels_of.is_empty()).then(|| {
            meta_row(
                "prs/detail/labels",
                Some(&icons::TAG),
                "Labels",
                96.0,
                labels_of
                    .iter()
                    .enumerate()
                    .map(|(index, label)| {
                        label_chip(format!("prs/detail/label/{index}"), label, None, palette)
                    })
                    .collect(),
                palette,
            )
        }))
        .children(checks)
}

/// The collapsible `Description`.
fn description<S: 'static>(
    detail: &PullRequestDetail,
    open: bool,
    kit: &rune_kit::Kit,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let section = col().key("prs/detail/description").w_full().gap(8.0).child(
        fold_heading(
            "prs/detail/description/toggle",
            "Description",
            open,
            palette,
        )
        .on_press(bind.send(PullRequestAction::ToggleDescription)),
    );
    if !open {
        return section;
    }
    section.child(if detail.body.trim().is_empty() {
        text("No description provided.")
            .font(type_::BODY)
            .color(palette.muted)
    } else {
        markdown(&detail.body, kit, palette).min_w(0.0)
    })
}

/// The collapsible `Comments (N)`, newest first.
fn comments<S: 'static>(
    detail: &PullRequestDetail,
    open: bool,
    now_ms: i64,
    kit: &rune_kit::Kit,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let section = col().key("prs/detail/comments").w_full().gap(8.0).child(
        fold_heading(
            "prs/detail/comments/toggle",
            &format!("Comments ({})", detail.comment_count),
            open,
            palette,
        )
        .on_press(bind.send(PullRequestAction::ToggleComments)),
    );
    if !open {
        return section;
    }
    if detail.comments_unavailable {
        return section.child(
            text("The conversation could not be read. Refresh to try again.")
                .key("prs/detail/comments/unavailable")
                .font(type_::BODY)
                .color(palette.muted),
        );
    }
    if detail.comments.is_empty() {
        return section.child(
            text("No comments yet.")
                .font(type_::BODY)
                .color(palette.muted),
        );
    }
    section.children(detail.comments.iter().map(|comment| {
        comment_card(
            format!("prs/detail/comment/{}", comment.id),
            comment.author.as_ref().map(|author| author.login.as_str()),
            comment.created_at,
            &comment.body,
            now_ms,
            kit,
            palette,
        )
    }))
}

/// The detail's body: the header, reviewers and labels, the description and the conversation.
/// Until the detail lands the listed row stands in and the rest waits.
fn detail_body<S: 'static>(
    entry: &PullRequestEntry,
    model: &PullRequestsPanel,
    now_ms: i64,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let detail = model.detail.as_ref();
    let mut body = col()
        .key("prs/detail/body")
        .w_full()
        .px(20.0)
        .pt(16.0)
        .pb(24.0)
        .gap(16.0)
        .child(heading(entry, detail, now_ms, palette))
        .child(people(entry, detail, palette));
    let Some(detail) = detail else {
        return body.child(match model.detail_error.as_deref() {
            Some(error) => empty_state(
                "prs/detail/failed",
                &icons::TRIANGLE_ALERT,
                "Could not load this pull request",
                error,
                Some(parts::action_button(
                    "prs/detail/retry",
                    "Retry",
                    ButtonLook::Outline,
                    true,
                    bind.send(PullRequestAction::RefreshDetail),
                    palette,
                )),
                palette,
            ),
            None => ghost_rows("prs/detail/loading", "Loading pull request…", palette),
        });
    };
    if let Some(error) = model.detail_error.as_deref() {
        body = body.child(banner(
            "prs/detail/stale",
            Tone::Warning,
            "Could not refresh this pull request",
            error,
            palette,
        ));
    }
    let kit = palette.kit();
    body.child(description(
        detail,
        !model.folded.description,
        &kit,
        bind,
        palette,
    ))
    .child(comments(
        detail,
        !model.folded.comments,
        now_ms,
        &kit,
        bind,
        palette,
    ))
}

/// The open pull request: its strip, the scrolling detail, and the composer docked under it.
fn detail_pane<S: 'static>(
    entry: &PullRequestEntry,
    model: &PullRequestsPanel,
    cx: Context<'_>,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    col()
        .key("prs/detail")
        .role("region")
        .label(format!("Pull request #{}", entry.number))
        .grow(1.0)
        .min_w(320.0)
        .h_full()
        .child(strip(entry, model, cx, bind, palette))
        .child(
            col()
                .key("prs/detail/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(16.0)
                .child(detail_body(entry, model, cx.now_ms, bind, palette)),
        )
        .children(model.detail.as_ref().map(|detail| {
            comment_dock(
                Dock {
                    key: "prs/detail",
                    blocked: (!detail.can_comment())
                        .then_some("You cannot comment on this pull request from here."),
                    field: &model.comment,
                    edit: comment_field,
                    send: PullRequestAction::Comment,
                    ready: model.can_send_comment(),
                    error: model.comment_error.as_deref(),
                },
                bind,
                palette,
            )
        }))
}

/// Reads the listing for the view's state, and the open pull request again.
pub fn load(app: &mut App) {
    load_list(app);
    load_detail(app, false);
}

fn load_list(app: &mut App) {
    let wake = super::workspace::utility_wake(app);
    let request = app.pull_requests.request(wake);
    app.send(UiCommand::Utility(request));
}

/// Reads the open pull request; `refresh` asks its host rather than a recent shared read.
fn load_detail(app: &mut App, refresh: bool) {
    let wake = super::workspace::utility_wake(app);
    if let Some(request) = app.pull_requests.detail_request(refresh, wake) {
        app.send(UiCommand::Utility(request));
    }
}

/// Takes what landed: the listing, the open pull request, and a posted comment, after which the
/// pull request is read again so the comment shows; whether anything did.
pub fn take_answers(app: &mut App) -> bool {
    let list = app.pull_requests.take_answer();
    let detail = app.pull_requests.take_detail();
    let comment = app.pull_requests.take_comment();
    if comment == Some(true) {
        load_detail(app, true);
    }
    list || detail || comment.is_some()
}

/// Opens source control on `project_id`'s checkout.
pub fn source_control(app: &mut App, project_id: &str) {
    let root = app.store.read(|state| {
        state
            .project(project_id)
            .map(|project| project.workspace_root.to_string())
    });
    app.open_panel(Panel::Git);
    if let Some(cwd) = root.filter(|root| app.git_cwd.as_deref() != Some(root.as_str())) {
        app.git_cwd = Some(cwd.clone());
        app.send(UiCommand::LoadGit { cwd });
    }
}

/// Where the view's actions go.
pub fn dispatch(app: &mut App, action: PullRequestAction) {
    if !app.pull_requests.reduce(&action) {
        return;
    }
    match action {
        PullRequestAction::Filter(_) | PullRequestAction::Refresh => load_list(app),
        PullRequestAction::Select(_) => load_detail(app, false),
        PullRequestAction::RefreshDetail => load_detail(app, true),
        PullRequestAction::Comment => {
            let wake = super::workspace::utility_wake(app);
            if let Some(request) = app.pull_requests.comment_request(wake) {
                app.send(UiCommand::Utility(request));
            }
        }
        PullRequestAction::OpenThread(thread_id) => {
            app.close_panel();
            app.select_thread(&thread_id);
        }
        PullRequestAction::StartThread { project_id, prompt } => {
            start_thread(app, &project_id, &prompt);
        }
        PullRequestAction::SourceControl(project_id) => source_control(app, &project_id),
        PullRequestAction::Sort(_)
        | PullRequestAction::ToggleSortMenu
        | PullRequestAction::CloseMenu
        | PullRequestAction::ClearSearch
        | PullRequestAction::CloseDetail
        | PullRequestAction::ToggleDescription
        | PullRequestAction::ToggleComments => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use t3_client_runtime::utility_rpc::PullRequestEntry;

    use super::{PullRequestAction, PullRequestSort, PullRequestsPanel};

    fn entry(number: u64, created: Option<i64>, updated: i64, lines: u64) -> PullRequestEntry {
        let mut entry: PullRequestEntry = serde_json::from_value(json!({
            "projectId": "p1", "repository": "pingdotgg/t3code", "number": number,
            "title": format!("#{number}"), "state": "open", "additions": lines
        }))
        .expect("an entry");
        entry.created_at = created;
        entry.updated_at = Some(updated);
        entry
    }

    #[test]
    fn the_sort_orders_what_is_shown_as_the_web_does() {
        let entries = [
            entry(1, Some(100), 900, 10),
            entry(2, None, 800, 0),
            entry(3, Some(300), 700, 500),
            entry(4, Some(200), 600, 1),
        ];
        let order = |sort: PullRequestSort| {
            let mut rows: Vec<&PullRequestEntry> = entries.iter().collect();
            sort.apply(&mut rows);
            rows.iter().map(|entry| entry.number).collect::<Vec<_>>()
        };
        assert_eq!(order(PullRequestSort::Updated), [1, 2, 3, 4], "as listed");
        assert_eq!(order(PullRequestSort::Newest), [3, 4, 1, 2], "undated last");
        assert_eq!(order(PullRequestSort::Oldest), [1, 4, 3, 2]);
        assert_eq!(
            order(PullRequestSort::Largest),
            [3, 1, 4, 2],
            "unmeasured last"
        );
        assert_eq!(order(PullRequestSort::Smallest), [4, 1, 3, 2]);
    }

    #[test]
    fn selecting_a_row_opens_it_beside_the_list_and_reads_its_detail() {
        let mut model = PullRequestsPanel {
            list: Some(t3_client_runtime::utility_rpc::PullRequestList {
                entries: vec![entry(7, Some(1), 2, 3)],
                ..Default::default()
            }),
            ..Default::default()
        };
        let link = model.list.as_ref().expect("listed").entries[0].link_key();
        assert!(
            !model.reduce(&PullRequestAction::Select("nobody#1".into())),
            "an unlisted row opens nothing"
        );
        assert!(model.reduce(&PullRequestAction::Select(link.clone())));
        assert_eq!(model.selected.as_ref().map(|entry| entry.number), Some(7));
        assert!(
            model.detail_request(false, None).is_some(),
            "the open row's detail is asked for"
        );
        assert!(
            !model.reduce(&PullRequestAction::Select(link)),
            "the open row again reads nothing"
        );
        assert!(!model.reduce(&PullRequestAction::CloseDetail));
        assert!(model.selected.is_none() && model.detail_request(false, None).is_none());
    }
}
