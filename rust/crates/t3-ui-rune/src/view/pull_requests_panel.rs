//! The Pull requests view (`_chat.pull-requests.tsx`): every project's pull requests from
//! `pullRequests.list`, filtered by state and searched in place, grouped as the web groups them,
//! each row opening on its host or jumping to its linked thread. Also the row, segment and
//! placeholder pieces the Issues view shares, as the web's `IssueRow` shares `PullRequestListRow`.

use rune::tok::TextStyle;
use rune::{Align, Color, Cursor, El, Icon, ScrollSpec, TextEdit, Tx, col, el, row, text};
use t3_client_runtime::utility_rpc::{
    ChecksState, Feed, Fetched, Label, Mergeability, PullRequestEntry, PullRequestGroup,
    PullRequestList, PullRequestState, PullRequestStateFilter, ReviewDecision, ThreadLinks,
    UtilityRequest, Wake,
};
use t3_client_runtime::view_model::age_label;

use crate::app::{App, Panel, UiCommand};
use crate::icons;
use crate::theme::{Palette, metrics, mix_srgb, srgb, srgba, type_};
use crate::view::parts::{self, Bind, Tone, banner, empty_state, fade, line_counts};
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
    match entry.state {
        PullRequestState::Merged => (&icons::GIT_MERGE, merged_ink(palette), "Merged"),
        PullRequestState::Closed => (
            &icons::GIT_PULL_REQUEST_CLOSED,
            closed_ink(palette),
            "Closed",
        ),
        _ if entry.is_draft => (&icons::GIT_PULL_REQUEST_DRAFT, draft_ink(palette), "Draft"),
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

/// What the Pull requests view asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullRequestAction {
    /// List another state.
    Filter(PullRequestStateFilter),
    /// Read the list again.
    Refresh,
    /// Empty the search.
    ClearSearch,
    /// Open the thread linked to a pull request.
    OpenThread(String),
    /// Open source control on a pull request's project.
    SourceControl(String),
}

/// The view's model: the filter and search, and the last listing.
#[derive(Default)]
pub struct PullRequestsPanel {
    /// The state listed.
    pub state: PullRequestStateFilter,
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
}

impl PullRequestsPanel {
    /// Asks for the listing; the request goes to the runtime thread.
    pub fn request(&mut self, wake: Option<Wake>) -> UtilityRequest {
        UtilityRequest::PullRequests {
            state: self.state,
            ticket: self.feed.ask(wake),
        }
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

    /// Whether a read is out.
    #[must_use]
    pub fn loading(&self) -> bool {
        self.feed.is_pending()
    }

    /// The loaded rows the search finds: number, title, repository, branch, author or label.
    #[must_use]
    pub fn visible(&self) -> Vec<&PullRequestEntry> {
        let needle = parts::query(&self.search);
        let needle = needle.trim_start_matches('#');
        self.list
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
            .collect()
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
            PullRequestAction::ClearSearch => {
                self.search = TextEdit::default();
                false
            }
            _ => true,
        }
    }
}

/// What the view reads besides its model.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    /// The clock ages count from.
    pub now_ms: i64,
    /// Which thread each pull request and issue is linked to.
    pub links: &'a ThreadLinks,
    /// How many projects the workspace has.
    pub projects: usize,
}

fn pull_request_row<S: 'static>(
    entry: &PullRequestEntry,
    show_repository: bool,
    cx: Context<'_>,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let key = format!("prs/row/{}/{}", entry.repository, entry.number);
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
        meta.push(
            text(entry.repository.clone())
                .font(MICRO)
                .color(palette.muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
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
        open_link::<S>(entry.url.clone()),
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

fn group_icon(group: PullRequestGroup) -> &'static Icon {
    match group {
        PullRequestGroup::Authored => &icons::PEN_LINE,
        PullRequestGroup::ReviewRequested => &icons::EYE,
        PullRequestGroup::Others => &icons::USERS,
    }
}

fn toolbar<S: 'static>(
    model: &PullRequestsPanel,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let search = bind
        .field(
            &model.search,
            |model| &mut model.search,
            "Search pull requests",
            "Search pull requests",
        )
        .leading_icon(&icons::SEARCH)
        .build(&palette.kit());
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
    row()
        .key("prs/toolbar")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(row().key("prs/search").grow(1.0).min_w(200.0).child(search))
        .child(states)
        .child(refresh_button(
            "prs/refresh",
            "Refresh pull requests",
            model.loading(),
            bind.send(PullRequestAction::Refresh),
            palette,
        ))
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
    if cx.projects == 0 {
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

/// The view, filling its parent.
pub fn render<S: 'static>(
    model: &PullRequestsPanel,
    cx: Context<'_>,
    bind: Bind<S, PullRequestsPanel, PullRequestAction>,
    palette: &Palette,
) -> El {
    let mut content = vec![toolbar(model, bind, palette)];
    let Some(list) = model.list.as_ref() else {
        content.push(if model.unsupported {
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
        });
        return page("prs", "Pull requests", content, palette);
    };
    if let Some(error) = model.error.as_deref() {
        content.push(banner(
            "prs/stale",
            Tone::Warning,
            "Showing the last pull requests loaded",
            error,
            palette,
        ));
    }
    content.extend(notices(list, palette));
    let rows = model.visible();
    if rows.is_empty() {
        content.push(empty(model, cx, bind, palette));
        return page("prs", "Pull requests", content, palette);
    }
    let show_repository = rows
        .iter()
        .any(|entry| !entry.repository.eq_ignore_ascii_case(&rows[0].repository));
    let groups = list.groups(&rows);
    let mut sections = col().key("prs/groups").w_full().gap(12.0);
    for (group, entries) in groups {
        let slug = match group {
            PullRequestGroup::Authored => "authored",
            PullRequestGroup::ReviewRequested => "review",
            PullRequestGroup::Others => "others",
        };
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
    page("prs", "Pull requests", content, palette)
}

/// Reads the listing for the view's state.
pub fn load(app: &mut App) {
    let wake = super::workspace::utility_wake(app);
    let request = app.pull_requests.request(wake);
    app.send(UiCommand::Utility(request));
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
        PullRequestAction::Filter(_) | PullRequestAction::Refresh => load(app),
        PullRequestAction::OpenThread(thread_id) => {
            app.close_panel();
            app.select_thread(&thread_id);
        }
        PullRequestAction::SourceControl(project_id) => source_control(app, &project_id),
        PullRequestAction::ClearSearch => {}
    }
}
