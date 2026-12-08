//! The Usage view (`_chat.usage.tsx`): each provider's usage limits with their reset countdowns,
//! this workspace's activity counted from the synced shell, and the period's token and cost
//! totals from `server.getUsageSummary`, in the route modal Settings opens in (`AppRouteModal`).

use rune::{Color, Cursor, El, col, el, row, text};
use t3_client_runtime::utility_rpc::{
    Activity, Feed, Fetched, LimitWindow, ProviderLimits, ProviderUsage, UsageReport, UsageTotals,
    UtilityRequest, Wake,
};
use t3_client_runtime::view_model::age_label;

use super::pull_requests_panel::{page, refresh_button, segment, segment_track};
use crate::app::{App, UiCommand};
use crate::icons;
use crate::provider_icons::{provider_glyph, provider_mark};
use crate::theme::{Palette, type_};
use crate::view::parts::{Bind, Tone, banner, card, empty_state, fade};
use crate::view::{dialog_size, glyph, icon_button, route_modal};

/// The periods the totals cover (`WINDOW_OPTIONS`).
pub const PERIODS: [(u16, &str); 4] = [
    (1, "Past 24h"),
    (7, "7 days"),
    (30, "30 days"),
    (90, "90 days"),
];

/// Below this much remaining a limit bar turns to the warning ink.
const LOW_PERCENT: u8 = 25;

/// Below this much remaining a limit bar turns to the error ink.
const CRITICAL_PERCENT: u8 = 10;

/// What the Usage view asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageAction {
    /// Total another period.
    Period(u16),
    /// Probe the limits again and rescan the period.
    Refresh,
}

/// The view's model: the period, and the last report.
pub struct UsageView {
    /// How many days, ending today, the totals cover.
    pub days: u16,
    /// The last report that arrived.
    pub report: Option<UsageReport>,
    /// Why the last read failed.
    pub error: Option<String>,
    /// Whether the server cannot report usage at all.
    pub unsupported: bool,
    /// Where reads land.
    pub feed: Feed<UsageReport>,
}

impl Default for UsageView {
    fn default() -> Self {
        Self {
            days: 7,
            report: None,
            error: None,
            unsupported: false,
            feed: Feed::default(),
        }
    }
}

impl UsageView {
    /// Asks for the report; `refresh` probes the limits again first.
    pub fn request(&mut self, now_ms: i64, refresh: bool, wake: Option<Wake>) -> UtilityRequest {
        UtilityRequest::Usage {
            days: self.days,
            now_ms,
            refresh,
            ticket: self.feed.ask(wake),
        }
    }

    /// Takes an answer that landed; whether one did.
    pub fn take_answer(&mut self) -> bool {
        let Some(answer) = self.feed.take() else {
            return false;
        };
        match answer {
            Fetched::Ready(report) => {
                self.report = Some(report);
                self.error = None;
                self.unsupported = false;
            }
            Fetched::Unsupported => self.unsupported = true,
            Fetched::Failed(error) => self.error = Some(error),
        }
        true
    }

    /// Whether a read is out.
    #[must_use]
    pub fn loading(&self) -> bool {
        self.feed.is_pending()
    }

    /// Applies what the view handles itself; whether the host has work to do.
    pub fn reduce(&mut self, action: UsageAction) -> bool {
        match action {
            UsageAction::Period(days) if days == self.days => false,
            UsageAction::Period(days) => {
                self.days = days;
                true
            }
            UsageAction::Refresh => true,
        }
    }
}

/// `12`, `3.4K`, `1.2M`, `5B`: a count to one decimal of its unit.
#[must_use]
pub fn compact(count: u64) -> String {
    const UNITS: [(u64, &str); 3] = [(1_000, "K"), (1_000_000, "M"), (1_000_000_000, "B")];
    let tenths = |unit: u64| count.saturating_mul(10).saturating_add(unit / 2) / unit;
    let Some(mut index) = UNITS.iter().rposition(|(unit, _)| count >= *unit) else {
        return count.to_string();
    };
    // 999,960 rounds to a thousand thousands, which reads as the next unit.
    while index + 1 < UNITS.len() && tenths(UNITS[index].0) >= 10_000 {
        index += 1;
    }
    let (unit, suffix) = UNITS[index];
    let tenths = tenths(unit);
    if tenths % 10 == 0 || tenths >= 1_000 {
        format!("{}{suffix}", tenths / 10)
    } else {
        format!("{}.{}{suffix}", tenths / 10, tenths % 10)
    }
}

/// `$1.25`, `<$0.01` for a cost too small to show.
#[must_use]
pub fn dollars(cost: f64) -> String {
    if cost > 0.0 && cost < 0.005 {
        "<$0.01".to_owned()
    } else {
        format!("${cost:.2}")
    }
}

/// `part` of `whole` as a fraction from 0 to 1, in thousandths.
fn share(part: u64, whole: u64) -> f32 {
    let permille = part.saturating_mul(1_000) / whole.max(1);
    f32::from(u16::try_from(permille.min(1_000)).unwrap_or(1_000)) / 1_000.0
}

/// The bar's ink for what is left: the action colour, the warning under 25%, the error under 10%.
pub fn limit_ink(remaining: u8, palette: &Palette) -> Color {
    if remaining < CRITICAL_PERCENT {
        palette.error
    } else if remaining < LOW_PERCENT {
        palette.warning
    } else {
        palette.primary
    }
}

/// The name of a usage provider kind (`PROVIDER_PRESENTATION`).
fn provider_name(kind: &str) -> String {
    match kind {
        "claude" => "Claude".to_owned(),
        "codex" => "Codex".to_owned(),
        "grok" => "Grok".to_owned(),
        "cursor" => "Cursor".to_owned(),
        "opencode" => "OpenCode".to_owned(),
        "antigravity" => "Antigravity".to_owned(),
        "pi" => "Pi".to_owned(),
        "muse" => "Muse".to_owned(),
        other => other.to_owned(),
    }
}

/// A section heading: a semibold title over a muted line.
fn heading(key: &str, title: &str, detail: &str, palette: &Palette) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .gap(2.0)
        .child(
            text(title.to_owned())
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        )
        .child(
            text(detail.to_owned())
                .font(type_::SMALL)
                .color(palette.muted)
                .wrap(),
        )
}

/// One window: its label and what is left, the bar, and when it resets (`LimitWindows`).
fn window_row(key: String, window: &LimitWindow, now_ms: i64, palette: &Palette) -> El {
    let remaining = window.remaining_percent();
    let ink = limit_ink(remaining, palette);
    let resets = window.resets_in(now_ms).unwrap_or_default();
    let summary = if resets.is_empty() {
        format!("{}: {remaining}% left", window.label)
    } else {
        format!(
            "{}: {remaining}% left, {}",
            window.label,
            resets.to_lowercase()
        )
    };
    let mut track = el()
        .key(format!("{key}/bar"))
        .role("img")
        .label(summary.clone())
        .help(summary)
        .h(12.0)
        .grow(1.0)
        .min_w(48.0)
        .radius(6.0)
        .fill(palette.surface_muted)
        .clip_rounded(6.0);
    if remaining > 0 {
        track = track.child(
            el().h_full()
                .w_frac(f32::from(remaining) / 100.0)
                .radius(6.0)
                .fill(ink),
        );
    }
    row()
        .key(key)
        .w_full()
        .gap(16.0)
        .center_y()
        .child(
            row()
                .w(176.0)
                .shrink()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(window.label.clone())
                        .font(type_::SMALL)
                        .color(palette.muted)
                        .truncate()
                        .min_w(0.0)
                        .grow(1.0)
                        .shrink(),
                )
                .child(
                    text(format!("{remaining}% left"))
                        .font(type_::SMALL_MEDIUM)
                        .color(palette.foreground),
                ),
        )
        .child(track)
        .child(
            text(resets)
                .font(type_::SMALL)
                .color(palette.muted)
                .align(rune::Align::End)
                .w(120.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
}

fn limits_card(limits: &ProviderLimits, now_ms: i64, palette: &Palette) -> El {
    let key = format!("usage/limits/{}", limits.provider.instance_id);
    let checked = limits
        .checked_at
        .map(|checked| match age_label(now_ms - checked).as_str() {
            "now" => "Checked just now".to_owned(),
            age => format!("Checked {age} ago"),
        });
    let header = row()
        .key(format!("{key}/header"))
        .w_full()
        .gap(8.0)
        .center_y()
        .child(provider_mark(&limits.provider, 18.0, palette))
        .child(
            text(limits.provider.label().to_owned())
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground)
                .truncate()
                .min_w(0.0)
                .grow(1.0)
                .shrink(),
        )
        .children(checked.map(|words| {
            text(words)
                .key(format!("{key}/checked"))
                .font(type_::SMALL)
                .color(palette.muted)
        }));
    let mut body = col().w_full().gap(10.0).child(header);
    for (index, window) in limits.windows.iter().enumerate() {
        body = body.child(window_row(
            format!("{key}/window/{index}"),
            window,
            now_ms,
            palette,
        ));
    }
    if let Some(note) = limits.note.as_deref() {
        body = body.child(
            text(note.to_owned())
                .key(format!("{key}/note"))
                .font(type_::SMALL)
                .color(palette.muted)
                .wrap(),
        );
    }
    card(key, palette).padding(16.0).child(body)
}

/// A stat tile: a muted label over a figure.
fn tile(key: &str, label: &str, value: String, palette: &Palette) -> El {
    card(key.to_owned(), palette)
        .px(14.0)
        .py(12.0)
        .gap(4.0)
        .min_w(0.0)
        .child(
            text(label.to_owned())
                .font(type_::SMALL)
                .color(palette.muted)
                .truncate(),
        )
        .child(
            text(value)
                .key(format!("{key}/value"))
                .font(type_::HEADING)
                .color(palette.foreground)
                .truncate(),
        )
}

/// Tiles in as many equal columns as `width` fits, at least 140 points each.
fn tiles(key: &str, items: Vec<El>, width: f32) -> El {
    let mut columns: u16 = 1;
    while usize::from(columns) < items.len() && f32::from(columns + 1) * 152.0 - 12.0 <= width {
        columns += 1;
    }
    el().key(key.to_owned())
        .w_full()
        .equal_columns(usize::from(columns))
        .gap(12.0)
        .children(items)
}

fn activity_section(activity: Activity, width: f32, palette: &Palette) -> Vec<El> {
    let count = |value: usize| value.to_string();
    vec![
        heading(
            "usage/activity",
            "Activity",
            "This workspace's projects, threads and turns, counted from what is synced here.",
            palette,
        ),
        tiles(
            "usage/activity/tiles",
            vec![
                tile(
                    "usage/activity/projects",
                    "Projects",
                    count(activity.projects),
                    palette,
                ),
                tile(
                    "usage/activity/threads",
                    "Threads",
                    count(activity.threads),
                    palette,
                ),
                tile(
                    "usage/activity/working",
                    "Working now",
                    count(activity.working),
                    palette,
                ),
                tile(
                    "usage/activity/turns",
                    "Threads with turns",
                    count(activity.with_turns),
                    palette,
                ),
                tile(
                    "usage/activity/items",
                    "Timeline items",
                    compact(activity.items),
                    palette,
                ),
                tile(
                    "usage/activity/archived",
                    "Archived",
                    count(activity.archived),
                    palette,
                ),
            ],
            width,
        ),
    ]
}

fn provider_share(index: usize, usage: &ProviderUsage, total: u64, palette: &Palette) -> El {
    let key = format!("usage/providers/{index}");
    let (kind, tokens, cost) = (usage.provider.as_str(), usage.tokens, usage.cost_usd);
    let fraction = share(tokens, total);
    row()
        .key(key.clone())
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            row()
                .w(180.0)
                .shrink()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(provider_glyph(kind, 16.0, palette.foreground))
                .child(
                    text(provider_name(kind))
                        .font(type_::BODY)
                        .color(palette.foreground)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                ),
        )
        .child(
            el().key(format!("{key}/bar"))
                .h(8.0)
                .grow(1.0)
                .min_w(48.0)
                .radius(4.0)
                .fill(palette.surface_muted)
                .clip_rounded(4.0)
                .child(
                    el().h_full()
                        .w_frac(fraction)
                        .radius(4.0)
                        .fill(fade(palette.foreground, 0.7)),
                ),
        )
        .child(
            text(format!("{} tokens · {}", compact(tokens), dollars(cost)))
                .font(type_::SMALL)
                .color(palette.muted)
                .align(rune::Align::End)
                .w(150.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
}

fn ready_totals(totals: &UsageTotals, width: f32, palette: &Palette) -> Vec<El> {
    let mut section = Vec::new();
    if totals.access_requests > 0 {
        let detail = if totals.access_requests == 1 {
            "1 provider needs usage access before T3 Code reads its transcripts.".to_owned()
        } else {
            format!(
                "{} providers need usage access before T3 Code reads their transcripts.",
                totals.access_requests
            )
        };
        section.push(banner(
            "usage/totals/access",
            Tone::Info,
            "Some providers are not counted",
            &detail,
            palette,
        ));
    }
    let figures = [
        ("tokens", "Processed tokens", compact(totals.tokens)),
        ("cached", "Cached input", compact(totals.cached_input)),
        ("uncached", "Uncached input", compact(totals.uncached_input)),
        ("output", "Output", compact(totals.output)),
        ("cost", "Cost", dollars(totals.cost_usd)),
        (
            "savings",
            "Cache savings",
            dollars(totals.cache_savings_usd),
        ),
    ];
    section.push(tiles(
        "usage/totals/tiles",
        figures
            .into_iter()
            .map(|(key, label, value)| tile(&format!("usage/totals/{key}"), label, value, palette))
            .collect(),
        width,
    ));
    section.push(if totals.providers.is_empty() {
        text("No activity in this window.")
            .key("usage/totals/empty")
            .font(type_::BODY)
            .color(palette.muted)
    } else {
        card("usage/providers".into(), palette)
            .padding(16.0)
            .gap(10.0)
            .children(
                totals
                    .providers
                    .iter()
                    .enumerate()
                    .map(|(index, provider)| {
                        provider_share(index, provider, totals.tokens, palette)
                    }),
            )
    });
    if totals.refreshing {
        section.push(
            text("Reading the latest transcripts; refresh for fresh totals.")
                .key("usage/totals/refreshing")
                .font(type_::SMALL)
                .color(palette.muted),
        );
    }
    section
}

fn totals_section(
    view: &UsageView,
    totals: &Fetched<UsageTotals>,
    width: f32,
    palette: &Palette,
) -> Vec<El> {
    let period = PERIODS
        .iter()
        .find(|(days, _)| *days == view.days)
        .map_or("This period", |(_, label)| *label);
    let mut section = vec![heading(
        "usage/totals",
        &format!("Tokens and cost · {period}"),
        "Read from the providers' transcripts on this server; cost is an API-priced estimate (UTC days).",
        palette,
    )];
    match totals {
        Fetched::Unsupported => section.push(
            text("This server does not report token usage yet.")
                .key("usage/totals/unsupported")
                .font(type_::BODY)
                .color(palette.muted),
        ),
        Fetched::Failed(error) => section.push(banner(
            "usage/totals/failed",
            Tone::Warning,
            "Could not read token usage",
            error,
            palette,
        )),
        Fetched::Ready(totals) => section.extend(ready_totals(totals, width, palette)),
    }
    section
}

fn toolbar<S: 'static>(
    view: &UsageView,
    bind: Bind<S, UsageView, UsageAction>,
    palette: &Palette,
) -> El {
    let mut periods = segment_track("usage/period", "Usage period", palette);
    for (days, label) in PERIODS {
        periods = periods.child(
            segment(
                format!("usage/period/{days}"),
                label,
                days == view.days,
                palette,
            )
            .on_press(bind.send(UsageAction::Period(days))),
        );
    }
    row()
        .key("usage/toolbar")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(glyph(&icons::CHART, 16.0, palette.muted))
                .child(
                    text("Limits, activity and spend")
                        .font(type_::SMALL)
                        .color(palette.muted)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                ),
        )
        .child(periods)
        .child(refresh_button(
            "usage/refresh",
            "Refresh usage",
            view.loading(),
            bind.send(UsageAction::Refresh),
            palette,
        ))
}

/// The view, `width` points wide, filling its parent.
pub fn render<S: 'static>(
    view: &UsageView,
    activity: Activity,
    now_ms: i64,
    width: f32,
    bind: Bind<S, UsageView, UsageAction>,
    palette: &Palette,
) -> El {
    let inner = (width.min(super::pull_requests_panel::PAGE_MAX_WIDTH) - 48.0).max(0.0);
    let mut content = vec![toolbar(view, bind, palette)];
    if let Some(error) = view.error.as_deref() {
        content.push(banner(
            "usage/failed",
            Tone::Warning,
            if view.report.is_some() {
                "Showing the last usage loaded"
            } else {
                "Could not load usage"
            },
            error,
            palette,
        ));
    }
    content.push(heading(
        "usage/limits",
        "Limits",
        "What each provider's plan has left, and when it resets.",
        palette,
    ));
    match view.report.as_ref() {
        Some(report) if report.limits.is_empty() => content.push(
            text("No provider reports usage limits. Sign in to a provider with a plan to see them here.")
                .key("usage/limits/empty")
                .font(type_::BODY)
                .color(palette.muted)
                .wrap(),
        ),
        Some(report) => content.push(
            col()
                .key("usage/limits/cards")
                .w_full()
                .gap(12.0)
                .children(report.limits.iter().map(|limits| limits_card(limits, now_ms, palette))),
        ),
        None if view.unsupported => content.push(empty_state(
            "usage/unsupported",
            &icons::CHART,
            "Usage unavailable",
            "Update your T3 Code server to see usage.",
            None,
            palette,
        )),
        None => content.push(
            text(if view.loading() { "Loading limits…" } else { "Limits load when the server is reachable." })
                .key("usage/limits/loading")
                .font(type_::BODY)
                .color(palette.muted),
        ),
    }
    content.extend(activity_section(activity, inner, palette));
    if let Some(report) = view.report.as_ref() {
        content.extend(totals_section(view, &report.totals, inner, palette));
    }
    page("usage", "Usage", content, palette)
}

/// The modal's header (`UsagePage`'s `min-h-12` bar): the `Usage` title, then its close button.
fn header(palette: &Palette) -> El {
    row()
        .key("usage/modal/header")
        .w_full()
        .h(48.0)
        .pl(20.0)
        .pr(8.0)
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(
            text("Usage")
                .role("heading")
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            icon_button("usage/modal/close", "Close usage", &icons::X, palette)
                .cursor(Cursor::Pointer)
                .on_press(App::close_overlay),
        )
}

/// The view in its route modal over the whole `window`, as `/usage` opens on the web.
pub fn modal(app: &App, palette: &Palette, window: (f32, f32)) -> [El; 2] {
    let (width, _) = dialog_size(window);
    let body = render(
        &app.usage,
        app.store.read(t3_client_runtime::utility_rpc::activity),
        app.now_ms,
        width,
        Bind {
            model: |app: &mut App| &mut app.usage,
            dispatch,
        },
        palette,
    );
    let dialog = col()
        .key("usage/modal")
        .label("Usage")
        .child(header(palette))
        .child(col().w_full().grow(1.0).min_h(0.0).child(body));
    route_modal("usage/modal", dialog, palette, window.0)
}

/// Reads the report; `refresh` probes the limits again first.
pub fn load(app: &mut App, refresh: bool) {
    let wake = super::workspace::utility_wake(app);
    let now_ms = crate::app::now_ms();
    let request = app.usage.request(now_ms, refresh, wake);
    app.send(UiCommand::Utility(request));
}

/// Where the view's actions go.
pub fn dispatch(app: &mut App, action: UsageAction) {
    if app.usage.reduce(action) {
        load(app, action == UsageAction::Refresh);
    }
}

#[cfg(test)]
mod tests {
    use super::{compact, dollars, share};

    #[test]
    fn counts_and_costs_read_the_way_the_web_writes_them() {
        assert_eq!(compact(999), "999");
        assert_eq!(compact(1_000), "1K");
        assert_eq!(compact(3_450), "3.5K");
        assert_eq!(compact(999_960), "1M");
        assert_eq!(compact(1_240_000), "1.2M");
        assert_eq!(compact(5_000_000_000), "5B");
        assert_eq!(dollars(1.25), "$1.25");
        assert_eq!(dollars(0.001), "<$0.01");
        assert_eq!(dollars(0.0), "$0.00");
        assert!((share(1, 4) - 0.25).abs() < 1e-6);
        assert!(
            (share(5, 0) - 1.0).abs() < 1e-6,
            "an empty whole is all one part"
        );
    }
}
