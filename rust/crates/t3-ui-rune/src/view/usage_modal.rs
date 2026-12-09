//! The Usage view (`_chat.usage.tsx`, `UsagePage`): each provider's usage limits with their
//! pace and reset countdowns, or the period's cost or tokens from `server.getUsageSummary`, in the
//! route modal Settings opens in (`AppRouteModal`). `c` / `t` / `l` pick the metric and
//! `⌘⇧1`–`⌘⇧4` the period (`usageShortcuts.ts`).

use rune::tok::TextStyle;
use rune::{
    Align, Color, Cursor, El, Key, KeyEvent, LineCap, Path, PointerEvent, Shape, Tx, col, el, row,
    text,
};
use t3_client_runtime::utility_rpc::{
    Feed, Fetched, LimitWindow, ModelUsage, ProviderLimits, ProviderUsage, UsagePeriod,
    UsageReport, UsageTotals, UsageWindow, UtilityRequest, Wake,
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
    /// List the breakdown by model or by period.
    Breakdown(Breakdown),
}

/// What the Breakdown table lists (`breakdown`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Breakdown {
    /// Each model's cost, share and tokens.
    #[default]
    Model,
    /// Each day's (or hour's) cost by provider.
    Time,
}

/// Where the pointer is over the chart: the period it is nearest and the point, in the plot's
/// own points, with the plot's size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChartHover {
    /// The period under the pointer.
    pub index: usize,
    /// The pointer, from the plot's top left.
    pub at: (f32, f32),
    /// The plot's size.
    pub size: (f32, f32),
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
    /// What the Breakdown table lists.
    pub breakdown: Breakdown,
    /// The chart's hovered period, while the pointer is over it.
    pub hover: Option<ChartHover>,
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
            breakdown: Breakdown::Model,
            hover: None,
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
            UsageAction::Breakdown(breakdown) => {
                self.breakdown = breakdown;
                false
            }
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

/// `trim`: two decimals under 10, one under 100, none above; `.00` dropped.
fn trim(value: f64) -> String {
    let abs = value.abs();
    let digits = if abs >= 100.0 {
        0
    } else if abs >= 10.0 {
        1
    } else {
        2
    };
    let fixed = format!("{value:.digits$}");
    match fixed.split_once('.') {
        Some((whole, decimals)) if decimals.bytes().all(|digit| digit == b'0') => whole.to_owned(),
        _ => fixed,
    }
}

/// `formatTokens`: `999`, `3.45K`, `12.3M`, `5B`, the unit chosen after rounding.
#[must_use]
pub fn compact(count: u64) -> String {
    const UNITS: [&str; 4] = ["K", "M", "B", "T"];
    if count < 1_000 {
        return count.to_string();
    }
    #[allow(clippy::cast_precision_loss)] // reason: a display figure, rounded to three digits
    let mut scaled = count as f64 / 1_000.0;
    let mut unit = 0;
    while trim(scaled)
        .parse::<f64>()
        .is_ok_and(|shown| shown >= 1_000.0)
        && unit < UNITS.len() - 1
    {
        scaled /= 1_000.0;
        unit += 1;
    }
    format!("{}{}", trim(scaled), UNITS[unit])
}

/// [`compact`] for a figure that may be fractional (a chart tick).
fn compact_f(value: f64) -> String {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    // reason: a rounded, non-negative tick
    compact(value.round().max(0.0) as u64)
}

/// `formatUsd`: `$1,234.56`.
#[must_use]
pub fn dollars(cost: f64) -> String {
    let fixed = format!("{:.2}", cost.abs());
    let (whole, cents) = fixed.split_once('.').unwrap_or((&fixed, "00"));
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let sign = if cost < 0.0 && fixed != "0.00" {
        "-"
    } else {
        ""
    };
    format!("{sign}${grouped}.{cents}")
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
        format!("{percent:.1}%")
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

/// `UsageShareBar`: a titled bar of `segments` (the empty ones left out) and its legend, each
/// figure written by `format`.
fn share_bar(
    key: &str,
    label: &str,
    segments: &[(&str, f64, Color)],
    format: fn(f64) -> String,
    palette: &Palette,
) -> Option<El> {
    let shown: Vec<&(&str, f64, Color)> = segments
        .iter()
        .filter(|(_, value, _)| *value > 0.0)
        .collect();
    let whole: f64 = shown.iter().map(|(_, value, _)| value).sum();
    if whole <= 0.0 {
        return None;
    }
    let mut bar = row().key(format!("{key}/bar")).w_full().h(8.0).gap(2.0);
    for (index, (name, value, color)) in shown.iter().enumerate() {
        let outer = |at_edge: bool| if at_edge { 4.0 } else { 2.0 };
        let (first, last) = (outer(index == 0), outer(index + 1 == shown.len()));
        #[allow(clippy::cast_possible_truncation)] // reason: a fraction of one
        let fraction = (value / whole) as f32;
        bar = bar.child(
            el().key(format!("{key}/segment/{name}"))
                .w_frac(fraction)
                .min_w(4.0)
                .shrink()
                .h_full()
                .corners([first, last, last, first])
                .fill(*color)
                .help(format!(
                    "{name} · {} · {}",
                    format(*value),
                    percent(value / whole)
                )),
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
                    text(format(*value))
                        .font(type_::SMALL)
                        .color(palette.foreground),
                )
        }));
    Some(
        col()
            .key(key.to_owned())
            .w_full()
            .min_w(0.0)
            .gap(10.0)
            .child(
                text(label.to_owned())
                    .font(type_::BODY_MEDIUM)
                    .color(palette.foreground),
            )
            .child(bar)
            .child(legend),
    )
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

/// `PROVIDER_ORDER` (`usageProviders.ts`): the order the chart draws its series and the
/// breakdown lists its columns.
const PROVIDER_ORDER: [&str; 8] = [
    "codex",
    "claude",
    "grok",
    "cursor",
    "opencode",
    "antigravity",
    "pi",
    "muse",
];

/// The chart's plot height (`h-56`).
const PLOT_HEIGHT: f32 = 224.0;
/// The y axis' width (`w-14`) and its gap to the plot (`gap-2`).
const AXIS_WIDTH: f32 = 56.0;
/// `TICK_COUNT`.
const TICKS: f64 = 4.0;
/// `PLOT_TOP` over `VIEW_HEIGHT`: the headroom above the highest tick.
const PLOT_TOP: f32 = 8.0 / 260.0;
/// `text-3xs`: the axes' labels.
const AXIS: TextStyle = TextStyle::new(10.0, 400.0).lh(14.0);
/// `text-sm`: a breakdown cell.
const CELL: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);

/// `niceScale`: the axis' top and its ticks, steps of 1, 2 or 5 of a power of ten, no finer
/// than `min_step`.
fn nice_scale(peak: f64, min_step: f64) -> (f64, Vec<f64>) {
    if peak <= 0.0 {
        return (0.0, vec![0.0]);
    }
    let raw = peak / TICKS;
    let magnitude = 10f64.powf(raw.log10().floor());
    let normalized = raw / magnitude;
    let nice = if normalized > 5.0 {
        10.0
    } else if normalized > 2.0 {
        5.0
    } else if normalized > 1.0 {
        2.0
    } else {
        1.0
    };
    let step = (nice * magnitude).max(min_step);
    let max = (peak / step).ceil() * step;
    let mut ticks = Vec::new();
    let mut value = 0.0;
    while value <= max + step * 1e-6 {
        ticks.push(value);
        value += step;
    }
    (max, ticks)
}

/// `monotoneTangents` and `smoothCurve`: the Bézier controls of a monotone cubic through
/// `points`, which never overshoots a peak or dips below zero between two periods.
fn smooth_curve(points: &[[f32; 2]]) -> Path {
    let Some(first) = points.first() else {
        return Path::new();
    };
    let mut path = Path::new().move_to(*first);
    let count = points.len();
    if count < 2 {
        return path;
    }
    let slopes: Vec<f32> = points
        .windows(2)
        .map(|pair| {
            let dx = pair[1][0] - pair[0][0];
            if dx == 0.0 {
                0.0
            } else {
                (pair[1][1] - pair[0][1]) / dx
            }
        })
        .collect();
    let mut tangents = vec![0.0; count];
    tangents[0] = slopes[0];
    tangents[count - 1] = slopes[count - 2];
    for index in 1..count - 1 {
        let (previous, next) = (slopes[index - 1], slopes[index]);
        tangents[index] = if previous * next <= 0.0 {
            0.0
        } else {
            f32::midpoint(previous, next)
        };
    }
    for index in 0..count - 1 {
        let slope = slopes[index];
        if slope == 0.0 {
            tangents[index] = 0.0;
            tangents[index + 1] = 0.0;
            continue;
        }
        let a = tangents[index] / slope;
        let b = tangents[index + 1] / slope;
        let magnitude = a * a + b * b;
        if magnitude > 9.0 {
            let scale = 3.0 / magnitude.sqrt();
            tangents[index] = scale * a * slope;
            tangents[index + 1] = scale * b * slope;
        }
    }
    for index in 0..count - 1 {
        let (from, to) = (points[index], points[index + 1]);
        let dx = to[0] - from[0];
        path = path.cubic_to(
            [from[0] + dx / 3.0, from[1] + tangents[index] * dx / 3.0],
            [to[0] - dx / 3.0, to[1] - tangents[index + 1] * dx / 3.0],
            to,
        );
    }
    path
}

/// The chart's figures: a column per period, a series per provider with usage.
#[derive(Debug, Clone, PartialEq)]
struct ChartData {
    /// Each period's axis label and tooltip label.
    periods: Vec<(String, String)>,
    /// The providers drawn, in `PROVIDER_ORDER`.
    providers: Vec<&'static str>,
    /// Each period's value per provider, in `providers` order.
    columns: Vec<Vec<f64>>,
    /// The axis' top and its ticks.
    scale: (f64, Vec<f64>),
    /// Whether the periods are hours.
    hourly: bool,
}

/// `formatHourShort`: `3 PM`, or `15:00` on a 24-hour clock.
fn hour_label(start_ms: i64, hour12: bool) -> String {
    let hour = start_ms.div_euclid(3_600_000).rem_euclid(24);
    if !hour12 {
        return format!("{hour:02}:00");
    }
    let (shown, half) = match hour {
        0 => (12, "AM"),
        1..=11 => (hour, "AM"),
        12 => (12, "PM"),
        _ => (hour - 12, "PM"),
    };
    format!("{shown} {half}")
}

/// `formatDayShort`: `Dec 7`.
fn day_label(day: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = day.split('-').skip(1).map(str::parse::<usize>);
    match (parts.next(), parts.next()) {
        (Some(Ok(month)), Some(Ok(date))) if (1..=12).contains(&month) => {
            format!("{} {date}", MONTHS[month - 1])
        }
        _ => day.to_owned(),
    }
}

/// The figure `metric` charts.
fn figure(cost: f64, tokens: u64, metric: UsageMetric) -> f64 {
    if metric == UsageMetric::Tokens {
        #[allow(clippy::cast_precision_loss)] // reason: a chart height
        let tokens = tokens as f64;
        tokens
    } else {
        cost
    }
}

/// How `metric`'s figures read.
fn metric_format(metric: UsageMetric) -> fn(f64) -> String {
    if metric == UsageMetric::Tokens {
        compact_f
    } else {
        dollars
    }
}

fn chart_data(
    totals: &UsageTotals,
    window: &UsageWindow,
    metric: UsageMetric,
    hour12: bool,
) -> ChartData {
    let providers: Vec<&'static str> = PROVIDER_ORDER
        .into_iter()
        .filter(|kind| {
            totals
                .providers
                .iter()
                .any(|usage| usage.provider == *kind && (usage.tokens > 0 || usage.cost_usd > 0.0))
        })
        .collect();
    let value = |period: Option<&UsagePeriod>, kind: &str| {
        period
            .and_then(|period| period.of(kind))
            .map_or(0.0, |share| figure(share.cost_usd, share.tokens, metric))
    };
    let hourly = !window.hours.is_empty() && !totals.hourly.is_empty();
    let (periods, columns): (Vec<(String, String)>, Vec<Vec<f64>>) = if hourly {
        let since = window.hours.first().copied().unwrap_or_default();
        // `formatRelativeHourShort` reads days against the window's end.
        let until_day = window
            .hours
            .last()
            .map_or(0, |last| (last + 3_600_000).div_euclid(86_400_000));
        // Rolling buckets start where the window does; one whole hour off still lands in its slot.
        let slot = |period: &&UsagePeriod| {
            let start = period.key.parse::<i64>().ok()?;
            usize::try_from((start - since).div_euclid(3_600_000)).ok()
        };
        window
            .hours
            .iter()
            .enumerate()
            .map(|(index, start)| {
                let period = totals
                    .hourly
                    .iter()
                    .find(|period| slot(period) == Some(index));
                let label = hour_label(*start, hour12);
                let tooltip = if start.div_euclid(86_400_000) == until_day {
                    format!("{label} today")
                } else {
                    format!("{label} yesterday")
                };
                (
                    (label, tooltip),
                    providers.iter().map(|kind| value(period, kind)).collect(),
                )
            })
            .unzip()
    } else {
        window
            .days
            .iter()
            .map(|day| {
                let period = totals.daily.iter().find(|period| &period.key == day);
                let label = day_label(day);
                (
                    (label.clone(), label),
                    providers.iter().map(|kind| value(period, kind)).collect(),
                )
            })
            .unzip()
    };
    // Layered series each start at zero, so the scale reads the tallest one, not their sum.
    let peak = columns
        .iter()
        .flatten()
        .fold(0.0_f64, |peak, value| peak.max(*value));
    let scale = nice_scale(
        peak,
        if metric == UsageMetric::Tokens {
            1.0
        } else {
            0.01
        },
    );
    ChartData {
        periods,
        providers,
        columns,
        scale,
        hourly,
    }
}

/// `UsageChartTooltip`: the period, each provider's figure beside its mark, and the total.
fn chart_tooltip(
    data: &ChartData,
    hover: ChartHover,
    metric: UsageMetric,
    palette: &Palette,
) -> El {
    let format = metric_format(metric);
    let column = data.columns.get(hover.index).cloned().unwrap_or_default();
    let label = data
        .periods
        .get(hover.index)
        .map(|(_, tooltip)| tooltip.clone())
        .unwrap_or_default();
    let line = |name: El, value: f64, key: String| {
        row()
            .key(key)
            .w_full()
            .gap(12.0)
            .center_y()
            .child(name)
            .child(el().grow(1.0))
            .child(
                text(format(value))
                    .font(type_::SMALL)
                    .color(palette.foreground),
            )
    };
    let mut tip = col()
        .key("usage/chart/tooltip")
        .role("tooltip")
        .min_w(144.0)
        .px(10.0)
        .py(8.0)
        .child(text(label).font(type_::SMALL).color(palette.muted).mb(4.0));
    for (kind, value) in data.providers.iter().zip(&column) {
        tip = tip.child(line(
            row()
                .gap(6.0)
                .center_y()
                .child(provider_glyph(kind, 12.0, palette.muted))
                .child(
                    text(provider_name(kind))
                        .font(type_::SMALL)
                        .color(palette.muted),
                ),
            *value,
            format!("usage/chart/tooltip/{kind}"),
        ));
    }
    tip = tip.child(
        line(
            text("Total").font(type_::SMALL).color(palette.muted),
            column.iter().sum(),
            "usage/chart/tooltip/total".to_owned(),
        )
        .mt(4.0)
        .pt(4.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.border),
    );
    let tip = palette.popover(tip).radius(metrics::RADIUS_LG);
    // Beside the pointer, flipped to its other side where the plot runs out (`positionTooltip`).
    let gap = 12.0;
    let (x, y) = hover.at;
    let (width, height) = hover.size;
    #[allow(clippy::cast_precision_loss)] // reason: a handful of rows
    let tall = 44.0 + 16.0 * (data.providers.len() as f32);
    let (left, right) = if x + gap + 160.0 <= width {
        (Some(x + gap), None)
    } else {
        (None, Some((width - x + gap).min(width - 144.0).max(0.0)))
    };
    let (top, bottom) = if y + gap + tall <= height {
        (Some(y + gap), None)
    } else {
        (None, Some((height - y + gap).min(height - tall).max(0.0)))
    };
    tip.pin(left, top, right, bottom)
}

/// The height of `value` down the plot, from 0 at the top to 1 at the baseline, under an axis
/// topping out at `max`, with `PLOT_TOP` of headroom (`valueToY`).
#[allow(clippy::cast_possible_truncation)] // reason: a fraction of one
fn plot_fraction(value: f64, max: f64) -> f32 {
    if max <= 0.0 {
        1.0
    } else {
        1.0 - (value / max) as f32 * (1.0 - PLOT_TOP)
    }
}

/// The y axis' tick labels. As tall as the plot and its period labels, so the bottom tick's
/// label, centred on the baseline, stays inside it.
fn chart_axis(data: &ChartData, metric: UsageMetric, palette: &Palette) -> El {
    let format = metric_format(metric);
    let (max, ticks) = &data.scale;
    el().key("usage/chart/axis")
        .a11y_hidden()
        .w(AXIS_WIDTH)
        .h(PLOT_HEIGHT + 4.0 + 14.0)
        .children(ticks.iter().filter(|_| *max > 0.0).map(|tick| {
            let top = plot_fraction(*tick, *max) * PLOT_HEIGHT - 7.0;
            text(if *tick == 0.0 {
                "0".to_owned()
            } else {
                format(*tick)
            })
            .font(AXIS)
            .color(palette.muted)
            .pin(None, Some(top), Some(0.0), None)
        }))
}

/// The gridlines, each provider's wash and line (the largest drawn first) and the hover rule.
fn chart_shape(
    data: &ChartData,
    hovered: Option<usize>,
    palette: &Palette,
) -> impl Fn([f32; 2], f32) -> Shape + 'static {
    let colors: Vec<Color> = data
        .providers
        .iter()
        .map(|kind| provider_color(kind, palette))
        .collect();
    let mut order: Vec<usize> = (0..data.providers.len()).collect();
    let total = |series: usize| -> f64 { data.columns.iter().map(|column| column[series]).sum() };
    order.sort_by(|left, right| total(*right).total_cmp(&total(*left)));
    let columns = data.columns.clone();
    let (max, ticks) = data.scale.clone();
    let (grid, rule) = (palette.border, palette.muted);
    let count = data.periods.len();
    move |[width, height], _| {
        let mut shape = Shape::new();
        for tick in &ticks {
            let y = plot_fraction(*tick, max) * height;
            shape = shape.line([0.0, y], [width, y], 1.0, LineCap::Butt, grid);
        }
        #[allow(clippy::cast_precision_loss)] // reason: at most 90 periods
        let step = if count < 2 {
            0.0
        } else {
            width / (count - 1) as f32
        };
        #[allow(clippy::cast_precision_loss)] // reason: at most 90 periods
        let x_of = |index: usize| index as f32 * step;
        let lines: Vec<(Path, Color)> = order
            .iter()
            .map(|&series| {
                let points: Vec<[f32; 2]> = columns
                    .iter()
                    .enumerate()
                    .map(|(index, column)| {
                        [x_of(index), plot_fraction(column[series], max) * height]
                    })
                    .collect();
                (smooth_curve(&points), colors[series])
            })
            .collect();
        for (line, color) in &lines {
            let area = line
                .clone()
                .line_to([width, height])
                .line_to([0.0, height])
                .close();
            shape = shape.fill_path(&area, color.alpha(color.a * 0.12));
        }
        for (line, color) in &lines {
            shape = shape.stroke_path(line, 2.0, LineCap::Round, *color);
        }
        if let Some(index) = hovered.filter(|index| *index < count) {
            let x = x_of(index);
            shape = shape.line(
                [x, PLOT_TOP * height],
                [x, height],
                1.0,
                LineCap::Butt,
                rule,
            );
        }
        shape
    }
}

/// The first, middle and last periods under the plot (`text-3xs uppercase`).
fn period_labels(data: &ChartData, palette: &Palette) -> El {
    let count = data.periods.len();
    let label = |index: usize| {
        text(
            data.periods
                .get(index)
                .map(|(label, _)| label.to_uppercase())
                .unwrap_or_default(),
        )
        .font(AXIS)
        .color(palette.muted)
    };
    row()
        .key("usage/chart/x-axis")
        .a11y_hidden()
        .w_full()
        .child(label(0))
        .child(el().grow(1.0))
        .child(label(count / 2))
        .child(el().grow(1.0))
        .child(label(count.saturating_sub(1)))
}

/// `UsageProviderChart`: each provider's figure per period as a smooth line over a 12% wash,
/// the largest drawn first, on gridlines at the axis' ticks; hovering shows the period's figures.
fn provider_chart(
    view: &UsageView,
    data: &ChartData,
    metric: UsageMetric,
    palette: &Palette,
) -> El {
    let count = data.periods.len();
    let mut plot = el()
        .key("usage/chart/plot")
        .role("img")
        .label(if data.hourly {
            "Hourly usage by provider"
        } else {
            "Daily usage by provider"
        })
        .w_full()
        .h(PLOT_HEIGHT)
        .shape_with(chart_shape(
            data,
            view.hover.map(|hover| hover.index),
            palette,
        ))
        .on_pointer_move_local(move |app: &mut App, pointer: PointerEvent, _: &mut Tx| {
            if count == 0 || pointer.w <= 0.0 {
                return;
            }
            let fraction = (pointer.x / pointer.w).clamp(0.0, 1.0);
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss
            )] // reason: an index among at most 90 periods
            let index = ((fraction * (count - 1) as f32).round() as usize).min(count - 1);
            app.usage.hover = Some(ChartHover {
                index,
                at: (pointer.x, pointer.y),
                size: (pointer.w, pointer.h),
            });
        })
        .on_hover_change(|app: &mut App, inside: bool, _: &mut Tx| {
            if !inside {
                app.usage.hover = None;
            }
        });
    if let Some(hover) = view.hover.filter(|hover| hover.index < count) {
        plot = plot.child(chart_tooltip(data, hover, metric, palette));
    }
    row()
        .key("usage/chart")
        .w_full()
        .gap(8.0)
        .child(chart_axis(data, metric, palette))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(plot)
                .child(period_labels(data, palette)),
        )
}

/// A table cell `width` points wide (`None` grows), its words at `align`.
fn cell(content: El, width: Option<f32>, align: Align) -> El {
    let cell = row().center_y().min_w(0.0);
    let cell = match width {
        Some(width) => cell.w(width),
        None => cell.grow(1.0),
    };
    if align == Align::End {
        cell.justify_end().child(content)
    } else {
        cell.child(content)
    }
}

fn heading_cell(words: &str, width: Option<f32>, align: Align, palette: &Palette) -> El {
    cell(
        text(words.to_owned())
            .font(type_::SMALL)
            .color(palette.muted)
            .truncate(),
        width,
        align,
    )
}

/// `modelShare`: tokens' share for Tokens; cost's for Cost, none when the cost is unknown.
fn model_share(model: &ModelUsage, totals: &UsageTotals, metric: UsageMetric) -> Option<f64> {
    if metric == UsageMetric::Tokens {
        #[allow(clippy::cast_precision_loss)] // reason: a share
        let share = if totals.tokens == 0 {
            0.0
        } else {
            model.tokens as f64 / totals.tokens as f64
        };
        return Some(share);
    }
    if model.cost_unknown() {
        return None;
    }
    Some(if totals.cost_usd == 0.0 {
        0.0
    } else {
        model.cost_usd / totals.cost_usd
    })
}

/// `No activity in this window.` across a table.
fn empty_table(palette: &Palette) -> El {
    text("No activity in this window.")
        .key("usage/breakdown/empty")
        .font(CELL)
        .color(palette.muted)
        .align(Align::Center)
        .w_full()
        .py(24.0)
}

/// A breakdown row: its cells `gap` apart, a 50% hairline under it, washed while hovered.
fn table_row(key: String, gap: f32, palette: &Palette) -> El {
    row()
        .key(key)
        .w_full()
        .px(8.0)
        .gap(gap)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.hairline(0.5))
        .hover_fill(palette.surface_muted.alpha(palette.surface_muted.a * 0.5))
}

/// One model's row: its rank, its provider's mark and name over a bar of its figure against
/// `peak`, its cost (or `Unpriced`), share and tokens.
fn model_row(
    index: usize,
    model: &ModelUsage,
    totals: &UsageTotals,
    metric: UsageMetric,
    peak: f64,
    palette: &Palette,
) -> El {
    let value = figure(model.cost_usd, model.tokens, metric);
    let key = format!("usage/breakdown/model/{index}");
    let mut name = col().w_full().min_w(0.0).gap(6.0).child(
        row()
            .gap(8.0)
            .center_y()
            .min_w(0.0)
            .child(provider_glyph(&model.provider, 14.0, palette.foreground))
            .child(
                text(model.model.clone())
                    .key(format!("{key}/name"))
                    .font(CELL)
                    .color(palette.foreground)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            ),
    );
    if value > 0.0 && peak > 0.0 {
        #[allow(clippy::cast_possible_truncation)] // reason: a fraction of one
        let fraction = (value / peak) as f32;
        name = name.child(
            row().w_full().max_w(192.0).h(2.0).child(
                el().key(format!("{key}/bar"))
                    .w_frac(fraction)
                    .min_w(8.0)
                    .h_full()
                    .radius(1.0)
                    .fill(provider_color(&model.provider, palette)),
            ),
        );
    }
    let cost = if model.cost_unknown() {
        text("Unpriced").font(CELL).color(palette.muted)
    } else {
        text(dollars(model.cost_usd))
            .font(CELL)
            .color(palette.foreground)
    };
    let share = model_share(model, totals, metric).map_or_else(String::new, percent);
    table_row(key.clone(), 24.0, palette)
        .min_h(44.0)
        .py(10.0)
        .child(cell(
            text((index + 1).to_string())
                .font(type_::SMALL)
                .color(palette.muted),
            Some(16.0),
            Align::Start,
        ))
        .child(cell(name, None, Align::Start))
        .child(cell(
            cost.key(format!("{key}/cost")),
            Some(80.0),
            Align::End,
        ))
        .child(cell(
            text(share).font(CELL).color(palette.muted),
            Some(56.0),
            Align::End,
        ))
        .child(cell(
            text(compact(model.tokens))
                .key(format!("{key}/tokens"))
                .font(CELL)
                .color(palette.muted),
            Some(64.0),
            Align::End,
        ))
}

/// The Breakdown by model (`#`, Model, Cost, Share, Tokens): the costliest first, or for Tokens
/// the most tokens first.
fn model_table(totals: &UsageTotals, metric: UsageMetric, palette: &Palette) -> El {
    let mut models: Vec<&ModelUsage> = totals.models.iter().collect();
    if metric == UsageMetric::Tokens {
        models.sort_by(|left, right| {
            right
                .tokens
                .cmp(&left.tokens)
                .then(right.cost_usd.total_cmp(&left.cost_usd))
        });
    }
    let peak = models
        .iter()
        .map(|model| figure(model.cost_usd, model.tokens, metric))
        .fold(0.0_f64, f64::max);
    let header = row()
        .key("usage/breakdown/header")
        .w_full()
        .py(8.0)
        .px(8.0)
        .gap(24.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(heading_cell("#", Some(16.0), Align::Start, palette))
        .child(heading_cell("Model", None, Align::Start, palette))
        .child(heading_cell("Cost", Some(80.0), Align::End, palette))
        .child(heading_cell("Share", Some(56.0), Align::End, palette))
        .child(heading_cell("Tokens", Some(64.0), Align::End, palette));
    let table = col()
        .key("usage/breakdown/models")
        .role("table")
        .label("Usage by model")
        .w_full()
        .child(header);
    if models.is_empty() {
        return table.child(empty_table(palette));
    }
    table.children(
        models
            .into_iter()
            .enumerate()
            .map(|(index, model)| model_row(index, model, totals, metric, peak, palette)),
    )
}

/// One period's row: its day (or hour), each provider's cost, the total and the tokens.
fn period_row(
    index: usize,
    label: String,
    period: &UsagePeriod,
    providers: &[&str],
    palette: &Palette,
) -> El {
    let line = table_row(format!("usage/breakdown/period/{index}"), 16.0, palette)
        .min_h(36.0)
        .py(8.0)
        .child(cell(
            text(label).font(CELL).color(palette.foreground),
            None,
            Align::Start,
        ));
    providers
        .iter()
        .fold(line, |line, kind| {
            let cost = period.of(kind).map_or(0.0, |share| share.cost_usd);
            line.child(cell(
                text(dollars(cost)).font(CELL).color(palette.muted),
                Some(96.0),
                Align::End,
            ))
        })
        .child(cell(
            text(dollars(period.cost_usd))
                .font(CELL)
                .color(palette.foreground),
            Some(88.0),
            Align::End,
        ))
        .child(cell(
            text(compact(period.tokens)).font(CELL).color(palette.muted),
            Some(72.0),
            Align::End,
        ))
}

/// The Breakdown by period: each day (or hour), latest first, with each provider's cost, the
/// total and the tokens.
fn time_table(
    totals: &UsageTotals,
    data: &ChartData,
    window: &UsageWindow,
    palette: &Palette,
) -> El {
    let periods: &[UsagePeriod] = if data.hourly {
        &totals.hourly
    } else {
        &totals.daily
    };
    let unit = if data.hourly { "Hour" } else { "Day" };
    let header = data
        .providers
        .iter()
        .fold(
            row()
                .key("usage/breakdown/header")
                .w_full()
                .py(8.0)
                .px(8.0)
                .gap(16.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
                .child(heading_cell(unit, None, Align::Start, palette)),
            |header, kind| {
                header.child(heading_cell(
                    &provider_name(kind),
                    Some(96.0),
                    Align::End,
                    palette,
                ))
            },
        )
        .child(heading_cell("Total", Some(88.0), Align::End, palette))
        .child(heading_cell("Tokens", Some(72.0), Align::End, palette));
    let table = col()
        .key("usage/breakdown/periods")
        .role("table")
        .label(format!("Usage by {}", unit.to_lowercase()))
        .w_full()
        .child(header);
    if periods.is_empty() {
        return table.child(empty_table(palette));
    }
    let since = window.hours.first().copied().unwrap_or_default();
    let label = |period: &UsagePeriod| {
        if !data.hourly {
            return day_label(&period.key);
        }
        period
            .key
            .parse::<i64>()
            .ok()
            .and_then(|start| {
                let slot = usize::try_from((start - since).div_euclid(3_600_000)).ok()?;
                data.periods.get(slot).map(|(_, tooltip)| tooltip.clone())
            })
            .unwrap_or_default()
    };
    table.children(
        periods.iter().rev().enumerate().map(|(index, period)| {
            period_row(index, label(period), period, &data.providers, palette)
        }),
    )
}

/// The Breakdown section: its title and the Model / Day toggle over the table it picks.
fn breakdown(
    view: &UsageView,
    totals: &UsageTotals,
    data: &ChartData,
    window: &UsageWindow,
    palette: &Palette,
) -> El {
    let bind = Bind {
        model: |app: &mut App| &mut app.usage,
        dispatch,
    };
    let toggle = [
        (Breakdown::Model, "Model", "model"),
        (
            Breakdown::Time,
            if data.hourly { "Hour" } else { "Day" },
            "time",
        ),
    ]
    .into_iter()
    .fold(
        segment_track("usage/breakdown/toggle", "Usage breakdown", palette),
        |track, (choice, label, slug)| {
            track.child(
                segment(
                    format!("usage/breakdown/toggle/{slug}"),
                    label,
                    view.breakdown == choice,
                    palette,
                )
                .on_press(bind.send(UsageAction::Breakdown(choice))),
            )
        },
    );
    col()
        .key("usage/breakdown")
        .w_full()
        .gap(12.0)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    text("Breakdown")
                        .font(type_::BODY_MEDIUM)
                        .color(palette.foreground)
                        .grow(1.0),
                )
                .child(toggle),
        )
        .child(match view.breakdown {
            Breakdown::Model => model_table(totals, view.metric, palette),
            Breakdown::Time => time_table(totals, data, window, palette),
        })
}

/// The period's figure over each provider's share, ranked by the metric.
fn summary(totals: &UsageTotals, metric: UsageMetric, palette: &Palette) -> El {
    let mut ranked: Vec<&ProviderUsage> = totals
        .providers
        .iter()
        .filter(|provider| provider.tokens > 0 || provider.cost_usd > 0.0)
        .collect();
    if metric == UsageMetric::Tokens {
        ranked.sort_by_key(|provider| std::cmp::Reverse(provider.tokens));
    }
    col()
        .key("usage/summary")
        .w_full()
        .min_w(0.0)
        .gap(20.0)
        .child(headline(totals, metric, palette))
        .children(
            ranked
                .into_iter()
                .enumerate()
                .map(|(index, provider)| provider_share(index, provider, totals, metric, palette)),
        )
}

/// `Some providers are not counted`, while any wait on usage access.
fn access_banner(totals: &UsageTotals, palette: &Palette) -> Option<El> {
    let detail = match totals.access_requests {
        0 => return None,
        1 => "1 provider needs usage access before T3 Code reads its transcripts.".to_owned(),
        count => {
            format!("{count} providers need usage access before T3 Code reads their transcripts.")
        }
    };
    Some(banner(
        "usage/totals/access",
        Tone::Info,
        "Some providers are not counted",
        &detail,
        palette,
    ))
}

/// `Tokens by type` (`tokenTypeSegments`), or for Cost `Cost by type` (`costTypeSegments`), in
/// the first of two columns when `wide`.
fn type_split(
    totals: &UsageTotals,
    metric: UsageMetric,
    wide: bool,
    palette: &Palette,
) -> Option<El> {
    if totals.tokens == 0 {
        return None;
    }
    let ink = |share: f32| mix_srgb(palette.background, palette.foreground, share);
    #[allow(clippy::cast_precision_loss)] // reason: display shares
    let as_f = |count: u64| count as f64;
    let split = totals.category_cost;
    let unsplit = totals.unsplit_cost();
    let bar = if metric == UsageMetric::Tokens {
        share_bar(
            "usage/token-types",
            "Tokens by type",
            &[
                (
                    "Input",
                    as_f(totals.uncached_input.saturating_sub(totals.cache_write)),
                    ink(0.6),
                ),
                ("Cache read", as_f(totals.cached_input), ink(0.3)),
                ("Cache write", as_f(totals.cache_write), ink(0.72)),
                ("Output", as_f(totals.output), ink(1.0)),
            ],
            compact_f,
            palette,
        )
    } else {
        share_bar(
            "usage/cost-types",
            "Cost by type",
            &[
                ("Input", split.input, ink(0.6)),
                ("Cache read", split.cache_read, ink(0.3)),
                ("Cache write", split.cache_write, ink(0.72)),
                ("Output", split.output, ink(1.0)),
                (
                    "Other",
                    if unsplit >= 0.005 { unsplit } else { 0.0 },
                    ink(0.44),
                ),
            ],
            dollars,
            palette,
        )
    }?;
    let grid = row().key("usage/types").w_full().gap(48.0);
    Some(if wide {
        grid.child(bar.grow(1.0)).child(el().grow(1.0))
    } else {
        grid.child(bar)
    })
}

/// The Cost and Tokens metrics (`UsageOverview`): the period's figure and each provider's share
/// beside the daily (or hourly) chart, the totals, how the figure splits by type, and the
/// breakdown by model or period. `wide` lays the first two side by side, as `lg:` does.
fn overview(
    view: &UsageView,
    totals: &UsageTotals,
    window: &UsageWindow,
    hour12: bool,
    wide: bool,
    palette: &Palette,
) -> El {
    let metric = view.metric;
    let data = chart_data(totals, window, metric, hour12);
    let title = match (data.hourly, metric) {
        (true, UsageMetric::Tokens) => "Hourly processed tokens",
        (true, _) => "Hourly cost",
        (false, UsageMetric::Tokens) => "Daily processed tokens",
        (false, _) => "Daily cost",
    };
    let chart = col()
        .key("usage/trend")
        .min_w(0.0)
        .gap(12.0)
        .child(
            text(title)
                .key("usage/trend/title")
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        )
        .child(provider_chart(view, &data, metric, palette));
    let summary = summary(totals, metric, palette);
    let top = if wide {
        row()
            .child(summary.w(288.0).shrink())
            .child(chart.grow(1.0))
    } else {
        col().child(summary.max_w(288.0)).child(chart.w_full())
    };
    col()
        .key("usage/overview")
        .w_full()
        .gap(24.0)
        .children(access_banner(totals, palette))
        .child(top.key("usage/overview/top").w_full().gap(24.0))
        .child(totals_row(totals, palette))
        .children(type_split(totals, metric, wide, palette))
        .child(breakdown(view, totals, &data, window, palette))
        .children(totals.refreshing.then(|| {
            text("Reading the latest transcripts; refresh for fresh totals.")
                .key("usage/totals/refreshing")
                .font(type_::SMALL)
                .color(palette.muted)
        }))
}

/// The view, filling its parent; `wide` lays the overview out in columns, and hours read on a
/// 12-hour clock unless `hour12` is off.
pub fn render(view: &UsageView, now_ms: i64, wide: bool, hour12: bool, palette: &Palette) -> El {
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
        match view.report.as_ref() {
            Some(UsageReport {
                totals: Fetched::Ready(totals),
                window,
                ..
            }) => content.push(overview(view, totals, window, hour12, wide, palette)),
            Some(UsageReport {
                totals: Fetched::Unsupported,
                ..
            }) => content.push(
                text("This server does not report token usage yet.")
                    .key("usage/totals/unsupported")
                    .font(type_::BODY)
                    .color(palette.muted),
            ),
            Some(UsageReport {
                totals: Fetched::Failed(error),
                ..
            }) => content.push(banner(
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
        .child(col().w_full().grow(1.0).min_h(0.0).child(render(
            &app.usage,
            app.now_ms,
            window.0 >= 1024.0,
            hour12(app),
            palette,
        )));
    route_modal("usage/modal", dialog, palette, window.0)
}

/// `resolveHour12`: the device's Time format, the locale's 12-hour clock by default.
fn hour12(app: &App) -> bool {
    let format = &crate::view::settings::general::TIME_FORMAT;
    app.setting(format.key, format.scope, &format.control.default_value())
        .as_str()
        != Some("24-hour")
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
        Breakdown, UsageAction, UsageMetric, UsageView, compact, day_label, dollars, hour_label,
        nice_scale, percent, share, shortcut_action, smooth_curve,
    };

    #[test]
    fn counts_and_costs_read_the_way_the_web_writes_them() {
        assert_eq!(compact(999), "999");
        assert_eq!(compact(1_000), "1K");
        assert_eq!(compact(3_450), "3.45K");
        assert_eq!(compact(12_340), "12.3K");
        assert_eq!(compact(999_960), "1M", "the unit is chosen after rounding");
        assert_eq!(compact(1_240_000), "1.24M");
        assert_eq!(compact(1_200_000), "1.20M", "only all-zero decimals drop");
        assert_eq!(compact(5_000_000_000), "5B");
        assert_eq!(dollars(1.25), "$1.25");
        assert_eq!(dollars(1_234.5), "$1,234.50");
        assert_eq!(dollars(0.001), "$0.00");
        assert_eq!(dollars(0.0), "$0.00");
        assert_eq!(percent(0.25), "25.0%");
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

    #[test]
    fn the_chart_scales_to_nice_ticks_and_labels_its_periods() {
        assert_eq!(
            nice_scale(37.0, 0.01),
            (40.0, vec![0.0, 10.0, 20.0, 30.0, 40.0])
        );
        let (max, ticks) = nice_scale(0.03, 0.01);
        assert!((max - 0.03).abs() < 1e-9 && ticks.len() == 4, "{ticks:?}");
        assert_eq!(nice_scale(0.0, 1.0), (0.0, vec![0.0]));
        let curve = smooth_curve(&[[0.0, 100.0], [10.0, 0.0], [20.0, 100.0], [30.0, 100.0]]);
        let flattened =
            rune::Shape::new().stroke_path(&curve, 1.0, rune::LineCap::Butt, rune::Color::WHITE);
        assert!(!flattened.is_empty());
        assert_eq!(hour_label(15 * 3_600_000, true), "3 PM");
        assert_eq!(hour_label(0, true), "12 AM");
        assert_eq!(hour_label(15 * 3_600_000, false), "15:00");
        assert_eq!(day_label("2026-12-07"), "Dec 7");
        let mut view = UsageView::default();
        assert!(!view.reduce(UsageAction::Breakdown(Breakdown::Time)));
        assert_eq!(view.breakdown, Breakdown::Time);
    }
}
