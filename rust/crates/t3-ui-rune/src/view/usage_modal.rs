//! The Usage view (`_chat.usage.tsx`, `UsagePage`): each provider's usage limits with their
//! pace and reset countdowns, or the period's cost or tokens from `server.getUsageSummary`, in the
//! route modal Settings opens in (`AppRouteModal`). `c` / `t` / `l` pick the metric and
//! `⌘⇧1`–`⌘⇧4` the period (`usageShortcuts.ts`).

use rune::tok::TextStyle;
use rune::{Color, Cursor, El, Key, KeyEvent, Shape, col, el, row, text};
use t3_client_runtime::utility_rpc::{
    Feed, Fetched, LimitWindow, ProviderLimits, ProviderUsage, UsageReport, UsageTotals,
    UtilityRequest, Wake,
};
use t3_client_runtime::view_model::age_label;

use super::pull_requests_panel::{page, segment, segment_track};
use crate::app::{App, Overlay, UiCommand};
use crate::icons;
use crate::provider_icons::{provider_glyph, provider_mark};
use crate::theme::{Palette, metrics, mix_srgb, srgb, type_};
use crate::view::parts::{self, Bind, Tone, banner, empty_state};
use crate::view::{glyph, icon_button, route_modal};

/// The periods the totals cover (`WINDOW_OPTIONS`), with their `⌘⇧` digit.
pub const PERIODS: [(u16, &str, char); 4] = [
    (1, "Past 24h", '1'),
    (7, "7 days", '2'),
    (30, "30 days", '3'),
    (90, "90 days", '4'),
];

/// `text-4xl font-semibold`: the period's cost or tokens.
const FIGURE: TextStyle = TextStyle::new(36.0, 600.0).lh(40.0);

/// `text-3xl font-semibold`: what a limit has left.
const LEFT: TextStyle = TextStyle::new(30.0, 600.0).lh(36.0);

/// `text-base font-medium`: a total.
const TOTAL: TextStyle = TextStyle::new(16.0, 500.0).lh(24.0);

/// `text-2xs`: a provider's session count, a refill chip.
const TINY: TextStyle = TextStyle::new(11.0, 400.0).lh(16.0);

/// What the view shows (`METRIC_OPTIONS`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UsageMetric {
    /// The API-priced estimate.
    Cost,
    /// Tokens processed.
    Tokens,
    /// What each provider's plan has left.
    #[default]
    Limits,
}

impl UsageMetric {
    /// Every metric, in the web's order.
    pub const ALL: [Self; 3] = [Self::Cost, Self::Tokens, Self::Limits];

    /// As the metric tabs label it.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Cost => "Cost",
            Self::Tokens => "Tokens",
            Self::Limits => "Limits",
        }
    }

    /// Its key segment.
    #[must_use]
    pub fn slug(self) -> &'static str {
        match self {
            Self::Cost => "cost",
            Self::Tokens => "tokens",
            Self::Limits => "limits",
        }
    }

    /// The plain key that picks it (`usage.cost`, `usage.tokens`, `usage.limits`).
    fn key(self) -> char {
        match self {
            Self::Cost => 'c',
            Self::Tokens => 't',
            Self::Limits => 'l',
        }
    }
}

/// What the Usage view asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageAction {
    /// Show another metric.
    Metric(UsageMetric),
    /// Total another period.
    Period(u16),
    /// Probe the limits again and rescan the period.
    Refresh,
}

/// The view's model: the metric and period (`usagePagePreferences`' defaults), and the last
/// report.
pub struct UsageView {
    /// What is shown.
    pub metric: UsageMetric,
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
            metric: UsageMetric::Limits,
            days: 30,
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

    /// Applies what the view handles itself; whether the host has work to do. Limits are always
    /// current, so they have no period.
    pub fn reduce(&mut self, action: UsageAction) -> bool {
        match action {
            UsageAction::Metric(metric) => {
                self.metric = metric;
                false
            }
            UsageAction::Period(days)
                if days == self.days || self.metric == UsageMetric::Limits =>
            {
                false
            }
            UsageAction::Period(days) => {
                self.days = days;
                true
            }
            UsageAction::Refresh => true,
        }
    }
}

/// What a key does while Usage is open (`resolveUsageShortcut`): `c` / `t` / `l` pick the
/// metric, `⌘⇧1`–`⌘⇧4` the period; nothing while a text field has focus.
#[must_use]
pub fn shortcut_action(event: &KeyEvent, text_focused: bool) -> Option<UsageAction> {
    if text_focused {
        return None;
    }
    let mods = event.mods;
    match &event.key {
        Key::Text(typed) if !(mods.cmd || mods.ctrl || mods.alt || mods.shift) => {
            let mut chars = typed.chars();
            let (Some(typed), None) = (chars.next(), chars.next()) else {
                return None;
            };
            UsageMetric::ALL
                .into_iter()
                .find(|metric| metric.key() == typed.to_ascii_lowercase())
                .map(UsageAction::Metric)
        }
        _ if mods.shift && !mods.alt => {
            // US layouts type `!@#$` with Shift held.
            let digit = match crate::app::command_char(event)? {
                '!' => '1',
                '@' => '2',
                '#' => '3',
                '$' => '4',
                other => other,
            };
            PERIODS
                .iter()
                .find(|(.., key)| *key == digit)
                .map(|(days, ..)| UsageAction::Period(*days))
        }
        _ => None,
    }
}

/// Runs a Usage shortcut while Usage is open; whether `event` was one.
pub fn shortcut(app: &mut App, event: &KeyEvent, text_focused: bool) -> bool {
    if app.overlay != Overlay::Usage {
        return false;
    }
    let Some(action) = shortcut_action(event, text_focused) else {
        return false;
    };
    dispatch(app, action);
    true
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

/// `formatPercent`: one decimal, never rounding a part up to the whole or down to nothing.
fn percent(fraction: f64) -> String {
    let percent = fraction * 100.0;
    if percent > 0.0 && percent < 0.1 {
        "<0.1%".to_owned()
    } else if percent < 100.0 && percent > 99.9 {
        ">99.9%".to_owned()
    } else {
        let rounded = format!("{percent:.1}");
        format!("{}%", rounded.trim_end_matches(".0"))
    }
}

/// A usage provider's colour (`PROVIDER_PRESENTATION`, `barColor`), by usage kind or driver.
fn provider_color(kind: &str, palette: &Palette) -> Color {
    match kind {
        "claude" | "claudeAgent" => srgb(0xd9_7757),
        "grok" => mix_srgb(palette.background, palette.foreground, 0.72),
        "cursor" => srgb(0x8b_8b8b),
        "opencode" => srgb(0x5b_9bbd),
        "antigravity" => srgb(0x8c_7bd1),
        "pi" => srgb(0x4d_9f8a),
        "muse" => srgb(0x08_66ff),
        _ => palette.foreground,
    }
}

/// The name of a usage provider kind (`PROVIDER_PRESENTATION`).
fn provider_name(kind: &str) -> String {
    match kind {
        "claude" => "Claude Code".to_owned(),
        "codex" => "Codex".to_owned(),
        "grok" => "Grok".to_owned(),
        "cursor" => "Cursor".to_owned(),
        "opencode" => "OpenCode".to_owned(),
        "antigravity" => "Antigravity".to_owned(),
        "pi" => "Pi".to_owned(),
        "muse" => "Muse Code".to_owned(),
        other => other.to_owned(),
    }
}

/// How spending runs against the window (`LimitPace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pace {
    Ahead,
    On,
    Under,
}

/// How much of `window` has passed at `now_ms`, 0 to 1 (`elapsedShare`).
fn elapsed(window: &LimitWindow, now_ms: i64) -> Option<f64> {
    let length = i64::try_from(window.window_duration_mins?)
        .ok()?
        .checked_mul(60_000)?;
    if length <= 0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)] // reason: milliseconds well inside f64's exact range
    let share = (length - (window.resets_at? - now_ms)) as f64 / length as f64;
    Some(share.clamp(0.0, 1.0))
}

/// `paceOf`: more than five points either side of even spending is ahead or under.
fn pace(window: &LimitWindow, now_ms: i64) -> Option<Pace> {
    let gap = window.used_percent - elapsed(window, now_ms)? * 100.0;
    Some(if gap > 5.0 {
        Pace::Ahead
    } else if gap < -5.0 {
        Pace::Under
    } else {
        Pace::On
    })
}

/// The pace glyph, its words as tooltip and accessible name (`PaceIcon`).
fn pace_mark(key: String, pace: Pace, palette: &Palette) -> El {
    let (icon, words) = match pace {
        Pace::Ahead => (
            &icons::TRENDING_UP,
            "Ahead of pace: spending faster than the window elapses",
        ),
        Pace::On => (&icons::GAUGE, "On pace with the window"),
        Pace::Under => (
            &icons::TRENDING_DOWN,
            "Under pace: headroom left for the rest of the window",
        ),
    };
    el().key(key)
        .role("img")
        .label(words.to_owned())
        .help(words.to_owned())
        .child(glyph(icon, 14.0, palette.muted))
}

/// `PoolBar`: what is left in the provider's colour on the muted track and the even-spending
/// line where it would be (both painted under the bar's words), the provider and its percentage,
/// and the refill countdown.
fn limit_bar(
    key: String,
    window: &LimitWindow,
    name: &str,
    color: Color,
    now_ms: i64,
    palette: &Palette,
) -> El {
    let remaining = window.remaining_percent();
    let refill = window
        .resets_in(now_ms)
        .map(|resets| format!("↻ {}", resets.trim_start_matches("Resets in ")));
    let summary = match &refill {
        Some(refill) => format!("{name}: {remaining}% left, {refill}"),
        None => format!("{name}: {remaining}% left"),
    };
    let fill = color.alpha(0.35);
    let tick = palette.foreground;
    let left = f32::from(remaining) / 100.0;
    #[allow(clippy::cast_possible_truncation)] // reason: a fraction of one
    let even = elapsed(window, now_ms).map(|passed| ((1.0 - passed) as f32).clamp(0.0, 1.0));
    row()
        .key(key)
        .role("img")
        .label(summary.clone())
        .help(summary)
        .h(32.0)
        .grow(1.0)
        .min_w(48.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .fill(palette.surface_muted)
        .clip_rounded(metrics::RADIUS_MD)
        .shape_with(move |[width, height], _| {
            let mut shape = Shape::new();
            if left > 0.0 {
                shape =
                    shape.rounded_rect([0.0, 0.0, width * left, height], metrics::RADIUS_MD, fill);
            }
            if let Some(even) = even {
                let at = (width * even).clamp(3.0, (width - 3.0).max(3.0));
                shape = shape.rounded_rect([at - 1.0, 2.0, 2.0, height - 4.0], 1.0, tick);
            }
            shape
        })
        .child(
            text(name.to_owned())
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(
            text(format!("{remaining}%"))
                .font(TextStyle::new(12.0, 600.0).lh(16.0))
                .color(palette.foreground),
        )
        .child(el().grow(1.0).h(1.0))
        .children(refill.map(|refill| {
            row()
                .px(6.0)
                .py(2.0)
                .radius(metrics::RADIUS_SM)
                .fill(palette.background.alpha(0.85))
                .child(text(refill).font(TINY).color(palette.foreground))
        }))
}

/// One window's card (`PoolWindowCard`): its name, what is left and the pace beside its bar.
fn window_card(
    key: &str,
    window: &LimitWindow,
    limits: &ProviderLimits,
    now_ms: i64,
    palette: &Palette,
) -> El {
    let remaining = window.remaining_percent();
    let stats = col()
        .w(176.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(window.label.clone())
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground)
                .truncate(),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    text(format!("{remaining}%"))
                        .key(format!("{key}/left"))
                        .font(LEFT)
                        .color(palette.foreground),
                )
                .child(text("left").font(type_::BODY).color(palette.muted))
                .children(
                    pace(window, now_ms)
                        .map(|pace| pace_mark(format!("{key}/pace-mark"), pace, palette)),
                ),
        );
    let bar = limit_bar(
        format!("{key}/bar"),
        window,
        limits.provider.label(),
        provider_color(&limits.provider.driver, palette),
        now_ms,
        palette,
    );
    row()
        .key(key.to_owned())
        .w_full()
        .padding(16.0)
        .gap(24.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .border(1.0, palette.hairline(0.6))
        .child(stats)
        .child(bar)
}

/// A provider's section (`PoolSection`): its mark and name, then a card per window, or why there
/// are none.
fn limits_section(limits: &ProviderLimits, now_ms: i64, palette: &Palette) -> El {
    let key = format!("usage/limits/{}", limits.provider.instance_id);
    let checked = limits
        .checked_at
        .map(|checked| match age_label(now_ms - checked).as_str() {
            "now" => "Checked just now".to_owned(),
            age => format!("Checked {age} ago"),
        });
    let heading = row()
        .key(format!("{key}/header"))
        .w_full()
        .gap(8.0)
        .center_y()
        .child(provider_mark(&limits.provider, 20.0, palette))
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
    col()
        .key(key.clone())
        .w_full()
        .gap(12.0)
        .child(heading)
        .children(limits.windows.iter().enumerate().map(|(index, window)| {
            window_card(
                &format!("{key}/window/{index}"),
                window,
                limits,
                now_ms,
                palette,
            )
        }))
        .children(limits.note.as_deref().map(|note| {
            text(note.to_owned())
                .key(format!("{key}/note"))
                .font(type_::SMALL)
                .color(palette.muted)
                .wrap()
        }))
}

/// The Limits metric (`UsageLimitsPooled`).
fn limits_view(view: &UsageView, now_ms: i64, palette: &Palette) -> El {
    let body = col().key("usage/limits").w_full().gap(32.0);
    match view.report.as_ref() {
        Some(report) if report.limits.is_empty() => body.child(
            text("No provider on the selected environments reports subscription limits.")
                .key("usage/limits/empty")
                .font(type_::BODY)
                .color(palette.muted)
                .wrap(),
        ),
        Some(report) => body.children(
            report
                .limits
                .iter()
                .map(|limits| limits_section(limits, now_ms, palette)),
        ),
        None => body.child(placeholder(view, "Loading limits…", palette)),
    }
}

/// What stands in for a report that has not arrived.
fn placeholder(view: &UsageView, loading: &str, palette: &Palette) -> El {
    if view.unsupported {
        return empty_state(
            "usage/unsupported",
            &icons::CHART,
            "Usage unavailable",
            "Update your T3 Code server to see usage.",
            None,
            palette,
        );
    }
    text(if view.loading() {
        loading
    } else {
        "Connect an environment to see usage."
    })
    .key("usage/loading")
    .font(type_::BODY)
    .color(palette.muted)
}

/// `N session(s)`.
fn sessions(count: u64) -> String {
    if count == 1 {
        "1 session".to_owned()
    } else {
        format!("{count} sessions")
    }
}

/// One provider's line in the overview: its dot, mark, name and sessions, its figure, and its
/// share under them.
fn provider_share(
    index: usize,
    usage: &ProviderUsage,
    totals: &UsageTotals,
    metric: UsageMetric,
    palette: &Palette,
) -> El {
    let key = format!("usage/providers/{index}");
    let kind = usage.provider.as_str();
    let (value, detail) = if metric == UsageMetric::Cost {
        let fraction = if totals.cost_usd > 0.0 {
            usage.cost_usd / totals.cost_usd
        } else {
            0.0
        };
        (
            dollars(usage.cost_usd),
            format!(
                "{} of cost · {} tokens",
                percent(fraction),
                compact(usage.tokens)
            ),
        )
    } else {
        (
            compact(usage.tokens),
            format!(
                "{} of tokens · {}",
                percent(f64::from(share(usage.tokens, totals.tokens))),
                dollars(usage.cost_usd)
            ),
        )
    };
    let name = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(
            el().size(8.0, 8.0)
                .radius(4.0)
                .fill(provider_color(kind, palette)),
        )
        .child(provider_glyph(kind, 16.0, palette.foreground))
        .child(
            text(provider_name(kind))
                .font(type_::BODY)
                .color(palette.foreground)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(
            text(sessions(usage.sessions))
                .font(TINY)
                .color(palette.muted),
        );
    col()
        .key(key.clone())
        .w_full()
        .gap(4.0)
        .child(
            row().w_full().gap(16.0).center_y().child(name).child(
                text(value)
                    .key(format!("{key}/value"))
                    .font(type_::BODY_MEDIUM)
                    .color(palette.foreground),
            ),
        )
        .child(text(detail).font(type_::SMALL).color(palette.muted))
}

/// `UsageShareBar`: a titled bar of `segments` (the empty ones left out) and its legend.
fn share_bar(key: &str, label: &str, segments: &[(&str, u64, Color)], palette: &Palette) -> El {
    let shown: Vec<&(&str, u64, Color)> =
        segments.iter().filter(|(_, value, _)| *value > 0).collect();
    let whole: u64 = shown.iter().map(|(_, value, _)| value).sum();
    let mut bar = row().key(format!("{key}/bar")).w_full().h(8.0).gap(2.0);
    for (index, (name, value, color)) in shown.iter().enumerate() {
        let outer = |at_edge: bool| if at_edge { 4.0 } else { 2.0 };
        let (first, last) = (outer(index == 0), outer(index + 1 == shown.len()));
        bar = bar.child(
            el().key(format!("{key}/segment/{name}"))
                .w_frac(share(*value, whole))
                .min_w(4.0)
                .shrink()
                .h_full()
                .corners([first, last, last, first])
                .fill(*color),
        );
    }
    let legend = row()
        .key(format!("{key}/legend"))
        .w_full()
        .gap(16.0)
        .flex_wrap()
        .children(shown.iter().map(|(name, value, color)| {
            row()
                .gap(6.0)
                .center_y()
                .child(el().size(8.0, 8.0).radius(2.0).fill(*color))
                .child(
                    text((*name).to_owned())
                        .font(type_::SMALL)
                        .color(palette.muted),
                )
                .child(
                    text(compact(*value))
                        .font(type_::SMALL)
                        .color(palette.foreground),
                )
        }));
    col()
        .key(key.to_owned())
        .w_full()
        .gap(10.0)
        .child(
            text(label.to_owned())
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        )
        .child(bar)
        .child(legend)
}

/// The period's headline figure and how many sessions it came from.
fn headline(totals: &UsageTotals, metric: UsageMetric, palette: &Palette) -> El {
    col()
        .key("usage/headline")
        .gap(4.0)
        .child(
            text(if metric == UsageMetric::Cost {
                dollars(totals.cost_usd)
            } else {
                compact(totals.tokens)
            })
            .key("usage/headline/value")
            .font(FIGURE)
            .color(palette.foreground),
        )
        .child(
            text(if metric == UsageMetric::Cost {
                format!("{} · API estimate", sessions(totals.sessions))
            } else {
                sessions(totals.sessions)
            })
            .font(type_::SMALL)
            .color(palette.muted),
        )
}

/// `Totals`: five figures in a row (`Metric`).
fn totals_row(totals: &UsageTotals, palette: &Palette) -> El {
    let figures = [
        ("tokens", "Processed tokens", compact(totals.tokens)),
        ("cached", "Cached input", compact(totals.cached_input)),
        ("uncached", "Uncached input", compact(totals.uncached_input)),
        ("output", "Output", compact(totals.output)),
        (
            "savings",
            "Cache savings",
            dollars(totals.cache_savings_usd),
        ),
    ];
    col()
        .key("usage/totals")
        .w_full()
        .gap(8.0)
        .child(
            text("Totals")
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        )
        .child(
            el().key("usage/totals/grid")
                .w_full()
                .py(4.0)
                .equal_columns(5)
                .gap(24.0)
                .children(figures.into_iter().map(|(key, label, value)| {
                    col()
                        .key(format!("usage/totals/{key}"))
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(label)
                                .font(type_::SMALL)
                                .color(palette.muted)
                                .truncate(),
                        )
                        .child(
                            text(value)
                                .key(format!("usage/totals/{key}/value"))
                                .font(TOTAL)
                                .color(palette.foreground),
                        )
                })),
        )
}

/// The Cost and Tokens metrics (`UsageOverview`): the period's figure and each provider's share,
/// the totals, and for tokens how they split by type.
fn overview(view: &UsageView, totals: &UsageTotals, palette: &Palette) -> Vec<El> {
    let metric = view.metric;
    let mut ranked: Vec<&ProviderUsage> = totals
        .providers
        .iter()
        .filter(|provider| provider.tokens > 0 || provider.cost_usd > 0.0)
        .collect();
    if metric == UsageMetric::Tokens {
        ranked.sort_by_key(|provider| std::cmp::Reverse(provider.tokens));
    }
    let summary = col()
        .key("usage/summary")
        .w_full()
        .max_w(288.0)
        .gap(20.0)
        .child(headline(totals, metric, palette))
        .children(
            ranked
                .into_iter()
                .enumerate()
                .map(|(index, provider)| provider_share(index, provider, totals, metric, palette)),
        );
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
    section.push(summary);
    section.push(totals_row(totals, palette));
    if metric == UsageMetric::Tokens && totals.tokens > 0 {
        let ink = |share: f32| mix_srgb(palette.background, palette.foreground, share);
        section.push(share_bar(
            "usage/token-types",
            "Tokens by type",
            &[
                (
                    "Input",
                    totals.uncached_input.saturating_sub(totals.cache_write),
                    ink(0.6),
                ),
                ("Cache read", totals.cached_input, ink(0.3)),
                ("Cache write", totals.cache_write, ink(0.72)),
                ("Output", totals.output, ink(1.0)),
            ],
            palette,
        ));
    }
    if totals.providers.is_empty() {
        section.push(
            text("No activity in this window.")
                .key("usage/totals/empty")
                .font(type_::BODY)
                .color(palette.muted),
        );
    }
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

/// The view, filling its parent.
pub fn render(view: &UsageView, now_ms: i64, palette: &Palette) -> El {
    let mut content = Vec::new();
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
    if view.metric == UsageMetric::Limits {
        content.push(limits_view(view, now_ms, palette));
    } else {
        match view.report.as_ref().map(|report| &report.totals) {
            Some(Fetched::Ready(totals)) => content.extend(overview(view, totals, palette)),
            Some(Fetched::Unsupported) => content.push(
                text("This server does not report token usage yet.")
                    .key("usage/totals/unsupported")
                    .font(type_::BODY)
                    .color(palette.muted),
            ),
            Some(Fetched::Failed(error)) => content.push(banner(
                "usage/totals/failed",
                Tone::Warning,
                "Could not read token usage",
                error,
                palette,
            )),
            None => content.push(placeholder(view, "Loading usage…", palette)),
        }
    }
    page("usage", "Usage", content, palette)
}

/// The header's controls (`topbarContent`): the period track (not for Limits, which have none),
/// the metric track, then Refresh.
fn controls<S: 'static>(
    view: &UsageView,
    bind: Bind<S, UsageView, UsageAction>,
    palette: &Palette,
) -> El {
    let mut controls = row().key("usage/toolbar").gap(8.0).center_y();
    if view.metric != UsageMetric::Limits {
        let mut periods = segment_track("usage/period", "Usage period", palette);
        for (days, label, digit) in PERIODS {
            periods = periods.child(
                segment(
                    format!("usage/period/{days}"),
                    label,
                    days == view.days,
                    palette,
                )
                .help(format!(
                    "{label} ({})",
                    crate::view::shortcut_label(&format!("mod+shift+{digit}"), crate::view::MAC)
                ))
                .on_press(bind.send(UsageAction::Period(days))),
            );
        }
        controls = controls.child(periods);
    }
    let mut metrics = segment_track("usage/metric", "Usage metric", palette);
    for metric in UsageMetric::ALL {
        metrics = metrics.child(
            segment(
                format!("usage/metric/{}", metric.slug()),
                metric.label(),
                metric == view.metric,
                palette,
            )
            .help(format!(
                "{} ({})",
                metric.label(),
                metric.key().to_ascii_uppercase()
            ))
            .on_press(bind.send(UsageAction::Metric(metric))),
        );
    }
    let label = if view.metric == UsageMetric::Limits {
        "Refresh limits"
    } else {
        "Refresh usage"
    };
    let refresh =
        icon_button("usage/refresh", label, &icons::REFRESH, palette).help(label.to_owned());
    controls.child(metrics).child(parts::when_enabled(
        refresh,
        !view.loading(),
        bind.send(UsageAction::Refresh),
    ))
}

/// The modal's header (`UsagePage`'s `min-h-12` bar): the `Usage` title, the controls, then its
/// close button.
fn header<S: 'static>(
    view: &UsageView,
    bind: Bind<S, UsageView, UsageAction>,
    palette: &Palette,
) -> El {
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
        .child(controls(view, bind, palette).mr(8.0))
        .child(
            icon_button("usage/modal/close", "Close usage", &icons::X, palette)
                .cursor(Cursor::Pointer)
                .on_press(App::close_overlay),
        )
}

/// The view in its route modal over the whole `window`, as `/usage` opens on the web.
pub fn modal(app: &App, palette: &Palette, window: (f32, f32)) -> [El; 2] {
    let bind = Bind {
        model: |app: &mut App| &mut app.usage,
        dispatch,
    };
    let dialog = col()
        .key("usage/modal")
        .label("Usage")
        .child(header(&app.usage, bind, palette))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(render(&app.usage, app.now_ms, palette)),
        );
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
    use rune::{Key, KeyEvent, Mods};

    use super::{
        UsageAction, UsageMetric, UsageView, compact, dollars, percent, share, shortcut_action,
    };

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
        assert_eq!(percent(0.25), "25%");
        assert_eq!(percent(0.1234), "12.3%");
        assert_eq!(percent(0.0001), "<0.1%");
        assert_eq!(percent(0.9999), ">99.9%");
        assert!((share(1, 4) - 0.25).abs() < 1e-6);
        assert!(
            (share(5, 0) - 1.0).abs() < 1e-6,
            "an empty whole is all one part"
        );
    }

    #[test]
    fn limits_have_no_period_and_switching_the_metric_reads_nothing() {
        let mut view = UsageView::default();
        assert_eq!(
            (view.metric, view.days),
            (UsageMetric::Limits, 30),
            "usagePagePreferences' defaults"
        );
        assert!(
            !view.reduce(UsageAction::Period(7)),
            "limits are always current"
        );
        assert_eq!(view.days, 30);
        assert!(!view.reduce(UsageAction::Metric(UsageMetric::Cost)));
        assert!(view.reduce(UsageAction::Period(7)), "a new period is read");
        assert!(!view.reduce(UsageAction::Period(7)));
        assert!(view.reduce(UsageAction::Refresh));
    }

    #[test]
    fn the_usage_shortcuts_pick_the_metric_and_period() {
        let plain = |typed: &str| KeyEvent {
            key: Key::Text(typed.into()),
            mods: Mods::default(),
        };
        let chord = |typed: char| KeyEvent {
            key: Key::Command(typed),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        };
        for (typed, metric) in [
            ("c", UsageMetric::Cost),
            ("t", UsageMetric::Tokens),
            ("l", UsageMetric::Limits),
        ] {
            assert_eq!(
                shortcut_action(&plain(typed), false),
                Some(UsageAction::Metric(metric)),
                "{typed}"
            );
        }
        assert_eq!(
            shortcut_action(&plain("c"), true),
            None,
            "a focused field keeps its typing"
        );
        assert_eq!(shortcut_action(&plain("x"), false), None);
        let shifted = KeyEvent {
            key: Key::Text("C".into()),
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        };
        assert_eq!(shortcut_action(&shifted, false), None);
        for (typed, days) in [('1', 1), ('@', 7), ('3', 30), ('$', 90)] {
            assert_eq!(
                shortcut_action(&chord(typed), false),
                Some(UsageAction::Period(days)),
                "{typed}"
            );
        }
        assert_eq!(shortcut_action(&chord('5'), false), None);
    }
}
