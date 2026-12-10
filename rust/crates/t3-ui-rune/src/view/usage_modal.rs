//! The Usage view (`_chat.usage.tsx`, `UsagePage`): each provider's limits pooled across its
//! accounts and usage hubs with their pace and reset countdowns, or the period's cost or tokens
//! from `server.getUsageSummary`, in the route modal Settings opens in (`AppRouteModal`), with
//! the environment filter, the model detail and the custom model prices. `c` / `t` / `l` pick the
//! metric and `⌘⇧1`–`⌘⇧4` the period (`usageShortcuts.ts`).

use std::collections::{BTreeMap, BTreeSet};

use rune::tok::TextStyle;
use rune::{
    Align, Color, Cursor, El, HasPopup, Icon, Key, KeyEvent, LineCap, Path, PointerEvent,
    ScrollSpec, Shape, Side, TextEdit, Tx, col, el, row, text,
};
use serde_json::{Map, Value, json};
use t3_client_runtime::provider_settings::{reads_usage, usage_access_reads, with_usage_access};
use t3_client_runtime::usage_limits::{
    ConsumeResetCreditInput, HttpQuotaSource, LimitAccount, LimitAccountSource, LimitPool,
    LimitPoolMember, LimitPoolWindow, LimitWindow as PooledWindow, ResetCredits, SourceKind,
    UsageLimitSourceSnapshot, UsageLimits, collect_external_usage_links,
    collect_http_quota_sources, collect_limit_accounts, collect_limit_pools,
};
use t3_client_runtime::utility_rpc::{
    Feed, Fetched, ModelUsage, ProviderLimits, ProviderUsage, UsagePeriod, UsageReport,
    UsageTotals, UsageWindow, UtilityRequest, Wake,
};

use super::pull_requests_panel::{menu_item, menu_popup, open_link, page, segment, segment_track};
use super::settings::state::Scope;
use crate::app::{App, Overlay, UiCommand};
use crate::icons;
use crate::motion;
use crate::provider_icons::{instance_mark, provider_glyph};
use crate::theme::{Palette, metrics, mix_srgb, srgb, type_};
use crate::view::parts::{
    self, Badge, Bind, Tone, badge, banner, empty_state, fade, toggle_switch,
};
use crate::view::{ButtonLook, button, glyph, icon_button, route_modal};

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageAction {
    /// Show another metric.
    Metric(UsageMetric),
    /// Total another period.
    Period(u16),
    /// Probe the limits again and rescan the period.
    Refresh,
    /// List the breakdown by model or by period.
    Breakdown(Breakdown),
    /// Open (or close) a header menu.
    ToggleMenu(UsageMenu),
    /// Close the open menu.
    CloseMenu,
    /// Every environment (`true`), or none.
    AllEnvironments(bool),
    /// Pick or drop one environment, out of every listed one.
    ToggleEnvironment(String, Vec<String>),
    /// Count what limits used rather than what they have left (`usageLimitsShowUsed`).
    ShowUsed(bool),
    /// Open a pooled segment's detail, or close it.
    Segment(Option<SegmentAt>),
    /// Show or hide the open detail's email.
    RevealEmail,
    /// Open an external dashboard's info, by its URL, or close it.
    Link(Option<String>),
    /// Turn one agent's usage access off or back on before answering.
    AccessToggle(String),
    /// Answer the usage access question: allow the agents left on, or none.
    AnswerAccess(bool),
    /// Open a model's detail, by its provider and model, or close it.
    Model(Option<(String, String)>),
    /// Open the custom model prices, with the add row naming a model, or close them.
    OpenPrices(Option<String>),
    /// Close the custom model prices.
    ClosePrices,
    /// Reset a model's price and mapping to automatic, or undo that.
    TogglePriceReset(String),
    /// Stage the add row's price.
    AddPrice,
    /// Drop the staged changes.
    DiscardPrices,
    /// Save the staged changes.
    SavePrices,
}

/// The header menu that is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageMenu {
    /// The environment filter (`UsageEnvironmentFilter`).
    Environment,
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

/// The add row of the custom model prices (`UsagePriceForm`): the model and its rates in USD per
/// million tokens.
#[derive(Clone, Default)]
pub struct PriceForm {
    /// The model ID.
    pub model: TextEdit,
    /// `inputCostPerMillionTokens`.
    pub input: TextEdit,
    /// `outputCostPerMillionTokens`.
    pub output: TextEdit,
    /// `cacheReadCostPerMillionTokens`; blank uses the input rate.
    pub cache_read: TextEdit,
    /// `cacheWriteCostPerMillionTokens`; blank uses the input rate.
    pub cache_write: TextEdit,
}

/// The custom model prices while they are open (`UsagePriceOverrides`): what is staged and not
/// yet saved.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PriceDraft {
    /// The models reset to automatic pricing, price and mapping both.
    pub removed: BTreeSet<String>,
    /// The prices added or replaced (`UsageModelPriceOverride`), by model.
    pub added: BTreeMap<String, Value>,
    /// Why the add row cannot be staged.
    pub error: Option<String>,
    /// Whether the last changes went to the server.
    pub saved: bool,
}

/// The view's model: the metric and period (`usagePagePreferences`' defaults), the last report,
/// and what the environment filter, the pooled limits, the model detail and the custom prices
/// hold open.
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
    /// The environments picked, by key; `None` is every environment (`selectedEnvironmentIds`).
    pub environments: Option<BTreeSet<String>>,
    /// The open header menu.
    pub menu: Option<UsageMenu>,
    /// The pooled segment whose detail is open.
    pub segment: Option<SegmentAt>,
    /// Whether the open detail shows its email.
    pub reveal_email: bool,
    /// The external dashboard whose info is open, by URL.
    pub link: Option<String>,
    /// The agents switched off in the usage access question, by instance.
    pub access_declined: BTreeSet<String>,
    /// The agents whose usage access was answered from here, until the view reads again.
    pub access_sent: BTreeSet<String>,
    /// The model whose detail is open, as its provider and model.
    pub model: Option<(String, String)>,
    /// The custom model prices, while they are open.
    pub prices: Option<PriceDraft>,
    /// The custom model prices' add row.
    pub price_form: PriceForm,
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
            environments: None,
            menu: None,
            segment: None,
            reveal_email: false,
            link: None,
            access_declined: BTreeSet::new(),
            access_sent: BTreeSet::new(),
            model: None,
            prices: None,
            price_form: PriceForm::default(),
        }
    }
}

impl UsageView {
    /// Whether the environment keyed `key` is picked.
    #[must_use]
    pub fn shows(&self, key: &str) -> bool {
        self.environments
            .as_ref()
            .is_none_or(|picked| picked.contains(key))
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
            UsageAction::ToggleMenu(menu) => {
                self.menu = (self.menu != Some(menu)).then_some(menu);
                false
            }
            UsageAction::CloseMenu => {
                self.menu = None;
                false
            }
            UsageAction::AllEnvironments(all) => {
                self.environments = if all { None } else { Some(BTreeSet::new()) };
                false
            }
            UsageAction::ToggleEnvironment(key, listed) => {
                let mut picked: BTreeSet<String> = listed
                    .iter()
                    .filter(|listed| self.shows(listed))
                    .cloned()
                    .collect();
                if !picked.remove(&key) {
                    picked.insert(key);
                }
                self.environments = (picked.len() != listed.len()).then_some(picked);
                false
            }
            UsageAction::Segment(at) => {
                self.segment = at;
                self.reveal_email = false;
                false
            }
            UsageAction::RevealEmail => {
                self.reveal_email = !self.reveal_email;
                false
            }
            UsageAction::Link(url) => {
                self.link = url;
                false
            }
            UsageAction::AccessToggle(instance_id) => {
                if !self.access_declined.remove(&instance_id) {
                    self.access_declined.insert(instance_id);
                }
                false
            }
            UsageAction::Model(model) => {
                self.model = model;
                false
            }
            action => {
                self.reduce_prices(action);
                false
            }
        }
    }

    /// Applies what the custom model prices handle themselves.
    fn reduce_prices(&mut self, action: UsageAction) {
        match action {
            UsageAction::OpenPrices(model) => {
                self.menu = None;
                self.model = None;
                self.prices = Some(PriceDraft::default());
                self.price_form = PriceForm {
                    model: TextEdit::new(model.unwrap_or_default()),
                    ..PriceForm::default()
                };
            }
            UsageAction::ClosePrices => self.prices = None,
            UsageAction::TogglePriceReset(model) => {
                if let Some(draft) = self.prices.as_mut() {
                    if draft.added.remove(&model).is_none() && !draft.removed.remove(&model) {
                        draft.removed.insert(model);
                    }
                    draft.saved = false;
                }
            }
            UsageAction::AddPrice => {
                if let Some(draft) = self.prices.as_mut() {
                    match parse_price_form(&self.price_form) {
                        Ok((model, price)) => {
                            draft.removed.remove(&model);
                            draft.added.insert(model, price);
                            draft.error = None;
                            draft.saved = false;
                            self.price_form = PriceForm::default();
                        }
                        Err(error) => draft.error = Some(error),
                    }
                }
            }
            UsageAction::DiscardPrices => {
                if let Some(draft) = self.prices.as_mut() {
                    *draft = PriceDraft::default();
                }
            }
            // The host saves the rest; the actions above take the others.
            _ => {}
        }
    }
}

/// `usagePriceOverrides`: the custom prices, by model.
const PRICE_OVERRIDES: &str = "usagePriceOverrides";
/// `usageModelAliases`: the models counted as another, by model.
const MODEL_ALIASES: &str = "usageModelAliases";

/// The price fields (`USAGE_PRICE_FIELDS`): their key, their label, and whether a blank one
/// falls back to the input rate.
const PRICE_FIELDS: [(&str, &str, bool); 4] = [
    ("inputCostPerMillionTokens", "Input", false),
    ("outputCostPerMillionTokens", "Output", false),
    ("cacheReadCostPerMillionTokens", "Cache read", true),
    ("cacheWriteCostPerMillionTokens", "Cache write", true),
];

/// A typed rate (`parseUsagePriceForm`'s pattern): digits with an optional fraction and
/// exponent, never negative, never a nonzero figure that rounds to nothing.
fn rate(raw: &str) -> Option<f64> {
    let (mantissa, exponent) = match raw.find(['e', 'E']) {
        Some(at) => (&raw[..at], Some(&raw[at + 1..])),
        None => (raw, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let mantissa_ok = digits(whole)
        && digits(fraction)
        && (!whole.is_empty() || (!fraction.is_empty() && mantissa.contains('.')));
    let exponent_ok = exponent.is_none_or(|exponent| {
        let unsigned = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !unsigned.is_empty() && digits(unsigned)
    });
    if !(mantissa_ok && exponent_ok) {
        return None;
    }
    let value = raw.parse::<f64>().ok().filter(|value| value.is_finite())?;
    if value == 0.0 && mantissa.bytes().any(|byte| (b'1'..=b'9').contains(&byte)) {
        return None;
    }
    Some(value)
}

/// `parseUsagePriceForm`: the add row as a model and its `UsageModelPriceOverride`, or why it
/// cannot be saved. A blank cache rate uses the input price; an explicit zero is free.
///
/// # Errors
///
/// Names the missing model or rate, or the rate that is not a non-negative number.
pub fn parse_price_form(form: &PriceForm) -> Result<(String, Value), String> {
    let model = form.model.text.trim();
    if model.is_empty() {
        return Err("Enter a model ID.".to_owned());
    }
    let edits = [
        &form.input,
        &form.output,
        &form.cache_read,
        &form.cache_write,
    ];
    let mut price = Map::new();
    for ((key, label, optional), edit) in PRICE_FIELDS.into_iter().zip(edits) {
        let raw = edit.text.trim().replacen(',', ".", 1);
        if raw.is_empty() {
            if optional {
                continue;
            }
            return Err(format!("{label} is required."));
        }
        let value = rate(&raw).ok_or_else(|| "Use non-negative numbers for prices.".to_owned())?;
        price.insert(key.to_owned(), json!(value));
    }
    Ok((model.to_owned(), Value::Object(price)))
}

/// The prices and mappings the server keeps (`usagePriceOverrides`, `usageModelAliases`).
fn saved_prices(app: &App) -> (Map<String, Value>, Map<String, Value>) {
    let read = |key: &str| match app.setting(key, Scope::Server, &json!({})) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    (read(PRICE_OVERRIDES), read(MODEL_ALIASES))
}

/// The prices and mappings `draft` would save over `saved` (`usagePriceTableChanges`): a reset
/// model loses both, an added price replaces the model's and drops its mapping.
fn staged_prices(
    (prices, aliases): &(Map<String, Value>, Map<String, Value>),
    draft: &PriceDraft,
) -> (Map<String, Value>, Map<String, Value>) {
    let mut prices = prices.clone();
    let mut aliases = aliases.clone();
    for model in &draft.removed {
        prices.remove(model);
        aliases.remove(model);
    }
    for (model, price) in &draft.added {
        prices.insert(model.clone(), price.clone());
        aliases.remove(model);
    }
    (prices, aliases)
}

/// Saves the staged prices and mappings (`server.updateSettings`), each record whole.
fn save_prices(app: &mut App) {
    let Some(draft) = app.usage.prices.clone() else {
        return;
    };
    let saved = saved_prices(app);
    let (prices, aliases) = staged_prices(&saved, &draft);
    if prices != saved.0 {
        app.set_setting(
            PRICE_OVERRIDES,
            Scope::Server,
            Value::Object(prices),
            &json!({}),
        );
    }
    if aliases != saved.1 {
        app.set_setting(
            MODEL_ALIASES,
            Scope::Server,
            Value::Object(aliases),
            &json!({}),
        );
    }
    app.usage.prices = Some(PriceDraft {
        saved: true,
        ..PriceDraft::default()
    });
}

/// The pooled limits of the connected environment, as the store and the last report hold them.
fn limits_model(app: &App) -> LimitsModel {
    app.store.read(|state| {
        let providers = state
            .config()
            .map_or(&[][..], |config| config.providers.as_slice());
        LimitsModel::collect(
            providers,
            state.usage_limit_sources(),
            app.usage.report.as_ref(),
        )
    })
}

/// Answers the usage access question (`useUsageAccessChoices`): each waiting agent is saved as
/// allowed, unless it was switched off or `allow` is off.
fn answer_access(app: &mut App, allow: bool) {
    for prompt in limits_model(app).access {
        if app.usage.access_sent.contains(&prompt.instance_id) {
            continue;
        }
        let allowed = allow && !app.usage.access_declined.contains(&prompt.instance_id);
        let instance = app
            .provider_instances()
            .get(&prompt.instance_id)
            .cloned()
            .unwrap_or_else(|| json!({ "driver": prompt.driver }));
        app.save_provider_instance(
            &prompt.instance_id,
            with_usage_access(&instance, allowed),
            Map::new(),
        );
        app.usage.access_sent.insert(prompt.instance_id);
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

/// The `usageLimitsShowUsed` client setting: limit bars count what is used, not what is left.
pub const SHOW_USED: &str = "usageLimitsShowUsed";

/// `CHATGPT_USAGE_URL`: ChatGPT's own usage page, for connections whose limits R3 cannot read.
const CHATGPT_USAGE_URL: &str = "https://chatgpt.com/#settings/Usage";

/// `text-3xs font-semibold leading-none`: an account chip's initials, a segment's number.
const MICRO: TextStyle = TextStyle::new(10.0, 600.0).lh(12.0);

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Lucide `ticket` (`TicketIcon`): a banked reset credit.
static TICKET: Icon = Icon {
    name: "t3-ticket",
    view: 24.0,
    body: concat!(
        r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
        r#"<path d="M2 9a3 3 0 0 1 0 6v2a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-2a3 3 0 0 1 0-6V7a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2Z"/>"#,
        r#"<path d="M13 5v2"/><path d="M13 17v2"/><path d="M13 11v2"/>"#,
        "</g>"
    ),
};

/// How spending runs against the window (`LimitPace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pace {
    Ahead,
    On,
    Under,
}

/// `remainingPercent`: what is left of `used_percent`, rounded, 0 to 100.
fn remaining(used_percent: f64) -> u32 {
    let left = (100.0 - used_percent.clamp(0.0, 100.0)).round();
    (0u32..=100)
        .find(|percent| f64::from(*percent) >= left)
        .unwrap_or(100)
}

/// `percent` rounded to a whole percent, 0 to 100.
fn whole_percent(percent: f64) -> u32 {
    100 - remaining(percent)
}

/// `usageLimitDisplayPercent`: what is left, or what is used when `show_used`.
fn shown_percent(remaining: u32, show_used: bool) -> u32 {
    if show_used {
        100 - remaining.min(100)
    } else {
        remaining
    }
}

/// `percent` of a bar, 0 to 1.
fn bar_fraction(percent: u32) -> f32 {
    f32::from(u16::try_from(percent.min(100)).unwrap_or(100)) / 100.0
}

/// How much of a window `duration_mins` long that resets at `resets_at` has passed at `now_ms`,
/// in thousandths (`elapsedShare`); `None` without a reset clock.
fn elapsed_permille(
    resets_at: Option<i64>,
    duration_mins: Option<u64>,
    now_ms: i64,
) -> Option<u32> {
    let length = i64::try_from(duration_mins?).ok()?.checked_mul(MINUTE_MS)?;
    if length <= 0 {
        return None;
    }
    let left = resets_at?.checked_sub(now_ms)?;
    let passed = length.checked_sub(left)?.clamp(0, length);
    u32::try_from(passed.checked_mul(1_000)? / length).ok()
}

/// `paceOfShares`: more than five points either side of even spending is ahead or under.
fn pace_of(used_percent: f64, elapsed_permille: u32) -> Pace {
    let gap = used_percent - f64::from(elapsed_permille) / 10.0;
    if gap > 5.0 {
        Pace::Ahead
    } else if gap < -5.0 {
        Pace::Under
    } else {
        Pace::On
    }
}

/// `paceRemainingPercent`: how much of the window is left on the clock, rounded.
fn clock_left(elapsed_permille: u32) -> u32 {
    remaining(f64::from(elapsed_permille) / 10.0)
}

/// A pooled window's pace (`pool.pace`): the timed members' mean spend against their mean
/// elapsed share, and that share as what an even pace leaves.
fn pool_pace(window: &LimitPoolWindow, now_ms: i64) -> Option<(Pace, u32)> {
    let timed: Vec<(f64, u32)> = window
        .members
        .iter()
        .filter_map(|member| {
            let passed = elapsed_permille(
                member.window.resets_at,
                member.window.window_duration_mins,
                now_ms,
            )?;
            Some((member.window.used_percent, passed))
        })
        .collect();
    let count = u32::try_from(timed.len()).ok().filter(|count| *count > 0)?;
    let used = timed.iter().map(|(used, _)| used).sum::<f64>() / f64::from(count);
    let passed = timed.iter().map(|(_, passed)| passed).sum::<u32>() / count;
    Some((pace_of(used, passed), clock_left(passed)))
}

/// `formatDuration`: `2d 4h`, `3h 12m`, `5m`.
fn duration(ms: i64) -> String {
    let ms = ms.max(0);
    let (days, hours, minutes) = (ms / DAY_MS, ms % DAY_MS / HOUR_MS, ms % HOUR_MS / MINUTE_MS);
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

/// How [`resets_in`] words the countdown (`formatResetsIn`'s `style`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResetWords {
    /// `resets in 2h 12m`.
    Full,
    /// `in 2h 12m`.
    In,
    /// `↻ 2h 12m`.
    Refill,
}

/// `formatResetsIn`: the countdown to `resets_at`, or `None` without one.
fn resets_in(resets_at: Option<i64>, now_ms: i64, words: ResetWords) -> Option<String> {
    let at = resets_at?;
    if at <= now_ms {
        return Some("resets now".to_owned());
    }
    if at - now_ms < MINUTE_MS {
        return Some("Resets momentarily".to_owned());
    }
    let left = duration(at - now_ms);
    Some(match words {
        ResetWords::Full => format!("resets in {left}"),
        ResetWords::In => format!("in {left}"),
        ResetWords::Refill => format!("↻ {left}"),
    })
}

/// `formatUpcomingTimestamp`: `3:05 PM` today, `tomorrow at 3:05 PM`, then `12/11 3:05 PM`.
/// `offset` pins the zone (seconds east of UTC) for tests; `None` reads the OS time zone.
fn upcoming_label(at_ms: i64, now_ms: i64, hour12: bool, offset: Option<i32>) -> String {
    let local = |ms: i64| match offset {
        Some(offset) => rune::time::LocalTime::at_offset(ms, offset),
        None => rune::time::LocalTime::at(ms),
    };
    let (at, now, tomorrow) = (local(at_ms), local(now_ms), local(now_ms + DAY_MS));
    let time = if hour12 {
        let hour = match at.hour % 12 {
            0 => 12,
            hour => hour,
        };
        let half = if at.hour < 12 { "AM" } else { "PM" };
        format!("{hour}:{:02} {half}", at.minute)
    } else {
        format!("{:02}:{:02}", at.hour, at.minute)
    };
    let day = |time: &rune::time::LocalTime| (time.year, time.month, time.day);
    if day(&at) == day(&now) {
        time
    } else if day(&at) == day(&tomorrow) {
        format!("tomorrow at {time}")
    } else {
        format!("{}/{} {time}", at.month, at.day)
    }
}

/// `accountInitials`: the first letters of an email's name and domain.
fn account_initials(email: &str) -> String {
    let mut parts = email.split('@');
    let initials: String = [parts.next(), parts.next()]
        .into_iter()
        .filter_map(|part| part?.chars().next())
        .collect::<String>()
        .to_uppercase();
    if initials.is_empty() {
        "?".to_owned()
    } else {
        initials
    }
}

/// `accountHue`: the hue an email's chip takes, 0 to 359, hashed as the web hashes it.
fn account_hue(email: &str) -> u16 {
    let hash = email.encode_utf16().fold(0_i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(i32::from(unit))
    });
    u16::try_from(i64::from(hash).abs() % 360).unwrap_or(0)
}

/// `AccountChip`: an email's initials on a 16-point circle in the email's own hue.
fn account_chip(email: &str, palette: &Palette) -> El {
    let hue = f32::from(account_hue(email));
    let initials = account_initials(email);
    el().size(16.0, 16.0)
        .radius(8.0)
        .center()
        .role("img")
        .label(format!("Account {initials}"))
        .fill(rune::oklch(0.85, 0.08, hue))
        .child(
            text(initials)
                .font(palette.ui(MICRO))
                .color(rune::oklch(0.35, 0.1, hue)),
        )
}

/// `redactedPlaceholder`: a stand-in as long as `value`, keeping its `@ . - _`, the same every
/// time for the same value.
fn redacted(value: &str) -> String {
    const ALPHABET: &[u8; 31] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut state = value.encode_utf16().fold(0x811c_9dc5_u32, |state, unit| {
        (state ^ u32::from(unit)).wrapping_mul(0x0100_0193)
    });
    value
        .chars()
        .map(|glyph| {
            if matches!(glyph, '@' | '.' | '-' | '_') {
                return glyph;
            }
            state = (state ^ (state >> 13)).wrapping_mul(0x85eb_ca6b);
            state = (state ^ (state >> 16)).wrapping_mul(0xc2b2_ae35);
            let signed = i32::from_ne_bytes(state.to_ne_bytes());
            let index = usize::try_from(signed.unsigned_abs() % 31).unwrap_or(0);
            char::from(ALPHABET[index])
        })
        .collect()
}

/// The host of an endpoint URL, when it names one off this machine.
fn remote_host(endpoint: &str) -> Option<String> {
    let rest = endpoint
        .split_once("://")
        .map_or(endpoint, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = host.split(':').next()?.trim().to_lowercase();
    let local = host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.starts_with("127.")
        || host == "0.0.0.0";
    (!local).then_some(host)
}

/// A driver's name (`providerClients.get(driver).label`).
fn driver_name(driver: &str) -> String {
    t3_client_runtime::provider_settings::provider_driver(driver)
        .map_or_else(|| driver.to_owned(), |known| known.label.to_owned())
}

/// What a limits read came to (`limitsNotice`), or `None` when there are bars to draw.
fn limits_notice(limits: &UsageLimits) -> Option<String> {
    if limits.needs_usage_access {
        return Some("Allow usage access to show this agent's limits.".to_owned());
    }
    match limits.unavailable.as_ref() {
        Some(unavailable) if unavailable.reason == "unsupported" => Some(
            unavailable
                .message
                .clone()
                .unwrap_or_else(|| "This account has no subscription limits.".to_owned()),
        ),
        Some(unavailable) if unavailable.reason == "probeFailed" => Some(
            unavailable
                .message
                .clone()
                .unwrap_or_else(|| "Could not read limits.".to_owned()),
        ),
        _ => limits
            .windows
            .is_empty()
            .then(|| "No limits reported.".to_owned()),
    }
}

/// `providersWithLimits`: an enabled, installed, available provider that reports limits.
fn provider_limits_of(provider: &Value) -> Option<UsageLimits> {
    let installed = provider.get("installed").and_then(Value::as_bool) != Some(false);
    let available = provider.get("availability").and_then(Value::as_str) != Some("unavailable");
    let enabled = provider.get("enabled").and_then(Value::as_bool) == Some(true);
    if !(enabled && installed && available) {
        return None;
    }
    serde_json::from_value(provider.get("usageLimits")?.clone()).ok()
}

/// A provider's instance id, driver and name (`displayName`, else the driver).
fn provider_identity(provider: &Value) -> Option<(String, String, String)> {
    let field = |key: &str| provider.get(key).and_then(Value::as_str);
    let instance_id = field("instanceId")?.to_owned();
    let driver = field("driver")?.to_owned();
    let name = field("displayName")
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| driver.clone(), str::to_owned);
    Some((instance_id, driver, name))
}

/// One external usage dashboard (`collectExternalUsageLinks`): the driver it belongs to, the
/// accounts it covers and the provider's words about it.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageLink {
    /// The provider driver whose section shows it.
    pub driver: String,
    /// What the link is called.
    pub label: String,
    /// Where it goes.
    pub url: String,
    /// Why the provider sends you there, when it says.
    pub message: Option<String>,
    /// The accounts it covers.
    pub accounts: Vec<String>,
}

/// One agent that waits on usage access (`UsageAccessPrompt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessPrompt {
    /// The provider instance.
    pub instance_id: String,
    /// Its driver.
    pub driver: String,
    /// Its name.
    pub label: String,
}

/// One line of the limits notice (`collectLimitNotices`), keyed by what it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitNotice {
    /// Its element key.
    pub key: String,
    /// Its words.
    pub words: String,
}

/// What the Limits metric shows for the connected environment (`UsageLimitsPooled`): each
/// driver's pooled accounts and windows, the HTTP quota sources, the external dashboards, the
/// agents that wait on usage access and the notices.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LimitsModel {
    /// Each driver's pooled accounts and windows.
    pub pools: Vec<LimitPool>,
    /// The HTTP quota sources with accounts.
    pub quota_sources: Vec<HttpQuotaSource>,
    /// The providers' external usage dashboards.
    pub links: Vec<UsageLink>,
    /// The agents that wait on usage access.
    pub access: Vec<AccessPrompt>,
    /// Why some providers or hubs draw no bars.
    pub notices: Vec<LimitNotice>,
    /// The usage-limit sources the hub accounts came from.
    pub sources: Vec<UsageLimitSourceSnapshot>,
}

impl LimitsModel {
    /// Pools the providers' limits with the usage-limit sources' accounts (`collectLimitAccounts`
    /// and `collectLimitPools`). A provider the config snapshot carries no limits for falls back
    /// to `report`'s read of it, as an older server's config stream never updates them.
    #[must_use]
    pub fn collect(
        providers: &[Value],
        sources: &[UsageLimitSourceSnapshot],
        report: Option<&UsageReport>,
    ) -> Self {
        let mut accounts = collect_limit_accounts(providers, sources);
        let mut notices = Vec::new();
        let mut access = Vec::new();
        let mut covered = BTreeSet::new();
        for provider in providers {
            let Some((instance_id, driver, name)) = provider_identity(provider) else {
                continue;
            };
            let Some(limits) = provider_limits_of(provider) else {
                continue;
            };
            covered.insert(instance_id.clone());
            if limits.needs_usage_access && reads_usage(&driver) {
                access.push(AccessPrompt {
                    instance_id,
                    driver,
                    label: name,
                });
                continue;
            }
            // A bare unsupported means no limits; an external usage link shows its message.
            let silent = limits.unavailable.as_ref().is_some_and(|unavailable| {
                unavailable.reason == "unsupported"
                    && (unavailable.message.is_none() || limits.external_usage.is_some())
            });
            if let Some(notice) = limits_notice(&limits).filter(|_| !silent) {
                notices.push(LimitNotice {
                    key: format!("usage/limits/{instance_id}/note"),
                    words: format!("{name}: {notice}"),
                });
            }
        }
        for limits in report.map_or(&[][..], |report| report.limits.as_slice()) {
            let provider = &limits.provider;
            if covered.contains(&provider.instance_id) {
                continue;
            }
            if let Some(note) = &limits.note {
                notices.push(LimitNotice {
                    key: format!("usage/limits/{}/note", provider.instance_id),
                    words: format!("{}: {note}", provider.label()),
                });
            }
            if !limits.windows.is_empty() {
                accounts.push(report_account(limits));
            }
        }
        for source in sources {
            notices.extend(source_notice(source));
            notices.extend(failed_hub_accounts(source, &accounts));
        }
        Self {
            pools: collect_limit_pools(&accounts),
            quota_sources: collect_http_quota_sources(sources),
            links: usage_links(providers),
            access,
            notices,
            sources: sources.to_vec(),
        }
    }

    /// Whether there is nothing at all to show (`No provider … reports subscription limits.`).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pools.is_empty()
            && self.quota_sources.is_empty()
            && self.links.is_empty()
            && self.access.is_empty()
            && self.notices.is_empty()
    }

    /// The source a hub account came from.
    fn source(&self, account: &LimitAccount) -> Option<&UsageLimitSourceSnapshot> {
        match &account.source {
            LimitAccountSource::Hub { source_id } => {
                self.sources.iter().find(|source| &source.id == source_id)
            }
            LimitAccountSource::Provider { .. } => None,
        }
    }
}

/// A provider the report read and the config snapshot did not, as a limit account of its own.
fn report_account(limits: &ProviderLimits) -> LimitAccount {
    let provider = &limits.provider;
    LimitAccount {
        key: format!("instance:{}", provider.instance_id),
        driver: provider.driver.clone(),
        display_name: Some(provider.label().to_owned()),
        email: None,
        plan: None,
        source: LimitAccountSource::Provider {
            instance_id: provider.instance_id.clone(),
        },
        redeem: Some(ConsumeResetCreditInput::Instance {
            instance_id: provider.instance_id.clone(),
            credit_id: None,
        }),
        limits: UsageLimits {
            checked_at_ms: limits.checked_at,
            windows: limits
                .windows
                .iter()
                .map(|window| PooledWindow {
                    id: window.id.clone(),
                    kind: "other".to_owned(),
                    label: window.label.clone(),
                    used_percent: window.used_percent,
                    resets_at: window.resets_at,
                    window_duration_mins: window.window_duration_mins,
                    ..PooledWindow::default()
                })
                .collect(),
            ..UsageLimits::default()
        },
    }
}

/// Why a source shows no accounts (`collectLimitNotices`): its read failed, it found none of the
/// providers it reads, or it reported none.
fn source_notice(source: &UsageLimitSourceSnapshot) -> Option<LimitNotice> {
    let reported = match source.kind {
        SourceKind::Http => source.quota_accounts.len(),
        SourceKind::Cliproxy => source.accounts.len(),
    };
    let words = if let Some(error) = &source.error {
        format!("{}: {error}", source.label)
    } else if source.accounts.is_empty() && !source.unread_providers.is_empty() {
        format!(
            "{}: No Codex, Claude, or Grok accounts. Skipped {}.",
            source.label,
            source.unread_providers.join(", ")
        )
    } else if reported == 0 {
        format!("{}: No accounts reported.", source.label)
    } else {
        return None;
    };
    Some(LimitNotice {
        key: format!("usage/limits/source/{}/note", source.id),
        words,
    })
}

/// `unshownFailedHubAccounts` for one source: the accounts whose read failed and that no row
/// shows under the same driver and email.
fn failed_hub_accounts(
    source: &UsageLimitSourceSnapshot,
    shown: &[LimitAccount],
) -> Vec<LimitNotice> {
    let same_email = |left: Option<&str>, right: Option<&str>| match (left, right) {
        (Some(left), Some(right)) => left.trim().eq_ignore_ascii_case(right.trim()),
        _ => false,
    };
    source
        .accounts
        .iter()
        .filter(|account| {
            account
                .usage_limits
                .unavailable
                .as_ref()
                .is_some_and(|unavailable| unavailable.reason == "probeFailed")
        })
        .filter(|account| {
            !shown.iter().any(|row| {
                row.driver == account.driver
                    && same_email(row.email.as_deref(), account.email.as_deref())
            })
        })
        .filter_map(|account| {
            let name = account
                .email
                .clone()
                .unwrap_or_else(|| account.id.trim_end_matches(".json").to_owned());
            let notice = limits_notice(&account.usage_limits)?;
            Some(LimitNotice {
                key: format!("usage/limits/source/{}/{}/note", source.id, account.id),
                words: format!("{} · {name}: {notice}", source.label),
            })
        })
        .collect()
}

/// The external dashboards (`collect_external_usage_links`), each with the driver whose
/// section shows it, the accounts it covers and the provider's words.
fn usage_links(providers: &[Value]) -> Vec<UsageLink> {
    collect_external_usage_links(providers)
        .into_iter()
        .filter_map(|link| {
            let covering: Vec<&Value> = providers
                .iter()
                .filter(|provider| {
                    provider
                        .pointer("/usageLimits/externalUsage/url")
                        .and_then(Value::as_str)
                        == Some(link.url.as_str())
                })
                .collect();
            let (_, driver, _) = covering
                .iter()
                .find_map(|provider| provider_identity(provider))?;
            Some(UsageLink {
                driver,
                message: covering.iter().find_map(|provider| {
                    provider
                        .pointer("/usageLimits/unavailable/message")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                }),
                accounts: covering
                    .iter()
                    .filter_map(|provider| provider_identity(provider))
                    .map(|(_, _, name)| name)
                    .collect(),
                label: link.label,
                url: link.url,
            })
        })
        .collect()
}

/// One environment the Usage filter lists (`EnvironmentUsageStatus`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageEnvironment {
    /// What the selection holds it by: its environment id, else the window's key for it.
    pub key: String,
    /// Its name.
    pub label: String,
    /// Whether it is the environment this window reads usage from.
    pub connected: bool,
}

/// The environments the filter lists: the one this window is connected to, every other one it
/// knows, and the connected environment's linked ones (`useUsage().environments`).
#[must_use]
pub fn usage_environments(app: &App) -> Vec<UsageEnvironment> {
    let mut listed: Vec<UsageEnvironment> = app
        .store
        .read(|state| {
            state.config().map(|config| UsageEnvironment {
                key: config.environment.environment_id.to_string(),
                label: config.environment.label.to_string(),
                connected: true,
            })
        })
        .into_iter()
        .collect();
    let has_connected = !listed.is_empty();
    let mut add = |key: String, label: &str| {
        if !listed.iter().any(|held| held.key == key) {
            listed.push(UsageEnvironment {
                key,
                label: label.to_owned(),
                connected: false,
            });
        }
    };
    for known in &app.environments.environments {
        if known.current && has_connected {
            continue;
        }
        add(
            known
                .environment_id
                .clone()
                .unwrap_or_else(|| known.id.clone()),
            &known.name,
        );
    }
    if let Some(Fetched::Ready(list)) = &app.environments_map.links.answer {
        for link in &list.links {
            add(link.environment_id.clone(), &link.label);
        }
    }
    listed
}

/// What the filter's trigger reads: `All environments`, the one picked, or how many.
fn environment_label(view: &UsageView, environments: &[UsageEnvironment]) -> String {
    let Some(picked) = &view.environments else {
        return "All environments".to_owned();
    };
    let chosen: Vec<&UsageEnvironment> = environments
        .iter()
        .filter(|environment| picked.contains(&environment.key))
        .collect();
    match chosen.as_slice() {
        [only] => only.label.clone(),
        chosen => format!("{} environments", chosen.len()),
    }
}

/// A filter row's status (`usageEnvironmentProgress`): how the connected read is doing, or that
/// this window reads no other environment.
fn environment_status(view: &UsageView, environment: &UsageEnvironment) -> &'static str {
    if !environment.connected {
        "Not connected"
    } else if view.error.is_some() {
        "Unavailable"
    } else if view.loading() {
        "Scanning…"
    } else {
        "Ready"
    }
}

/// The environment filter's trigger (`UsageEnvironmentFilter`): the selection and a chevron, or
/// a warning while the connected read failed.
fn environment_trigger<S: 'static>(
    view: &UsageView,
    environments: &[UsageEnvironment],
    bind: Bind<S, UsageView, UsageAction>,
    palette: &Palette,
) -> El {
    let open = view.menu == Some(UsageMenu::Environment);
    let failed = view.metric != UsageMetric::Limits && view.error.is_some();
    let mark = if failed {
        glyph(&icons::CIRCLE_ALERT, 14.0, palette.warning)
            .label("Some environments could not report usage".to_owned())
    } else {
        glyph(&icons::CHEVRON_DOWN, 14.0, fade(palette.muted, 0.8))
    };
    let label = environment_label(view, environments);
    let trigger = row()
        .key("usage/limits/environment")
        .role("button")
        .label(format!("Environments: {label}"))
        .has_popup(HasPopup::Menu)
        .expanded(open)
        .min_w(0.0)
        .shrink()
        .h(28.0)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .radius(metrics::RADIUS_SM)
        .cursor(Cursor::Pointer)
        .child(
            text(label)
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(mark)
        .on_press(bind.send(UsageAction::ToggleMenu(UsageMenu::Environment)));
    motion::hover_surface(trigger, palette.accent)
}

/// One environment's checkbox row: its name, its status and the check.
fn environment_item(
    key: String,
    label: &str,
    status: Option<&str>,
    checked: bool,
    palette: &Palette,
) -> El {
    let mark = glyph(&icons::CHECK, 14.0, palette.foreground);
    let item = row()
        .key(key)
        .role("menuitemcheckbox")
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
        .child(
            text(label.to_owned())
                .font(palette.ui(type_::BODY))
                .color(palette.foreground)
                .truncate()
                .min_w(0.0)
                .grow(1.0)
                .shrink(),
        )
        .children(status.map(|status| {
            text(status.to_owned())
                .font(palette.ui(type_::SMALL))
                .color(if status == "Unavailable" {
                    palette.error
                } else {
                    palette.muted
                })
        }))
        .child(if checked { mark } else { mark.opacity(0.0) });
    motion::hover_surface(item, palette.accent)
}

/// The environment filter's menu: `All environments`, each environment with its status, and
/// `Model prices` (`UsageEnvironmentFilter`'s `MenuPopup`).
fn environment_menu<S: 'static>(
    view: &UsageView,
    environments: &[UsageEnvironment],
    bind: Bind<S, UsageView, UsageAction>,
    palette: &Palette,
) -> El {
    let separator = |key: &str| {
        el().key(key.to_owned())
            .w_full()
            .h(1.0)
            .my(4.0)
            .fill(palette.border)
    };
    let mut items = vec![
        environment_item(
            "usage/limits/environment/all".to_owned(),
            "All environments",
            None,
            view.environments.is_none(),
            palette,
        )
        .on_press(bind.send(UsageAction::AllEnvironments(view.environments.is_some()))),
        separator("usage/limits/environment/separator"),
    ];
    for (index, environment) in environments.iter().enumerate() {
        items.push(
            environment_item(
                format!("usage/limits/environment/{index}"),
                &environment.label,
                Some(environment_status(view, environment)),
                view.shows(&environment.key),
                palette,
            )
            .on_press(
                bind.send(UsageAction::ToggleEnvironment(
                    environment.key.clone(),
                    environments
                        .iter()
                        .map(|environment| environment.key.clone())
                        .collect(),
                )),
            ),
        );
    }
    if environments.is_empty() {
        items.push(
            text("No environments connected.")
                .key("usage/limits/environment/none")
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .px(8.0)
                .py(8.0),
        );
    }
    items.push(separator("usage/limits/environment/separator-prices"));
    items.push(
        menu_item(
            "usage/limits/environment/prices".to_owned(),
            "Model prices",
            Some((&icons::SLIDERS_HORIZONTAL, palette.muted)),
            false,
            false,
            palette,
        )
        .role("menuitem")
        .on_press(bind.send(UsageAction::OpenPrices(None))),
    );
    menu_popup(
        "usage/limits/environment/menu",
        "usage/limits/environment",
        "Environments",
        Align::Start,
        240.0,
        items,
        bind.send(UsageAction::CloseMenu),
        palette,
    )
}

/// What the Limits parts read: the view and its pooled model, the clock, the layout and the
/// time format, and where actions go.
#[derive(Clone, Copy)]
struct LimitsCx<'a> {
    view: &'a UsageView,
    model: &'a LimitsModel,
    now_ms: i64,
    wide: bool,
    hour12: bool,
    show_used: bool,
    bind: Bind<App, UsageView, UsageAction>,
    palette: &'a Palette,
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

/// `AccountName`: what the server calls the account, else its email's chip, else its driver.
fn account_name(account: &LimitAccount, palette: &Palette) -> El {
    if let Some(name) = &account.display_name {
        return text(name.clone())
            .font(palette.ui(type_::SMALL_MEDIUM))
            .color(palette.foreground)
            .truncate()
            .min_w(0.0)
            .shrink();
    }
    if let Some(email) = &account.email {
        return account_chip(email, palette);
    }
    text(driver_name(&account.driver))
        .font(palette.ui(type_::SMALL_MEDIUM))
        .color(palette.foreground)
        .truncate()
        .min_w(0.0)
        .shrink()
}

/// `AccountAvatar`: the provider's mark for an account that redeems through it, else the
/// email's chip.
fn account_avatar(account: &LimitAccount, palette: &Palette) -> Option<El> {
    if account.redeem.is_some() {
        let name = account
            .display_name
            .clone()
            .unwrap_or_else(|| driver_name(&account.driver));
        return Some(instance_mark(&account.driver, &name, None, 20.0, palette));
    }
    account
        .email
        .as_deref()
        .map(|email| account_chip(email, palette))
}

/// The words a segment reads to assistive tech (`segmentLabel`).
fn segment_words(
    account: &LimitAccount,
    window: &PooledWindow,
    now_ms: i64,
    show_used: bool,
) -> String {
    let left = remaining(window.used_percent);
    let name = account.display_name.clone().unwrap_or_else(|| {
        account
            .email
            .as_deref()
            .map_or_else(|| account.driver.clone(), account_initials)
    });
    let mut words = vec![if show_used {
        format!("{name}: {}% used", shown_percent(left, true))
    } else {
        format!("{name}: {left}% left")
    }];
    words.extend(resets_in(window.resets_at, now_ms, ResetWords::Full));
    if let Some(passed) = elapsed_permille(window.resets_at, window.window_duration_mins, now_ms) {
        words.push(format!("{}% of the window left", clock_left(passed)));
    }
    let credits = credits_of(account);
    if credits > 0 {
        words.push(credit_count(credits));
    }
    words.join(", ")
}

/// How many reset credits an account holds.
fn credits_of(account: &LimitAccount) -> u64 {
    account
        .limits
        .reset_credits
        .as_ref()
        .map_or(0, |credits| credits.available_count)
}

/// `N reset credit(s) banked`.
fn credit_count(count: u64) -> String {
    if count == 1 {
        "1 reset credit banked".to_owned()
    } else {
        format!("{count} reset credits banked")
    }
}

/// The `↻ 2h 12m · 🎟 2` chip: the member's refill countdown and banked credits.
fn refill_chip(
    account: &LimitAccount,
    window: &PooledWindow,
    now_ms: i64,
    palette: &Palette,
) -> Option<El> {
    let refill = resets_in(window.resets_at, now_ms, ResetWords::Refill);
    let credits = credits_of(account);
    if refill.is_none() && credits == 0 {
        return None;
    }
    let mut chip = row()
        .px(6.0)
        .py(2.0)
        .gap(6.0)
        .center_y()
        .radius(metrics::RADIUS_SM)
        .fill(palette.background.alpha(0.85))
        .children(refill.clone().map(|refill| {
            text(refill)
                .font(palette.ui(TINY))
                .color(palette.foreground)
        }));
    if credits > 0 {
        if refill.is_some() {
            chip = chip.child(text("·").font(palette.ui(TINY)).color(palette.muted));
        }
        chip = chip.child(
            row()
                .gap(2.0)
                .center_y()
                .child(glyph(&TICKET, 12.0, palette.foreground))
                .child(
                    text(credits.to_string())
                        .font(palette.ui(TextStyle::new(11.0, 600.0).lh(16.0)))
                        .color(palette.foreground),
                ),
        );
    }
    Some(chip)
}

/// Where a segment sits: its pool's driver, its window's index and its member's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentAt {
    /// The pool's driver.
    pub driver: String,
    /// The window, in the pool's order.
    pub window: usize,
    /// The member, in the window's order.
    pub member: usize,
}

impl SegmentAt {
    fn key(&self) -> String {
        format!(
            "usage/limits/{}/window/{}/segment/{}",
            self.driver, self.window, self.member
        )
    }
}

/// One member's segment of a pooled bar (`SegmentTriggers`): what is left (or used) in the
/// provider's colour over the muted track, the refill it is due striped after it and the
/// even-pace tick, all painted under the segment's words: its name and percentage beside
/// others, the refill countdown and banked credits; its number alone when `wide` is off.
fn segment_bar(
    cx: LimitsCx<'_>,
    at: &SegmentAt,
    member: &LimitPoolMember,
    others: bool,
    color: Color,
) -> El {
    let LimitsCx {
        view,
        now_ms,
        wide,
        show_used,
        bind,
        palette,
        ..
    } = cx;
    let left = remaining(member.window.used_percent);
    let shown = shown_percent(left, show_used);
    let fill = bar_fraction(shown);
    let refill = (left < 100 && member.window.resets_at.is_some() && member.refill_percent > 0.0)
        .then(|| bar_fraction(whole_percent(member.refill_percent).min(100 - left)));
    let tick = elapsed_permille(
        member.window.resets_at,
        member.window.window_duration_mins,
        now_ms,
    )
    .map(|passed| bar_fraction(shown_percent(clock_left(passed), show_used)));
    let (wash, stripes, ink) = (color.alpha(0.35), color.alpha(0.2), palette.foreground);
    let mut segment = row()
        .key(at.key())
        .role("button")
        .label(segment_words(
            &member.account,
            &member.window,
            now_ms,
            show_used,
        ))
        .has_popup(HasPopup::Dialog)
        .expanded(view.segment.as_ref() == Some(at))
        .h(if wide { 32.0 } else { 20.0 })
        .grow(1.0)
        .min_w(16.0)
        .px(if wide { 8.0 } else { 0.0 })
        .gap(6.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .fill(palette.surface_muted)
        .clip_rounded(metrics::RADIUS_MD)
        .cursor(Cursor::Pointer)
        .shape_with(move |[width, height], _| {
            let mut shape = Shape::new();
            if fill > 0.0 {
                shape =
                    shape.rounded_rect([0.0, 0.0, width * fill, height], metrics::RADIUS_MD, wash);
            }
            if let Some(refill) = refill {
                // `showUsed` hatches the end of the used fill; otherwise the empty end.
                let (from, to) = if show_used {
                    ((fill - refill).max(0.0) * width, fill * width)
                } else {
                    ((1.0 - refill) * width, width)
                };
                shape = hatch(shape, (from, to), height, stripes);
            }
            if let Some(tick) = tick {
                let at = (width * tick).clamp(3.0, (width - 3.0).max(3.0));
                shape = shape.rounded_rect([at - 1.0, 2.0, 2.0, height - 4.0], 1.0, ink);
            }
            shape
        })
        .on_press(bind.send(UsageAction::Segment(Some(at.clone()))));
    if wide {
        if others {
            segment = segment.child(account_name(&member.account, palette)).child(
                text(format!("{shown}%"))
                    .font(palette.ui(TextStyle::new(12.0, 600.0).lh(16.0)))
                    .color(palette.foreground),
            );
        }
        segment = segment.child(el().grow(1.0).h(1.0)).children(refill_chip(
            &member.account,
            &member.window,
            now_ms,
            palette,
        ));
    } else {
        segment = segment.justify_center().child(
            text((at.member + 1).to_string())
                .font(palette.ui(MICRO))
                .color(fade(palette.foreground, 0.8)),
        );
    }
    segment
}

/// The refill stripes (`repeating-linear-gradient(135deg, …)` on a 7-point tile): one-point
/// diagonals between `from` and `to`, clipped to that span.
fn hatch(mut shape: Shape, (from, to): (f32, f32), height: f32, ink: Color) -> Shape {
    if to <= from || height <= 0.0 {
        return shape;
    }
    let mut x = from - height;
    while x < to {
        // The diagonal runs from (x, height) to (x + height, 0); keep the part inside the span.
        let enter = ((from - x) / height).clamp(0.0, 1.0);
        let leave = ((to - x) / height).clamp(0.0, 1.0);
        if leave > enter {
            shape = shape.line(
                [x + enter * height, height * (1.0 - enter)],
                [x + leave * height, height * (1.0 - leave)],
                1.0,
                LineCap::Butt,
                ink,
            );
        }
        x += 7.0;
    }
    shape
}

/// `LegendRow`: under a narrow bar, each segment's number, account, percentage, refill and
/// credits, pressing open the same detail as the segment.
fn legend_row(cx: LimitsCx<'_>, at: &SegmentAt, member: &LimitPoolMember, color: Color) -> El {
    let LimitsCx {
        model,
        now_ms,
        bind,
        palette,
        ..
    } = cx;
    let shown = shown_percent(remaining(member.window.used_percent), cx.show_used);
    let credits = credits_of(&member.account);
    let mut tail = row().gap(6.0).center_y().children(
        resets_in(member.window.resets_at, now_ms, ResetWords::Refill)
            .map(|refill| text(refill).font(palette.ui(TINY)).color(palette.muted)),
    );
    if credits > 0 {
        tail = tail.child(
            row()
                .gap(2.0)
                .center_y()
                .child(glyph(&TICKET, 12.0, palette.foreground))
                .child(
                    text(credits.to_string())
                        .font(palette.ui(TextStyle::new(11.0, 600.0).lh(16.0)))
                        .color(palette.foreground),
                ),
        );
    }
    let number = row()
        .size(16.0, 16.0)
        .center()
        .radius(metrics::RADIUS_SM)
        .fill(color.alpha(0.35))
        .child(
            text((at.member + 1).to_string())
                .font(palette.ui(MICRO))
                .color(fade(palette.foreground, 0.8)),
        );
    let item = row()
        .key(format!("{}/legend", at.key()))
        .role("button")
        .label(segment_words(
            &member.account,
            &member.window,
            now_ms,
            cx.show_used,
        ))
        .w_full()
        .min_h(28.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::RADIUS_SM)
        .cursor(Cursor::Pointer)
        .child(number)
        .child(account_name(&member.account, palette))
        .children(
            model
                .source(&member.account)
                .map(|source| source_badge(source, palette)),
        )
        .child(
            text(format!("{shown}%"))
                .font(palette.ui(TextStyle::new(12.0, 600.0).lh(16.0)))
                .color(palette.foreground),
        )
        .child(el().grow(1.0).h(1.0))
        .child(tail)
        .on_press(bind.send(UsageAction::Segment(Some(at.clone()))));
    motion::hover_surface(item, palette.accent)
}

/// A hub account's source (`Via`): the hub's host when it is off this machine, else its name.
fn source_badge(source: &UsageLimitSourceSnapshot, palette: &Palette) -> El {
    let words = source
        .endpoint
        .as_deref()
        .and_then(remote_host)
        .unwrap_or_else(|| source.label.clone());
    badge(None, &words, Badge::Outline, palette).help(source.label.clone())
}

/// The next refill of a pool several accounts share (`nextRefill`): when the earliest member
/// resets and how much of the pool that restores.
fn next_refill(window: &LimitPoolWindow, now_ms: i64) -> Option<(i64, u32)> {
    let count = u32::try_from(window.members.len())
        .ok()
        .filter(|count| *count > 1)?;
    window
        .members
        .iter()
        .filter_map(|member| {
            let at = member.window.resets_at.filter(|at| *at > now_ms)?;
            let restores = whole_percent(member.refill_percent / f64::from(count));
            (restores > 0).then_some((at, restores))
        })
        .min_by_key(|(at, _)| *at)
}

/// `PoolWindowCard`: the window's name, what the pool has left (or used) and its pace, the next
/// refill when several accounts share it, then the pooled bar and, when narrow, its legend.
fn pool_window_card(
    cx: LimitsCx<'_>,
    pool: &LimitPool,
    index: usize,
    window: &LimitPoolWindow,
) -> El {
    let LimitsCx {
        now_ms,
        wide,
        palette,
        ..
    } = cx;
    let key = format!("usage/limits/{}/window/{index}", pool.driver);
    let color = provider_color(&pool.driver, palette);
    let shown = shown_percent(window.remaining_percent, cx.show_used);
    let pace = pool_pace(window, now_ms);
    let count = window.members.len();
    let stats = col()
        .w(176.0)
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(window.label.clone())
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground)
                .truncate(),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    text(format!("{shown}%"))
                        .key(format!("{key}/left"))
                        .font(palette.ui(LEFT))
                        .color(palette.foreground),
                )
                .child(
                    text(if cx.show_used { "used" } else { "left" })
                        .font(palette.ui(type_::BODY))
                        .color(palette.muted),
                )
                .children(
                    pace.map(|(pace, _)| pace_mark(format!("{key}/pace-mark"), pace, palette)),
                ),
        )
        .children(next_refill(window, now_ms).map(|(at, restores)| {
            text(format!("↻ +{restores}% in {}", duration(at - now_ms)))
                .key(format!("{key}/refill"))
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
        }));
    let segments = window.members.iter().enumerate().map(|(member, entry)| {
        let at = SegmentAt {
            driver: pool.driver.clone(),
            window: index,
            member,
        };
        segment_bar(cx, &at, entry, count > 1, color)
    });
    let mut bar = col()
        .key(format!("{key}/pool"))
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(
            row()
                .key(format!("{key}/bar"))
                .role("group")
                .label(format!("{} accounts", window.label))
                .w_full()
                .gap(4.0)
                .children(segments),
        );
    if !wide {
        bar = bar.children(window.members.iter().enumerate().map(|(member, entry)| {
            let at = SegmentAt {
                driver: pool.driver.clone(),
                window: index,
                member,
            };
            legend_row(cx, &at, entry, color)
        }));
    }
    row()
        .key(key)
        .w_full()
        .padding(16.0)
        .gap(24.0)
        .center_y()
        .radius(metrics::RADIUS_LG)
        .border(1.0, palette.hairline(0.6))
        .child(stats)
        .child(bar)
}

/// The info button beside a provider that has bars and an external dashboard too
/// (`ExternalUsageInfo`).
fn link_info(cx: LimitsCx<'_>, key: &str, link: &UsageLink) -> El {
    let LimitsCx {
        view,
        bind,
        palette,
        ..
    } = cx;
    let open = view.link.as_deref() == Some(link.url.as_str());
    icon_button(key, &link.label, &icons::INFO, palette)
        .has_popup(HasPopup::Dialog)
        .expanded(open)
        .help(link.label.clone())
        .on_press(bind.send(UsageAction::Link(if open {
            None
        } else {
            Some(link.url.clone())
        })))
}

/// `ExternalUsageMessage`: why the provider sends you to its dashboard.
fn link_message(link: &UsageLink) -> Option<String> {
    if link.url == CHATGPT_USAGE_URL {
        Some(
            "R3 cannot show limits for ChatGPT connections. View your usage in ChatGPT, or use a \
             Codex CLI subscription login to see limits here."
                .to_owned(),
        )
    } else {
        link.message.clone()
    }
}

/// `ManageUsageButton`: opens the dashboard in the browser.
fn manage_usage(key: &str, url: &str, palette: &Palette) -> El {
    button(key, "Manage usage", ButtonLook::Ghost, palette)
        .child(glyph(&icons::EXTERNAL_LINK, 14.0, palette.muted))
        .on_press_tx(open_link::<App>(url.to_owned()))
}

/// `PoolSection`: the driver's mark and name with its dashboards' info buttons, then a card per
/// pooled window.
fn pool_section(cx: LimitsCx<'_>, pool: &LimitPool) -> El {
    let LimitsCx { model, palette, .. } = cx;
    let key = format!("usage/limits/{}", pool.driver);
    let name = driver_name(&pool.driver);
    let links = model
        .links
        .iter()
        .enumerate()
        .filter(|(_, link)| link.driver == pool.driver)
        .map(|(index, link)| link_info(cx, &format!("{key}/link/{index}"), link));
    let heading = row()
        .key(format!("{key}/header"))
        .w_full()
        .gap(4.0)
        .center_y()
        .child(
            row()
                .gap(8.0)
                .center_y()
                .min_w(0.0)
                .shrink()
                .child(instance_mark(&pool.driver, &name, None, 20.0, palette))
                .child(
                    text(name.clone())
                        .role("heading")
                        .font(palette.ui(type_::BODY_MEDIUM))
                        .color(palette.foreground)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                ),
        )
        .children(links);
    col().key(key).w_full().gap(12.0).child(heading).children(
        pool.windows
            .iter()
            .enumerate()
            .map(|(index, window)| pool_window_card(cx, pool, index, window)),
    )
}

/// One HTTP quota source (`quotaSources`): each account's windows with what is left (or used)
/// and when they reset.
fn quota_section(source: &HttpQuotaSource, show_used: bool, now_ms: i64, palette: &Palette) -> El {
    let key = format!("usage/limits/http/{}", source.key);
    let accounts = source.accounts.iter().map(|account| {
        let account_key = format!("{key}/{}", account.id);
        col()
            .key(account_key.clone())
            .w_full()
            .gap(4.0)
            .child(
                text(account.label.clone())
                    .font(palette.ui(type_::BODY_MEDIUM))
                    .color(palette.foreground)
                    .truncate(),
            )
            .children(account.windows.iter().map(|window| {
                let left = remaining(window.used_percent);
                let figure = if show_used {
                    format!("{}% used", shown_percent(left, true))
                } else {
                    format!("{left}% left")
                };
                let figure = match resets_in(window.resets_at, now_ms, ResetWords::Full) {
                    Some(reset) => format!("{figure} · {reset}"),
                    None => figure,
                };
                row()
                    .key(format!("{account_key}/{}", window.id))
                    .w_full()
                    .gap(12.0)
                    .center_y()
                    .child(
                        text(window.label.clone())
                            .font(palette.ui(type_::BODY))
                            .color(palette.muted)
                            .truncate()
                            .min_w(0.0)
                            .shrink(),
                    )
                    .child(el().grow(1.0).h(1.0))
                    .child(
                        text(figure)
                            .key(format!("{account_key}/{}/figure", window.id))
                            .font(palette.ui(type_::BODY))
                            .color(palette.muted),
                    )
            }))
    });
    col()
        .key(key.clone())
        .role("region")
        .label(source.label.clone())
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .radius(metrics::RADIUS_XL)
        .border(1.0, palette.border)
        .child(
            text(source.label.clone())
                .role("heading")
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground),
        )
        .children(
            source
                .endpoint
                .as_deref()
                .and_then(remote_host)
                .map(|host| {
                    text(host)
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted)
                        .truncate()
                }),
        )
        .children(accounts)
}

/// A dashboard no provider section shows (`unplacedLinks`): its name, the accounts it covers,
/// why, and `Manage usage`.
fn link_section(index: usize, link: &UsageLink, palette: &Palette) -> El {
    let key = format!("usage/limits/links/{index}");
    let words = col()
        .min_w(0.0)
        .grow(1.0)
        .shrink()
        .gap(4.0)
        .child(
            text(link.label.clone())
                .role("heading")
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground),
        )
        .child(
            text(link.accounts.join(", "))
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .wrap(),
        )
        .children(link_message(link).map(|message| {
            text(message)
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .max_w(576.0)
                .wrap()
        }));
    row()
        .key(key.clone())
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .center_y()
        .radius(metrics::RADIUS_XL)
        .border(1.0, palette.border)
        .children(
            (link.url == CHATGPT_USAGE_URL)
                .then(|| provider_glyph("chatgpt", 20.0, palette.foreground)),
        )
        .child(words)
        .child(manage_usage(&format!("{key}/manage"), &link.url, palette))
}

/// One agent of the usage access question: its mark, name and what access reads, and its
/// switch.
fn access_row(cx: LimitsCx<'_>, prompt: &AccessPrompt) -> El {
    let LimitsCx {
        view,
        bind,
        palette,
        ..
    } = cx;
    let allowed = !view.access_declined.contains(&prompt.instance_id);
    row()
        .key(format!("usage/limits/access/{}", prompt.instance_id))
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .child(instance_mark(
            &prompt.driver,
            &prompt.label,
            None,
            20.0,
            palette,
        ))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(prompt.label.clone())
                        .font(palette.ui(type_::BODY_MEDIUM))
                        .color(palette.foreground)
                        .truncate(),
                )
                .child(
                    text(usage_access_reads(&prompt.driver))
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted)
                        .wrap(),
                ),
        )
        .child(
            toggle_switch(
                &format!("usage/limits/access/{}/switch", prompt.instance_id),
                &prompt.label,
                allowed,
                palette,
            )
            .cursor(Cursor::Pointer)
            .on_press(bind.send(UsageAction::AccessToggle(prompt.instance_id.clone()))),
        )
}

/// `UsageAccessQuestion`, inline: the agents that wait on usage access, each with a switch, and
/// `Don't allow` / `Allow`, saved to each agent's instance.
fn access_card(cx: LimitsCx<'_>, prompts: &[AccessPrompt]) -> El {
    let LimitsCx {
        view,
        bind,
        palette,
        ..
    } = cx;
    let rows = prompts.iter().map(|prompt| access_row(cx, prompt));
    let none_allowed = prompts
        .iter()
        .all(|prompt| view.access_declined.contains(&prompt.instance_id));
    col()
        .key("usage/limits/access")
        .role("region")
        .label("Show agent usage?")
        .w_full()
        .padding(16.0)
        .gap(16.0)
        .radius(metrics::RADIUS_XL)
        .border(1.0, palette.border)
        .child(
            col()
                .gap(4.0)
                .child(
                    text("Show agent usage?")
                        .role("heading")
                        .font(palette.ui(TextStyle::new(16.0, 600.0).lh(22.0)))
                        .color(palette.foreground),
                )
                .child(
                    text(
                        "R3 reads these from each agent, system-wide. Pick which agents to allow.",
                    )
                    .font(palette.ui(type_::BODY))
                    .color(palette.muted)
                    .wrap(),
                ),
        )
        .child(
            col()
                .key("usage/limits/access/agents")
                .w_full()
                .radius(metrics::RADIUS_LG)
                .border(1.0, palette.border)
                .children(rows),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    button(
                        "usage/limits/access/deny",
                        "Don't allow",
                        ButtonLook::Outline,
                        palette,
                    )
                    .cursor(Cursor::Pointer)
                    .on_press(bind.send(UsageAction::AnswerAccess(false))),
                )
                .child(parts::when_enabled(
                    button(
                        "usage/limits/access/allow",
                        "Allow",
                        ButtonLook::Primary,
                        palette,
                    ),
                    !none_allowed,
                    bind.send(UsageAction::AnswerAccess(true)),
                )),
        )
}

/// `LimitNotices`: why some providers or hubs draw no bars, one line each.
fn notices_banner(notices: &[LimitNotice], palette: &Palette) -> El {
    row()
        .key("usage/limits/notices")
        .role("alert")
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(metrics::RADIUS_LG)
        .fill(palette.warning_surface)
        .border(1.0, palette.warning.alpha(0.32))
        .child(glyph(&icons::TRIANGLE_ALERT, 16.0, palette.warning))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .children(notices.iter().map(|notice| {
                    text(notice.words.clone())
                        .key(notice.key.clone())
                        .font(palette.ui(type_::BODY_MEDIUM))
                        .color(palette.foreground)
                        .wrap()
                })),
        )
}

/// A detail row: its muted label in a 72-point column, then `value`.
fn detail_line(label: &str, value: El, palette: &Palette) -> El {
    row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            text(label.to_owned())
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .w(72.0),
        )
        .child(value.min_w(0.0).shrink())
}

/// A detail row's words.
fn detail_words(words: String, palette: &Palette) -> El {
    text(words)
        .font(palette.ui(type_::SMALL))
        .color(palette.foreground)
        .wrap()
}

/// A detail section under a hairline (`border-t border-border/60 pt-2.5`).
fn detail_section(key: &str, palette: &Palette) -> El {
    col()
        .key(format!("usage/limits/pooled/detail/{key}"))
        .w_full()
        .gap(4.0)
        .pt(10.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.hairline(0.6))
}

/// The detail's account: its avatar and name, and its email, hidden until pressed
/// (`RedactedSensitiveText`).
fn segment_identity(cx: LimitsCx<'_>, account: &LimitAccount) -> El {
    let LimitsCx {
        view,
        bind,
        palette,
        ..
    } = cx;
    let name = account
        .display_name
        .clone()
        .unwrap_or_else(|| driver_name(&account.driver));
    let identity = col().w_full().gap(2.0).child(
        row()
            .gap(8.0)
            .center_y()
            .children(account_avatar(account, palette))
            .child(
                text(name)
                    .font(palette.ui(type_::BODY_MEDIUM))
                    .color(palette.foreground)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            ),
    );
    let Some(email) = &account.email else {
        return identity;
    };
    let shown = if view.reveal_email {
        email.clone()
    } else {
        redacted(email)
    };
    identity.child(
        text(shown)
            .key("usage/limits/pooled/detail/email")
            .role("button")
            .label("Toggle account email visibility".to_owned())
            .help(if view.reveal_email {
                "Click to hide email"
            } else {
                "Click to reveal email"
            })
            .font(palette.ui(TINY))
            .color(palette.muted)
            .cursor(Cursor::Pointer)
            .on_press(bind.send(UsageAction::RevealEmail)),
    )
}

/// The detail's figures: what is left (or used), when it resets, the even pace and what the
/// member's reset restores to a shared pool.
fn segment_figures(cx: LimitsCx<'_>, window: &LimitPoolWindow, member: &LimitPoolMember) -> El {
    let LimitsCx {
        now_ms,
        hour12,
        show_used,
        palette,
        ..
    } = cx;
    let left = remaining(member.window.used_percent);
    let mut figures = detail_section("figures", palette).child(detail_line(
        if show_used { "Used" } else { "Left" },
        detail_words(format!("{}%", shown_percent(left, show_used)), palette),
        palette,
    ));
    if let Some(at_ms) = member.window.resets_at {
        let label = upcoming_label(at_ms, now_ms, hour12, None);
        let words = match resets_in(Some(at_ms), now_ms, ResetWords::In) {
            Some(countdown) => format!("{label} · {countdown}"),
            None => label,
        };
        figures = figures.child(detail_line("Resets", detail_words(words, palette), palette));
    }
    if let Some(passed) = elapsed_permille(
        member.window.resets_at,
        member.window.window_duration_mins,
        now_ms,
    ) {
        let even = clock_left(passed);
        let words = if show_used {
            format!("{}% used by now", shown_percent(even, true))
        } else {
            format!("{even}% left by now")
        };
        figures = figures.child(detail_line(
            "Even pace",
            detail_words(words, palette),
            palette,
        ));
    }
    let count = window.members.len();
    if count > 1 && member.window.resets_at.is_some_and(|at| at > now_ms) {
        let share = member.refill_percent / f64::from(u32::try_from(count).unwrap_or(u32::MAX));
        let restores = whole_percent(share);
        if restores > 0 {
            figures = figures.child(detail_line(
                "Restores",
                detail_words(format!("+{restores}% of pool"), palette),
                palette,
            ));
        }
    }
    figures
}

/// The detail's reset credits (`resetCreditChoices`), when the account banks any.
fn segment_credits(cx: LimitsCx<'_>, account: &LimitAccount) -> Option<El> {
    let LimitsCx {
        now_ms, palette, ..
    } = cx;
    let credits = account
        .limits
        .reset_credits
        .as_ref()
        .filter(|credits| credits.available_count > 0)?;
    let choices = credit_choices(credits, account, now_ms);
    Some(
        detail_section("credits", palette).children(choices.into_iter().enumerate().map(
            |(index, summary)| {
                row()
                    .key(format!("usage/limits/pooled/detail/credit/{index}"))
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(glyph(&TICKET, 12.0, palette.muted))
                    .child(
                        text(summary)
                            .font(palette.ui(type_::SMALL))
                            .color(palette.muted)
                            .wrap()
                            .min_w(0.0)
                            .shrink(),
                    )
            },
        )),
    )
}

/// The open segment's detail (`SegmentPopover`): the account, its email (hidden until
/// pressed), plan and source, what is left and when it resets, the even pace, what a reset
/// restores, and the reset credits it banks.
fn segment_popover(cx: LimitsCx<'_>, at: &SegmentAt) -> Option<El> {
    let LimitsCx {
        model,
        now_ms,
        show_used,
        bind,
        palette,
        ..
    } = cx;
    let pool = model.pools.iter().find(|pool| pool.driver == at.driver)?;
    let window = pool.windows.get(at.window)?;
    let member = window.members.get(at.member)?;
    let account = &member.account;
    let source = model.source(account);
    let mut about = detail_section("account", palette);
    if let Some(plan) = &account.plan {
        let plan = badge(
            Some("usage/limits/pooled/detail/plan".to_owned()),
            plan,
            Badge::Outline,
            palette,
        );
        about = about.child(detail_line("Plan", plan, palette));
    }
    if let Some(source) = source {
        about = about.child(detail_line("Via", source_badge(source, palette), palette));
    }
    let panel = col()
        .key("usage/limits/pooled/detail")
        .role("dialog")
        .label(segment_words(account, &member.window, now_ms, show_used))
        .w(288.0)
        .padding(12.0)
        .gap(10.0)
        .child(segment_identity(cx, account))
        .children((account.plan.is_some() || source.is_some()).then_some(about))
        .child(segment_figures(cx, window, member))
        .children(segment_credits(cx, account));
    Some(motion::cut(
        palette
            .popover(panel)
            .anchored_fit(at.key(), Side::Top, Align::Start, 6.0)
            .modal(true, bind.send(UsageAction::Segment(None)))
            .raise(),
    ))
}

/// `resetCreditChoices`: each credit option the instance offers, or the banked count and when
/// the next expires.
fn credit_choices(credits: &ResetCredits, account: &LimitAccount, now_ms: i64) -> Vec<String> {
    let expires = |at: Option<i64>| at.map(|at| duration(at - now_ms));
    let by_instance = matches!(
        account.redeem,
        Some(ConsumeResetCreditInput::Instance { .. })
    );
    if by_instance && !credits.options.is_empty() {
        return credits
            .options
            .iter()
            .map(|option| match expires(option.expires_at_ms) {
                Some(expires) => format!(
                    "{} · {} left · expires in {expires}",
                    option.label, option.available_count
                ),
                None => format!("{} · {} left", option.label, option.available_count),
            })
            .collect();
    }
    let count = credits.available_count;
    vec![match expires(credits.next_expires_at) {
        _ if count == 0 => "No reset credits banked".to_owned(),
        Some(expires) => format!("{count} banked · expires in {expires}"),
        None => format!("{count} banked"),
    }]
}

/// The external dashboard's info popover (`ExternalUsageInfo`'s popup): why, the accounts it
/// covers and `Manage usage`.
fn link_popover(cx: LimitsCx<'_>) -> Option<El> {
    let LimitsCx {
        view,
        model,
        bind,
        palette,
        ..
    } = cx;
    let url = view.link.as_deref()?;
    let (index, link) = model
        .links
        .iter()
        .enumerate()
        .find(|(_, link)| link.url == url)?;
    let anchor = format!("usage/limits/{}/link/{index}", link.driver);
    let panel = col()
        .key("usage/limits/link")
        .role("dialog")
        .label(link.label.clone())
        .w(320.0)
        .padding(10.0)
        .gap(6.0)
        .children(link_message(link).map(|message| {
            text(message)
                .font(palette.ui(type_::SMALL))
                .color(palette.foreground)
                .wrap()
        }))
        .child(
            text(link.accounts.join(", "))
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .wrap(),
        )
        .child(manage_usage("usage/limits/link/manage", &link.url, palette));
    Some(motion::cut(
        palette
            .popover(panel)
            .anchored_fit(anchor, Side::Bottom, Align::Start, 4.0)
            .modal(true, bind.send(UsageAction::Link(None)))
            .raise(),
    ))
}

/// The Limits metric (`UsageLimitsPooled`): the usage access question, each driver's pooled
/// windows, the HTTP quota sources, the dashboards no section shows, and the notices.
fn limits_view(cx: LimitsCx<'_>) -> El {
    let LimitsCx {
        view,
        model,
        now_ms,
        palette,
        ..
    } = cx;
    let body = col().key("usage/limits/pooled").w_full().gap(32.0);
    if model.is_empty() {
        if view.report.is_none() {
            return body.child(placeholder(view, "Loading limits…", palette));
        }
        return body.child(
            text("No provider on the selected environments reports subscription limits.")
                .key("usage/limits/empty")
                .font(palette.ui(type_::BODY))
                .color(palette.muted)
                .wrap(),
        );
    }
    let prompts: Vec<AccessPrompt> = model
        .access
        .iter()
        .filter(|prompt| !view.access_sent.contains(&prompt.instance_id))
        .cloned()
        .collect();
    let unplaced = model
        .links
        .iter()
        .enumerate()
        .filter(|(_, link)| !model.pools.iter().any(|pool| pool.driver == link.driver));
    body.children((!prompts.is_empty()).then(|| access_card(cx, &prompts)))
        .children(model.pools.iter().map(|pool| pool_section(cx, pool)))
        .children(
            model
                .quota_sources
                .iter()
                .map(|source| quota_section(source, cx.show_used, now_ms, palette)),
        )
        .children(unplaced.map(|(index, link)| link_section(index, link, palette)))
        .children((!model.notices.is_empty()).then(|| notices_banner(&model.notices, palette)))
}

/// What stands in for a report that has not arrived.
fn placeholder(view: &UsageView, loading: &str, palette: &Palette) -> El {
    if view.unsupported {
        return empty_state(
            "usage/unsupported",
            &icons::CHART,
            "Usage unavailable",
            "Update your server to see usage.",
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
    .font(palette.ui(type_::BODY))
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
                .font(palette.ui(type_::BODY))
                .color(palette.foreground)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(
            text(sessions(usage.sessions))
                .font(palette.ui(TINY))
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
                    .font(palette.ui(type_::BODY_MEDIUM))
                    .color(palette.foreground),
            ),
        )
        .child(
            text(detail)
                .font(palette.ui(type_::SMALL))
                .color(palette.muted),
        )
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
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted),
                )
                .child(
                    text(format(*value))
                        .font(palette.ui(type_::SMALL))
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
                    .font(palette.ui(type_::BODY_MEDIUM))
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
            .font(palette.ui(FIGURE))
            .color(palette.foreground),
        )
        .child(
            text(if metric == UsageMetric::Cost {
                format!("{} · API estimate", sessions(totals.sessions))
            } else {
                sessions(totals.sessions)
            })
            .font(palette.ui(type_::SMALL))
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
                .font(palette.ui(type_::BODY_MEDIUM))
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
                                .font(palette.ui(type_::SMALL))
                                .color(palette.muted)
                                .truncate(),
                        )
                        .child(
                            text(value)
                                .key(format!("usage/totals/{key}/value"))
                                .font(palette.ui(TOTAL))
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
                    .font(palette.ui(type_::SMALL))
                    .color(palette.foreground),
            )
    };
    let mut tip = col()
        .key("usage/chart/tooltip")
        .role("tooltip")
        .min_w(144.0)
        .px(10.0)
        .py(8.0)
        .child(
            text(label)
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .mb(4.0),
        );
    for (kind, value) in data.providers.iter().zip(&column) {
        tip = tip.child(line(
            row()
                .gap(6.0)
                .center_y()
                .child(provider_glyph(kind, 12.0, palette.muted))
                .child(
                    text(provider_name(kind))
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted),
                ),
            *value,
            format!("usage/chart/tooltip/{kind}"),
        ));
    }
    tip = tip.child(
        line(
            text("Total")
                .font(palette.ui(type_::SMALL))
                .color(palette.muted),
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
            .font(palette.ui(AXIS))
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
        .font(palette.ui(AXIS))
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
            .font(palette.ui(type_::SMALL))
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
        .font(palette.ui(CELL))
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
                    .font(palette.ui(CELL))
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
        text("Unpriced").font(palette.ui(CELL)).color(palette.muted)
    } else {
        text(dollars(model.cost_usd))
            .font(palette.ui(CELL))
            .color(palette.foreground)
    };
    let share = model_share(model, totals, metric).map_or_else(String::new, percent);
    table_row(key.clone(), 24.0, palette)
        .min_h(44.0)
        .py(10.0)
        .child(cell(
            text((index + 1).to_string())
                .font(palette.ui(type_::SMALL))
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
            text(share).font(palette.ui(CELL)).color(palette.muted),
            Some(56.0),
            Align::End,
        ))
        .child(cell(
            text(compact(model.tokens))
                .key(format!("{key}/tokens"))
                .font(palette.ui(CELL))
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
    let bind = usage_bind();
    table.children(models.into_iter().enumerate().map(|(index, model)| {
        model_row(index, model, totals, metric, peak, palette)
            .role("button")
            .label(format!("{} details", model.model))
            .cursor(Cursor::Pointer)
            .on_press(bind.send(UsageAction::Model(Some((
                model.provider.clone(),
                model.model.clone(),
            )))))
    }))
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
            text(label).font(palette.ui(CELL)).color(palette.foreground),
            None,
            Align::Start,
        ));
    providers
        .iter()
        .fold(line, |line, kind| {
            let cost = period.of(kind).map_or(0.0, |share| share.cost_usd);
            line.child(cell(
                text(dollars(cost))
                    .font(palette.ui(CELL))
                    .color(palette.muted),
                Some(96.0),
                Align::End,
            ))
        })
        .child(cell(
            text(dollars(period.cost_usd))
                .font(palette.ui(CELL))
                .color(palette.foreground),
            Some(88.0),
            Align::End,
        ))
        .child(cell(
            text(compact(period.tokens))
                .font(palette.ui(CELL))
                .color(palette.muted),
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
                        .font(palette.ui(type_::BODY_MEDIUM))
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
        1 => "1 provider needs usage access before R3 reads its transcripts.".to_owned(),
        count => {
            format!("{count} providers need usage access before R3 reads their transcripts.")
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
                .font(palette.ui(type_::BODY_MEDIUM))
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
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
        }))
}

/// Why nothing shows when the connected environment is not picked (`Select an environment…`),
/// or `None` when it is.
fn environment_gate(
    view: &UsageView,
    environments: &[UsageEnvironment],
    palette: &Palette,
) -> Option<El> {
    let connected = environments
        .iter()
        .find(|environment| environment.connected)?;
    if view.shows(&connected.key) {
        return None;
    }
    let subject = if view.metric == UsageMetric::Limits {
        "limits"
    } else {
        "usage"
    };
    let picked: Vec<&UsageEnvironment> = environments
        .iter()
        .filter(|environment| view.shows(&environment.key))
        .collect();
    let words = match picked.as_slice() {
        [] => format!("Select an environment to see {subject}."),
        [only] => format!("Connect to {} to see its {subject}.", only.label),
        _ => format!("Connect to one of the selected environments to see its {subject}."),
    };
    Some(
        text(words)
            .key("usage/limits/environment/empty")
            .font(palette.ui(type_::BODY))
            .color(palette.muted)
            .wrap(),
    )
}

/// The view, filling its parent: the Limits metric, or the period's overview; `wide` lays the
/// overview out in columns.
fn render(cx: LimitsCx<'_>, environments: &[UsageEnvironment]) -> El {
    let LimitsCx {
        view,
        wide,
        hour12,
        palette,
        ..
    } = cx;
    let mut content = Vec::new();
    if let Some(gate) = environment_gate(view, environments, palette) {
        content.push(gate);
        return page("usage", "Usage", content, palette);
    }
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
        content.push(limits_view(cx));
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
                    .font(palette.ui(type_::BODY))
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
/// the metric track, for Limits whether bars count what is left or used, then Refresh.
fn controls(cx: LimitsCx<'_>) -> El {
    let LimitsCx {
        view,
        show_used,
        bind,
        palette,
        ..
    } = cx;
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
    controls = controls.child(metrics);
    if view.metric == UsageMetric::Limits {
        let mut shown = segment_track("usage/limits/show", "Show usage as", palette);
        for (used, slug, label, help) in [
            (false, "left", "Left", "Show remaining"),
            (true, "used", "Used", "Show used"),
        ] {
            shown = shown.child(
                segment(
                    format!("usage/limits/show/{slug}"),
                    label,
                    show_used == used,
                    palette,
                )
                .help(help.to_owned())
                .on_press(bind.send(UsageAction::ShowUsed(used))),
            );
        }
        controls = controls.child(shown);
    }
    let label = if view.metric == UsageMetric::Limits {
        "Refresh limits"
    } else {
        "Refresh usage"
    };
    let refresh =
        icon_button("usage/refresh", label, &icons::REFRESH, palette).help(label.to_owned());
    controls.child(parts::when_enabled(
        refresh,
        !view.loading(),
        bind.send(UsageAction::Refresh),
    ))
}

/// The modal's header (`UsagePage`'s `min-h-12` bar): the `Usage / environments` breadcrumb, the
/// controls, then its close button.
fn header(cx: LimitsCx<'_>, environments: &[UsageEnvironment]) -> El {
    let LimitsCx {
        view,
        bind,
        palette,
        ..
    } = cx;
    let crumbs = row()
        .key("usage/modal/crumbs")
        .grow(1.0)
        .min_w(0.0)
        .shrink()
        .gap(4.0)
        .center_y()
        .child(
            text("Usage")
                .role("heading")
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground),
        )
        .child(
            text("/")
                .a11y_hidden()
                .font(palette.ui(type_::BODY))
                .color(palette.muted),
        )
        .child(environment_trigger(view, environments, bind, palette));
    row()
        .key("usage/modal/header")
        .w_full()
        .h(48.0)
        .pl(20.0)
        .pr(8.0)
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(crumbs)
        .child(controls(cx).mr(8.0))
        .child(
            icon_button("usage/modal/close", "Close usage", &icons::X, palette)
                .cursor(Cursor::Pointer)
                .on_press(App::close_overlay),
        )
}

/// A dialog over the Usage modal (`DialogPopup`): its scrim, and the panel `width` points wide
/// at most, centred, closing through `close`.
fn usage_dialog(
    key: &str,
    panel: El,
    width: f32,
    window: (f32, f32),
    close: impl Fn(&mut App) + 'static,
    palette: &Palette,
) -> [El; 2] {
    let panel = palette
        .dialog(
            panel
                .key(key.to_owned())
                .role("dialog")
                .w_full()
                .max_w(width)
                .max_h((window.1 - 32.0).max(0.0))
                .clip_rounded(metrics::RADIUS_DIALOG),
        )
        .modal(true, close);
    [
        motion::dialog_backdrop(palette.backdrop(&format!("{key}/scrim"))),
        motion::dialog_surface(
            col()
                .key(format!("{key}/layer"))
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .padding(16.0)
                .child(panel),
        ),
    ]
}

/// A dialog's title row: the title (after `lead`), the words under it, and the close button.
fn dialog_header(
    key: &str,
    lead: Option<El>,
    title: &str,
    description: &str,
    close: impl Fn(&mut App) + 'static,
    palette: &Palette,
) -> El {
    row()
        .key(format!("{key}/header"))
        .w_full()
        .px(24.0)
        .pt(24.0)
        .pb(12.0)
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .child(
                    row().gap(8.0).center_y().min_w(0.0).children(lead).child(
                        text(title.to_owned())
                            .key(format!("{key}/title"))
                            .role("heading")
                            .font(palette.ui(TextStyle::new(18.0, 600.0).lh(24.0)))
                            .color(palette.foreground)
                            .truncate()
                            .min_w(0.0)
                            .shrink(),
                    ),
                )
                .children((!description.is_empty()).then(|| {
                    text(description.to_owned())
                        .font(palette.ui(type_::BODY))
                        .color(palette.muted)
                        .wrap()
                })),
        )
        .child(
            icon_button(&format!("{key}/close"), "Close", &icons::X, palette)
                .cursor(Cursor::Pointer)
                .on_press(close),
        )
}

/// A `u64` count as a float, without a lossy cast.
fn count_f64(count: u64) -> f64 {
    let high = u32::try_from(count >> 32).unwrap_or(u32::MAX);
    let low = u32::try_from(count & 0xffff_ffff).unwrap_or(0);
    f64::from(high) * 4_294_967_296.0 + f64::from(low)
}

/// `costPerMillionTokens`: what a million of the model's tokens cost, when it is priced.
fn per_million(model: &ModelUsage) -> Option<f64> {
    (!model.cost_unknown() && model.tokens > 0)
        .then(|| model.cost_usd / count_f64(model.tokens) * 1_000_000.0)
}

/// `UsageModelDialog`: the model's cost, tokens and cost per million tokens, and when some of its
/// records have no known price, `Set price`.
fn model_dialog(cx: LimitsCx<'_>, window: (f32, f32)) -> Vec<El> {
    let LimitsCx {
        view,
        bind,
        palette,
        ..
    } = cx;
    let Some((provider, name)) = view.model.as_ref() else {
        return Vec::new();
    };
    let Some(totals) = view
        .report
        .as_ref()
        .and_then(|report| match &report.totals {
            Fetched::Ready(totals) => Some(totals),
            _ => None,
        })
    else {
        return Vec::new();
    };
    let Some(model) = totals
        .models
        .iter()
        .find(|model| &model.provider == provider && &model.model == name)
    else {
        return Vec::new();
    };
    let description = if model.cost_unknown() || totals.cost_usd <= 0.0 {
        provider_name(&model.provider)
    } else {
        format!(
            "{} · {} of cost",
            provider_name(&model.provider),
            percent(model.cost_usd / totals.cost_usd)
        )
    };
    let panel = col()
        .label(model.model.clone())
        .child(dialog_header(
            "usage/model",
            Some(provider_glyph(&model.provider, 20.0, palette.foreground)),
            &model.model,
            &description,
            bind.send(UsageAction::Model(None)),
            palette,
        ))
        .child(
            col()
                .w_full()
                .px(24.0)
                .pb(24.0)
                .child(model_stats(model, palette)),
        )
        .children(model_footer(model, bind, palette));
    usage_dialog(
        "usage/model",
        panel,
        768.0,
        window,
        bind.send(UsageAction::Model(None)),
        palette,
    )
    .to_vec()
}

/// The model's figures (`stats`): its cost (or `Unpriced`), tokens and cost per million.
fn model_stats(model: &ModelUsage, palette: &Palette) -> El {
    let stats = [
        Some((
            "cost",
            "Cost",
            if model.cost_unknown() {
                "Unpriced".to_owned()
            } else {
                dollars(model.cost_usd)
            },
        )),
        Some(("tokens", "Tokens", compact(model.tokens))),
        per_million(model).map(|rate| ("per-million", "Per 1M tokens", dollars(rate))),
    ];
    el().key("usage/model/stats")
        .w_full()
        .equal_columns(3)
        .gap(24.0)
        .children(stats.into_iter().flatten().map(|(slug, label, value)| {
            col()
                .key(format!("usage/model/stats/{slug}"))
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(label)
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted),
                )
                .child(
                    text(value)
                        .key(format!("usage/model/stats/{slug}/value"))
                        .font(palette.ui(TextStyle::new(24.0, 600.0).lh(32.0)))
                        .color(palette.foreground)
                        .truncate(),
                )
        }))
}

/// How many of the model's records have no known price, and `Set price` (`DialogFooter`).
fn model_footer(
    model: &ModelUsage,
    bind: Bind<App, UsageView, UsageAction>,
    palette: &Palette,
) -> Option<El> {
    let unpriced = model.unpriced_records;
    (unpriced > 0).then(|| {
        row()
            .key("usage/model/footer")
            .w_full()
            .px(24.0)
            .pt(12.0)
            .pb(24.0)
            .gap(12.0)
            .center_y()
            .child(
                text(if unpriced == 1 {
                    "1 record has no known price".to_owned()
                } else {
                    format!("{unpriced} records have no known price")
                })
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .grow(1.0)
                .min_w(0.0)
                .shrink()
                .wrap(),
            )
            .child(
                button(
                    "usage/model/set-price",
                    "Set price",
                    ButtonLook::Primary,
                    palette,
                )
                .cursor(Cursor::Pointer)
                .on_press(bind.send(UsageAction::OpenPrices(Some(model.model.clone())))),
            )
    })
}

/// A price cell's figure: the rate, or `Input rate` for a blank cache rate; whether it is set.
fn price_figure(price: Option<&Value>, key: &str, optional: bool) -> (String, bool) {
    match price
        .and_then(|price| price.get(key))
        .and_then(Value::as_f64)
    {
        Some(rate) => (rate.to_string(), true),
        None if optional && price.is_some() => ("Input rate".to_owned(), false),
        None => ("—".to_owned(), false),
    }
}

/// Where a custom price row stands against what is saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PriceRowState {
    /// Saved, unchanged.
    Saved,
    /// Reset to automatic, until saved.
    Removed,
    /// Added or replaced, until saved.
    Added,
}

/// One custom price row: the model, what it maps to, its four rates and the reset (or undo).
fn price_row(
    index: usize,
    (model, price, alias): (&str, Option<&Value>, Option<&str>),
    state: PriceRowState,
    bind: Bind<App, UsageView, UsageAction>,
    palette: &Palette,
) -> El {
    let key = format!("usage/limits/price/row/{index}");
    let ink = if state == PriceRowState::Removed {
        fade(palette.muted, 0.6)
    } else {
        palette.foreground
    };
    let (action_label, action_icon) = match state {
        PriceRowState::Removed => (format!("Undo reset for {model}"), &icons::UNDO_2),
        PriceRowState::Added => (format!("Remove new model {model}"), &icons::X),
        PriceRowState::Saved => (
            format!("Reset price for {model} to automatic"),
            &icons::ROTATE_CCW,
        ),
    };
    let mut line = table_row(key.clone(), 12.0, palette)
        .min_h(40.0)
        .py(6.0)
        .child(cell(
            text(model.to_owned())
                .key(format!("{key}/model"))
                .font(palette.ui(CELL))
                .color(ink)
                .truncate(),
            None,
            Align::Start,
        ))
        .child(cell(
            text(alias.unwrap_or("—").to_owned())
                .key(format!("{key}/alias"))
                .font(palette.ui(CELL))
                .color(if alias.is_some() { ink } else { palette.muted })
                .truncate(),
            Some(120.0),
            Align::Start,
        ));
    for (field, _, optional) in PRICE_FIELDS {
        let (figure, set) = price_figure(price, field, optional);
        line = line.child(cell(
            text(figure)
                .key(format!("{key}/{field}"))
                .font(palette.ui(CELL))
                .color(if set { ink } else { palette.muted })
                .truncate(),
            Some(88.0),
            Align::End,
        ));
    }
    line.child(cell(
        icon_button(&format!("{key}/reset"), &action_label, action_icon, palette)
            .help(action_label.clone())
            .cursor(Cursor::Pointer)
            .on_press(bind.send(UsageAction::TogglePriceReset(model.to_owned()))),
        Some(32.0),
        Align::End,
    ))
}

/// One add-row field: `edit` in a slot `width` points wide (or growing), Enter staging the row.
fn price_field(
    slot: &str,
    current: &TextEdit,
    edit: fn(&mut UsageView) -> &mut TextEdit,
    (placeholder, label): (&str, &str),
    width: Option<f32>,
    palette: &Palette,
) -> El {
    let input = usage_bind()
        .field(current, edit, placeholder, label)
        .on_submit(|app: &mut App, _: &mut Tx| dispatch(app, UsageAction::AddPrice))
        .build(&palette.kit());
    let holder = row()
        .key(format!("usage/limits/price/add/{slot}"))
        .min_w(0.0);
    match width {
        Some(width) => holder.w(width),
        None => holder.grow(1.0),
    }
    .child(input)
}

/// The add row: the model ID and its four rates, and `Add`.
fn price_add_row(view: &UsageView, palette: &Palette) -> El {
    let form = &view.price_form;
    row()
        .key("usage/limits/price/add")
        .w_full()
        .px(8.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .child(price_field(
            "model",
            &form.model,
            |view| &mut view.price_form.model,
            ("Model ID", "New model ID"),
            None,
            palette,
        ))
        .child(el().w(120.0).h(1.0))
        .child(price_field(
            "input",
            &form.input,
            |view| &mut view.price_form.input,
            ("Input", "Input price"),
            Some(88.0),
            palette,
        ))
        .child(price_field(
            "output",
            &form.output,
            |view| &mut view.price_form.output,
            ("Output", "Output price"),
            Some(88.0),
            palette,
        ))
        .child(price_field(
            "cache-read",
            &form.cache_read,
            |view| &mut view.price_form.cache_read,
            ("Input rate", "Cache read price"),
            Some(88.0),
            palette,
        ))
        .child(price_field(
            "cache-write",
            &form.cache_write,
            |view| &mut view.price_form.cache_write,
            ("Input rate", "Cache write price"),
            Some(88.0),
            palette,
        ))
        .child(cell(
            icon_button(
                "usage/limits/price/add/submit",
                "Add model price",
                &icons::LIST_PLUS,
                palette,
            )
            .help("Add model price".to_owned())
            .cursor(Cursor::Pointer)
            .on_press(usage_bind().send(UsageAction::AddPrice)),
            Some(32.0),
            Align::End,
        ))
}

/// `UsagePriceOverrides`: the connected environment's custom prices and mappings, each one reset
/// to automatic or undone, a price added from the add row, and the staged changes saved or
/// dropped together.
fn price_dialog(
    app: &App,
    cx: LimitsCx<'_>,
    environments: &[UsageEnvironment],
    window: (f32, f32),
) -> Vec<El> {
    let LimitsCx {
        view,
        bind,
        palette,
        ..
    } = cx;
    let Some(draft) = view.prices.as_ref() else {
        return Vec::new();
    };
    let table = price_table(view, draft, &saved_prices(app), palette);
    let target = environments
        .iter()
        .find(|environment| environment.connected)
        .map_or_else(
            || "This environment".to_owned(),
            |environment| environment.label.clone(),
        );
    let apply = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text("Apply to")
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(palette.foreground),
        )
        .child(badge(
            Some("usage/limits/price/target".to_owned()),
            &target,
            Badge::Outline,
            palette,
        ))
        .child(el().grow(1.0).h(1.0))
        .child(
            text("USD / million tokens")
                .font(palette.ui(type_::SMALL))
                .color(palette.muted),
        );
    let body = col()
        .key("usage/limits/price/panel")
        .w_full()
        .px(24.0)
        .py(4.0)
        .gap(12.0)
        .scroll(ScrollSpec::default())
        .shrink()
        .min_h(0.0)
        .child(apply)
        .child(table)
        .children(draft.error.clone().map(|error| {
            text(error)
                .key("usage/limits/price/error")
                .role("alert")
                .font(palette.ui(type_::SMALL))
                .color(palette.error)
        }))
        .child(
            text(
                "Blank cache rates use the input price. Enter 0 for free tokens. A mapped \
                 model's usage counts as the model it maps to.",
            )
            .font(palette.ui(type_::SMALL))
            .color(palette.muted)
            .wrap(),
        );
    let panel = col()
        .label("Custom model prices")
        .child(dialog_header(
            "usage/limits/price",
            None,
            "Custom model prices",
            "Prices and mappings apply to all past and future usage on the environments you \
             select.",
            bind.send(UsageAction::ClosePrices),
            palette,
        ))
        .child(body)
        .child(price_footer(draft, &target, palette));
    usage_dialog(
        "usage/limits/price",
        panel,
        896.0,
        window,
        bind.send(UsageAction::ClosePrices),
        palette,
    )
    .to_vec()
}

/// The prices' footer: whether the changes saved or where they apply, `Discard changes` and
/// `Save changes`.
fn price_footer(draft: &PriceDraft, target: &str, palette: &Palette) -> El {
    let bind = usage_bind();
    let changed = !draft.removed.is_empty() || !draft.added.is_empty();
    let status = if draft.saved {
        "Saved".to_owned()
    } else if changed {
        format!("Changes apply to {target}")
    } else {
        String::new()
    };
    row()
        .key("usage/limits/price/footer")
        .w_full()
        .px(24.0)
        .pt(12.0)
        .pb(24.0)
        .gap(8.0)
        .center_y()
        .child(
            text(status)
                .key("usage/limits/price/status")
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .grow(1.0)
                .min_w(0.0)
                .shrink()
                .truncate(),
        )
        .children(changed.then(|| {
            button(
                "usage/limits/price/discard",
                "Discard changes",
                ButtonLook::Outline,
                palette,
            )
            .cursor(Cursor::Pointer)
            .on_press(bind.send(UsageAction::DiscardPrices))
        }))
        .child(parts::when_enabled(
            button(
                "usage/limits/price/save",
                "Save changes",
                ButtonLook::Primary,
                palette,
            ),
            changed,
            bind.send(UsageAction::SavePrices),
        ))
}

/// The prices table (`Table`): a row per saved or staged model, the add row under them.
fn price_table(
    view: &UsageView,
    draft: &PriceDraft,
    (prices, aliases): &(Map<String, Value>, Map<String, Value>),
    palette: &Palette,
) -> El {
    let bind = usage_bind();
    let mut models: BTreeSet<&str> = prices.keys().map(String::as_str).collect();
    models.extend(aliases.keys().map(String::as_str));
    models.extend(draft.added.keys().map(String::as_str));
    let rows = models.iter().enumerate().map(|(index, model)| {
        let (state, price) = if let Some(price) = draft.added.get(*model) {
            (PriceRowState::Added, Some(price))
        } else if draft.removed.contains(*model) {
            (PriceRowState::Removed, prices.get(*model))
        } else {
            (PriceRowState::Saved, prices.get(*model))
        };
        let alias = aliases.get(*model).and_then(Value::as_str);
        price_row(index, (model, price, alias), state, bind, palette)
    });
    let header_row = PRICE_FIELDS
        .iter()
        .fold(
            row()
                .key("usage/limits/price/header")
                .w_full()
                .py(8.0)
                .px(8.0)
                .gap(12.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
                .child(heading_cell("Model ID", None, Align::Start, palette))
                .child(heading_cell("Map to", Some(120.0), Align::Start, palette)),
            |header, (_, label, _)| {
                header.child(heading_cell(label, Some(88.0), Align::End, palette))
            },
        )
        .child(el().w(32.0).h(1.0));
    let mut table = col()
        .key("usage/limits/price/table")
        .role("table")
        .label("Custom model prices")
        .w_full()
        .radius(metrics::RADIUS_LG)
        .border(1.0, palette.border)
        .clip_rounded(metrics::RADIUS_LG)
        .child(header_row);
    if models.is_empty() {
        table = table.child(
            text("No custom prices or mappings. Add a row to set one.")
                .key("usage/limits/price/empty")
                .font(palette.ui(CELL))
                .color(palette.muted)
                .align(Align::Center)
                .w_full()
                .py(16.0),
        );
    }
    table.children(rows).child(price_add_row(view, palette))
}

/// Where the view's actions land in `App`.
fn usage_bind() -> Bind<App, UsageView, UsageAction> {
    Bind {
        model: |app: &mut App| &mut app.usage,
        dispatch,
    }
}

/// The view in its route modal over the whole `window`, as `/usage` opens on the web, with the
/// open menu, popover and dialogs over it.
pub fn modal(app: &App, palette: &Palette, window: (f32, f32)) -> Vec<El> {
    let bind = usage_bind();
    let view = &app.usage;
    let environments = usage_environments(app);
    let model = if view.metric == UsageMetric::Limits {
        limits_model(app)
    } else {
        LimitsModel::default()
    };
    let cx = LimitsCx {
        view,
        model: &model,
        now_ms: app.now_ms,
        wide: window.0 >= 1024.0,
        hour12: hour12(app),
        show_used: app.setting_on(SHOW_USED, Scope::Device, false),
        bind,
        palette,
    };
    let menu = (view.menu == Some(UsageMenu::Environment))
        .then(|| environment_menu(view, &environments, bind, palette));
    let dialog = col()
        .key("usage/modal")
        .label("Usage")
        .child(header(cx, &environments))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(render(cx, &environments)),
        )
        .children(menu)
        .children(view.segment.as_ref().and_then(|at| segment_popover(cx, at)))
        .children(link_popover(cx));
    let mut layers = route_modal("usage/modal", dialog, palette, window.0).to_vec();
    layers.extend(model_dialog(cx, window));
    layers.extend(price_dialog(app, cx, &environments, window));
    layers
}

/// `resolveHour12`: the device's Time format, the locale's 12-hour clock by default.
fn hour12(app: &App) -> bool {
    let format = &crate::view::settings::general::TIME_FORMAT;
    app.setting(format.key, format.scope, &format.control.default_value())
        .as_str()
        != Some("24-hour")
}

/// Reads the report; `refresh` probes the limits again first. What the last read held open
/// closes, and agents answered from here ask again if the server still waits on them.
pub fn load(app: &mut App, refresh: bool) {
    let usage = &mut app.usage;
    usage.menu = None;
    usage.segment = None;
    usage.link = None;
    usage.access_sent.clear();
    let wake = super::workspace::utility_wake(app);
    let now_ms = crate::app::now_ms();
    let request = app.usage.request(now_ms, refresh, wake);
    app.send(UiCommand::Utility(request));
}

/// Where the view's actions go: the host saves the `usageLimitsShowUsed` choice, the usage
/// access answers and the custom prices; the view takes the rest, and a new period or a refresh
/// reads again.
pub fn dispatch(app: &mut App, action: UsageAction) {
    match action {
        UsageAction::ShowUsed(used) => {
            app.set_setting(
                SHOW_USED,
                Scope::Device,
                Value::Bool(used),
                &Value::Bool(false),
            );
        }
        UsageAction::AnswerAccess(allow) => answer_access(app, allow),
        UsageAction::SavePrices => save_prices(app),
        action => {
            let refresh = action == UsageAction::Refresh;
            if app.usage.reduce(action) {
                load(app, refresh);
            }
        }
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

#[cfg(test)]
mod pooled_tests {
    use std::sync::Arc;

    use rune::{Env, Runtime};
    use serde_json::{Value, json};
    use t3_client_runtime::StoreHandle;
    use t3_client_runtime::store::ConnectionStatus;
    use t3_client_runtime::usage_limits::{
        ConsumeResetCreditInput, LimitAccount, LimitAccountSource, ResetCreditOption, ResetCredits,
        UsageLimits, decode_usage_limit_sources,
    };
    use t3_client_runtime::utility_rpc::{
        Fetched, UsageReport, UsageWindow, UtilityRequest, decode_usage_summary, provider_limits,
    };
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::{
        LimitsModel, PriceDraft, PriceForm, ResetWords, SHOW_USED, UsageAction, UsageMetric,
        UsageView, account_hue, account_initials, credit_choices, dispatch, parse_price_form,
        redacted, remote_host, resets_in, shown_percent, staged_prices,
    };
    use crate::app::{App, Link, Overlay, UiCommand};
    use crate::view::settings::state::Scope;

    const HUB: &str = "https://cliproxy-hub.omaralex.dev/v0/management";

    fn now() -> i64 {
        t3_contracts::DateTimeUtc::parse("2026-12-08T10:00:00.000Z")
            .expect("an instant")
            .epoch_millis()
    }

    fn at(offset_ms: i64) -> String {
        t3_contracts::DateTimeUtc::from_epoch_millis(now() + offset_ms)
            .expect("an instant")
            .to_iso_string()
    }

    fn providers() -> Value {
        json!([
            { "instanceId": "codex", "driver": "codex", "displayName": "Codex", "enabled": true,
              "installed": true, "status": "ready",
              "auth": { "status": "authenticated", "email": "omar@example.com" },
              "usageLimits": { "checkedAt": "2026-12-08T09:30:00.000Z", "windows": [
                  { "id": "primary", "kind": "session", "label": "5h limit", "usedPercent": 40,
                    "resetsAt": at(2 * 3_600_000), "windowDurationMins": 300 } ] } },
            { "instanceId": "claudeAgent", "driver": "claudeAgent", "displayName": "Claude",
              "enabled": true, "installed": true, "status": "ready",
              "auth": { "status": "authenticated" },
              "usageLimits": { "checkedAt": "2026-12-08T09:30:00.000Z", "windows": [],
                               "needsUsageAccess": true } },
            { "instanceId": "chatgpt", "driver": "opencode", "displayName": "ChatGPT",
              "enabled": true, "installed": true, "status": "ready",
              "auth": { "status": "authenticated" },
              "usageLimits": { "checkedAt": "2026-12-08T09:30:00.000Z", "windows": [],
                  "unavailable": { "reason": "unsupported" },
                  "externalUsage": { "label": "ChatGPT usage",
                                     "url": "https://chatgpt.com/#settings/Usage" } } }
        ])
    }

    fn sources() -> Value {
        json!([
            { "id": "cliproxy-hub", "kind": "cliproxy", "label": "CLI Proxy", "endpoint": HUB,
              "checkedAt": "2026-12-08T09:00:00.000Z", "accounts": [
                { "id": "omar.json", "driver": "codex", "email": "omar@example.com",
                  "usageLimits": { "checkedAt": "2026-12-08T09:00:00.000Z", "windows": [
                      { "id": "primary", "kind": "session", "label": "5h limit",
                        "usedPercent": 10, "resetsAt": at(3_600_000) } ] } },
                { "id": "team.json", "driver": "codex", "email": "team@omaralex.dev",
                  "plan": "Team", "usageLimits": {
                      "checkedAt": "2026-12-08T09:00:00.000Z",
                      "windows": [{ "id": "primary", "kind": "session", "label": "5h limit",
                                    "usedPercent": 80, "resetsAt": at(3_600_000),
                                    "windowDurationMins": 300 }],
                      "resetCredits": { "availableCount": 1, "nextCreditId": "c1",
                                        "nextExpiresAt": at(3 * 86_400_000) } } },
                { "id": "broken.json", "driver": "claudeAgent", "email": "ops@omaralex.dev",
                  "usageLimits": { "windows": [],
                      "unavailable": { "reason": "probeFailed", "message": "401 from hub" } } }
              ] },
            { "id": "quota-http", "kind": "http", "label": "Team quota",
              "endpoint": "https://quota.omaralex.dev/api", "accounts": [],
              "quotaAccounts": [{ "id": "team", "label": "Team plan", "windows": [
                  { "id": "daily", "kind": "session", "label": "Daily", "usedPercent": 25,
                    "resetsAt": at(5 * 3_600_000) } ] }] }
        ])
    }

    fn model() -> LimitsModel {
        let providers = providers();
        LimitsModel::collect(
            providers.as_array().map(Vec::as_slice).unwrap_or_default(),
            &decode_usage_limit_sources(Some(&sources())),
            None,
        )
    }

    #[test]
    fn cliproxy_hub_accounts_pool_with_the_native_login_they_share_an_email_with() {
        let model = model();
        assert_eq!(model.pools.len(), 1, "{:?}", model.pools);
        let codex = &model.pools[0];
        assert_eq!(codex.driver, "codex");
        let keys: Vec<&str> = codex
            .accounts
            .iter()
            .map(|account| account.key.as_str())
            .collect();
        assert_eq!(
            keys,
            ["codex:omar@example.com", "codex:team@omaralex.dev"],
            "the hub's omar.json merges into the native login; team.json joins the pool"
        );
        let omar = &codex.accounts[0];
        assert_eq!(
            omar.limits.windows[0].used_percent, 40.0,
            "the fresher read (the native one) wins"
        );
        let team = &codex.accounts[1];
        let source = model.source(team).expect("a hub account names its source");
        assert_eq!(source.label, "CLI Proxy");
        assert_eq!(
            source.endpoint.as_deref().and_then(remote_host).as_deref(),
            Some("cliproxy-hub.omaralex.dev"),
            "the hub badge reads its host"
        );
        assert_eq!(codex.windows[0].remaining_percent, 40, "(40 + 80) / 2 used");
        assert_eq!(
            remote_host("http://127.0.0.1:8317/v0/management"),
            None,
            "a hub on this machine shows its name instead"
        );
    }

    #[test]
    fn quota_sources_links_access_and_notices_come_through() {
        let model = model();
        assert_eq!(model.quota_sources.len(), 1);
        assert_eq!(model.quota_sources[0].accounts[0].windows[0].label, "Daily");
        assert_eq!(model.links.len(), 1);
        assert_eq!(model.links[0].driver, "opencode");
        assert_eq!(model.links[0].accounts, ["ChatGPT"]);
        assert_eq!(
            model
                .access
                .iter()
                .map(|prompt| prompt.instance_id.as_str())
                .collect::<Vec<_>>(),
            ["claudeAgent"],
            "Claude waits on usage access instead of a notice"
        );
        let notices: Vec<(&str, &str)> = model
            .notices
            .iter()
            .map(|notice| (notice.key.as_str(), notice.words.as_str()))
            .collect();
        assert_eq!(
            notices,
            [(
                "usage/limits/source/cliproxy-hub/broken.json/note",
                "CLI Proxy · ops@omaralex.dev: 401 from hub"
            )],
            "a bare unsupported with a dashboard stays quiet; the failed hub account is named"
        );
        assert!(!model.is_empty());
        assert!(LimitsModel::default().is_empty());
    }

    #[test]
    fn an_older_servers_report_fills_providers_the_config_carries_no_limits_for() {
        let report_providers = json!([
            { "instanceId": "grok", "driver": "grok", "displayName": "Grok", "enabled": true,
              "usageLimits": { "checkedAt": "2026-12-08T09:00:00.000Z", "windows": [
                  { "id": "weekly", "label": "Weekly", "usedPercent": 30 } ] } },
            { "instanceId": "cursor", "driver": "cursor", "enabled": true,
              "usageLimits": { "windows": [], "needsUsageAccess": true } }
        ]);
        let report = UsageReport {
            limits: provider_limits(
                report_providers
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
            ),
            totals: Fetched::Unsupported,
            window: UsageWindow::new(30, now()),
        };
        let model = LimitsModel::collect(&[], &[], Some(&report));
        assert_eq!(model.pools.len(), 1);
        assert_eq!(model.pools[0].driver, "grok");
        assert_eq!(model.pools[0].windows[0].remaining_percent, 70);
        assert_eq!(model.notices.len(), 1);
        assert_eq!(model.notices[0].key, "usage/limits/cursor/note");
    }

    #[test]
    fn reset_credits_read_their_count_and_expiry() {
        let account = |redeem| LimitAccount {
            key: "codex:a@b.c".to_owned(),
            driver: "codex".to_owned(),
            display_name: None,
            email: Some("a@b.c".to_owned()),
            plan: None,
            source: LimitAccountSource::Provider {
                instance_id: "codex".to_owned(),
            },
            redeem,
            limits: UsageLimits::default(),
        };
        let banked = ResetCredits {
            available_count: 2,
            next_expires_at: Some(now() + 3 * 86_400_000 + 4 * 3_600_000),
            next_credit_id: None,
            options: vec![ResetCreditOption {
                credit_id: "weekly".to_owned(),
                label: "Weekly refill".to_owned(),
                description: "Refills the weekly limit.".to_owned(),
                available_count: 1,
                expires_at_ms: None,
            }],
        };
        assert_eq!(
            credit_choices(&banked, &account(None), now()),
            ["2 banked · expires in 3d 4h"]
        );
        let by_instance = account(Some(ConsumeResetCreditInput::Instance {
            instance_id: "codex".to_owned(),
            credit_id: None,
        }));
        assert_eq!(
            credit_choices(&banked, &by_instance, now()),
            ["Weekly refill · 1 left"],
            "an instance offers its options one by one"
        );
        let none = ResetCredits::default();
        assert_eq!(
            credit_choices(&none, &account(None), now()),
            ["No reset credits banked"]
        );
        assert_eq!(
            resets_in(
                Some(now() + 2 * 3_600_000 + 12 * 60_000),
                now(),
                ResetWords::Refill
            )
            .as_deref(),
            Some("↻ 2h 12m")
        );
        assert_eq!(
            resets_in(Some(now() - 1), now(), ResetWords::Full).as_deref(),
            Some("resets now")
        );
        assert_eq!(shown_percent(37, true), 63);
        assert_eq!(shown_percent(37, false), 37);
    }

    #[test]
    fn account_chips_and_redacted_emails_match_the_web() {
        assert_eq!(account_initials("omar@example.com"), "OE");
        assert_eq!(account_initials("@"), "?");
        assert!(account_hue("omar@example.com") < 360);
        assert_eq!(
            account_hue("omar@example.com"),
            account_hue("omar@example.com")
        );
        let hidden = redacted("team@omaralex.dev");
        assert_eq!(hidden.len(), "team@omaralex.dev".len());
        assert_ne!(hidden, "team@omaralex.dev");
        assert_eq!(hidden.find('@'), Some(4), "separators stay where they were");
        assert_eq!(hidden.rfind('.'), Some(13));
        assert_eq!(hidden, redacted("team@omaralex.dev"), "the same every time");
    }

    #[test]
    fn the_environment_filter_picks_all_none_or_some() {
        let listed = vec!["local".to_owned(), "peer".to_owned()];
        let mut view = UsageView::default();
        assert!(
            view.shows("local") && view.shows("peer"),
            "every environment by default"
        );
        view.reduce(UsageAction::ToggleEnvironment(
            "peer".to_owned(),
            listed.clone(),
        ));
        assert!(view.shows("local") && !view.shows("peer"));
        view.reduce(UsageAction::ToggleEnvironment(
            "peer".to_owned(),
            listed.clone(),
        ));
        assert_eq!(
            view.environments, None,
            "picking every one again is All environments"
        );
        view.reduce(UsageAction::AllEnvironments(false));
        assert!(!view.shows("local") && !view.shows("peer"));
        view.reduce(UsageAction::AllEnvironments(true));
        assert_eq!(view.environments, None);
    }

    #[test]
    fn the_price_form_parses_like_the_web_and_stages_resets_and_additions() {
        let form = |model: &str, input: &str, output: &str, cache_read: &str| PriceForm {
            model: rune::TextEdit::new(model),
            input: rune::TextEdit::new(input),
            output: rune::TextEdit::new(output),
            cache_read: rune::TextEdit::new(cache_read),
            cache_write: rune::TextEdit::default(),
        };
        assert_eq!(
            parse_price_form(&form(" gpt-6-mini ", "0,5", "2", "")),
            Ok((
                "gpt-6-mini".to_owned(),
                json!({ "inputCostPerMillionTokens": 0.5, "outputCostPerMillionTokens": 2.0 })
            )),
            "a comma reads as the decimal point; a blank cache rate is left out"
        );
        assert_eq!(
            parse_price_form(&form("m", "1e2", "0", "0")).map(|(_, price)| price),
            Ok(
                json!({ "inputCostPerMillionTokens": 100.0, "outputCostPerMillionTokens": 0.0,
                       "cacheReadCostPerMillionTokens": 0.0 })
            )
        );
        assert_eq!(
            parse_price_form(&form("", "1", "1", "")),
            Err("Enter a model ID.".to_owned())
        );
        assert_eq!(
            parse_price_form(&form("m", "", "1", "")),
            Err("Input is required.".to_owned())
        );
        for bad in ["-1", "abc", "1.2.3", ".", "1e", "1e-999"] {
            assert_eq!(
                parse_price_form(&form("m", bad, "1", "")),
                Err("Use non-negative numbers for prices.".to_owned()),
                "{bad}"
            );
        }

        let mut view = UsageView::default();
        view.reduce(UsageAction::OpenPrices(Some("gpt-6".to_owned())));
        assert_eq!(
            view.price_form.model.text, "gpt-6",
            "Set price names the model"
        );
        view.price_form.input = rune::TextEdit::new("1");
        view.price_form.output = rune::TextEdit::new("4");
        view.reduce(UsageAction::AddPrice);
        view.reduce(UsageAction::TogglePriceReset("gpt-6-mini".to_owned()));
        let draft = view.prices.clone().expect("open");
        assert!(draft.added.contains_key("gpt-6") && draft.error.is_none());
        assert!(
            view.price_form.model.text.is_empty(),
            "the add row clears once staged"
        );
        let saved = (
            json!({ "gpt-6-mini": { "inputCostPerMillionTokens": 0.5,
                                    "outputCostPerMillionTokens": 2 } })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            json!({ "gpt-6-mini": "gpt-6", "gpt-6": "gpt-5" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        );
        let (prices, aliases) = staged_prices(&saved, &draft);
        assert_eq!(prices.keys().collect::<Vec<_>>(), ["gpt-6"]);
        assert!(
            aliases.is_empty(),
            "a reset drops the mapping; a price replaces one"
        );
        view.reduce(UsageAction::DiscardPrices);
        assert_eq!(view.prices, Some(PriceDraft::default()));
        view.reduce(UsageAction::AddPrice);
        assert_eq!(
            view.prices.and_then(|draft| draft.error).as_deref(),
            Some("Enter a model ID.")
        );
    }

    fn store() -> StoreHandle {
        let golden = t3_parity_harness::load_golden_json("contracts/auth_server.json");
        let mut config = golden["schemas"]["ServerConfig"]["samples"]
            .as_array()
            .and_then(|samples| samples.iter().find(|sample| sample["name"] == "minimal"))
            .map(|sample| sample["output"].clone())
            .expect("a server config");
        config["environment"]["label"] = json!("Omar's MacBook Pro");
        config["providers"] = providers();
        config["usageLimitSources"] = sources();
        config["settings"]["usagePriceOverrides"] = json!({
            "gpt-6-mini": { "inputCostPerMillionTokens": 0.5, "outputCostPerMillionTokens": 2 }
        });
        config["settings"]["usageModelAliases"] = json!({ "gpt-6-preview": "gpt-6" });
        let config = serde_json::from_value(config).expect("a server config");
        let store = StoreHandle::new();
        store.update(|state| {
            state.set_config(config);
            state.set_connection(ConnectionStatus::Live);
        });
        store
    }

    fn report() -> UsageReport {
        let providers = providers();
        let totals = decode_usage_summary(&json!({
            "buckets": [
                { "day": "2026-12-08", "provider": "codex", "model": "gpt-6",
                  "totals": { "uncachedInputTokens": 2_000_000, "cachedInputTokens": 0,
                              "cacheCreationTokens": 0, "outputTokens": 0,
                              "reasoningTokens": 0 },
                  "costUsd": 0, "cacheSavingsUsd": 0, "costSource": "unpriced",
                  "records": 3, "unpricedRecords": 3, "sessions": 1 }
            ]
        }))
        .expect("usage");
        UsageReport {
            limits: provider_limits(providers.as_array().map(Vec::as_slice).unwrap_or_default()),
            totals: Fetched::Ready(totals),
            window: UsageWindow::new(30, now()),
        }
    }

    fn settle(runtime: &mut Runtime<App>) {
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
    }

    fn open(size: (f32, f32)) -> (Runtime<App>, UnboundedReceiver<UiCommand>) {
        let (commands, mut received) = tokio::sync::mpsc::unbounded_channel();
        let link = Link {
            commands,
            waker: Arc::default(),
            favicons: None,
            attachment_images: None,
        };
        let store = store();
        let mut runtime = crate::app()
            .init(move || App::new(store, Some(link), now()))
            .headless_runtime(size, Env::new(true, 2.0));
        runtime.frame(0.0);
        runtime.update(|app, tx| {
            app.open_overlay(Overlay::Usage);
            tx.animated();
        });
        settle(&mut runtime);
        while let Ok(command) = received.try_recv() {
            if let UiCommand::Utility(UtilityRequest::Usage { ticket, .. }) = command {
                ticket.answer(Fetched::Ready(report()));
            }
        }
        settle(&mut runtime);
        (runtime, received)
    }

    fn words(runtime: &Runtime<App>, key: &str) -> String {
        let elements = runtime.elements();
        let index = elements
            .iter()
            .position(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} is drawn"));
        elements[index].text.clone().unwrap_or_else(|| {
            elements
                .iter()
                .filter(|element| element.parent == Some(index))
                .filter_map(|element| element.text.clone())
                .collect::<Vec<_>>()
                .join(" ")
        })
    }

    fn texts(runtime: &Runtime<App>) -> Vec<String> {
        runtime
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect()
    }

    fn read<T>(runtime: &mut Runtime<App>, look: impl FnOnce(&App) -> T) -> T {
        let mut seen = None;
        runtime.update(|app, _| seen = Some(look(app)));
        seen.expect("read")
    }

    #[test]
    fn the_limits_pool_hub_accounts_show_quota_sources_and_open_a_segments_detail() {
        let (mut runtime, _received) = open((1440.0, 900.0));
        for key in [
            "usage/limits/environment",
            "usage/limits/pooled",
            "usage/limits/access",
            "usage/limits/codex/window/0/segment/0",
            "usage/limits/codex/window/0/segment/1",
            "usage/limits/http/quota-http",
            "usage/limits/links/0",
            "usage/limits/source/cliproxy-hub/broken.json/note",
        ] {
            assert!(runtime.presented(key).is_some(), "{key}");
        }
        assert_eq!(words(&runtime, "usage/limits/codex/window/0/left"), "40%");
        assert_eq!(
            words(&runtime, "usage/limits/http/quota-http/team/daily/figure"),
            "75% left · resets in 5h 0m"
        );
        assert!(
            texts(&runtime)
                .iter()
                .any(|text| text.contains("R3 cannot show limits for ChatGPT")),
            "the ChatGPT dashboard explains itself in R3's name"
        );
        let found = crate::audit::audit_within(
            &runtime,
            (1440.0, 900.0),
            &["usage"],
            Some("usage/modal/layer"),
        )
        .1;
        assert!(found.is_empty(), "{found:#?}");

        runtime.click("usage/limits/codex/window/0/segment/1");
        settle(&mut runtime);
        assert!(runtime.presented("usage/limits/pooled/detail").is_some());
        let shown = texts(&runtime);
        for expected in [
            "cliproxy-hub.omaralex.dev",
            "Team",
            "1 banked · expires in 3d 0h",
        ] {
            assert!(
                shown.iter().any(|text| text == expected),
                "{expected}: {shown:?}"
            );
        }
        let hidden = words(&runtime, "usage/limits/pooled/detail/email");
        assert_ne!(hidden, "team@omaralex.dev", "the email starts hidden");
        runtime.click("usage/limits/pooled/detail/email");
        settle(&mut runtime);
        assert_eq!(
            words(&runtime, "usage/limits/pooled/detail/email"),
            "team@omaralex.dev"
        );
    }

    #[test]
    fn show_used_counts_what_limits_used_and_persists_on_the_device() {
        let (mut runtime, _received) = open((1440.0, 900.0));
        runtime.click("usage/limits/show/used");
        settle(&mut runtime);
        assert!(read(&mut runtime, |app| app.setting_on(
            SHOW_USED,
            Scope::Device,
            false
        )));
        assert_eq!(words(&runtime, "usage/limits/codex/window/0/left"), "60%");
        assert_eq!(
            words(&runtime, "usage/limits/http/quota-http/team/daily/figure"),
            "25% used · resets in 5h 0m"
        );
        runtime.click("usage/limits/show/left");
        settle(&mut runtime);
        assert_eq!(words(&runtime, "usage/limits/codex/window/0/left"), "40%");
    }

    #[test]
    fn the_environment_filter_hides_and_shows_the_connected_environment() {
        let (mut runtime, mut received) = open((1440.0, 900.0));
        assert_eq!(
            words(&runtime, "usage/limits/environment"),
            "All environments"
        );
        runtime.click("usage/limits/environment");
        settle(&mut runtime);
        assert!(runtime.presented("usage/limits/environment/menu").is_some());
        runtime.click("usage/limits/environment/all");
        settle(&mut runtime);
        assert_eq!(
            words(&runtime, "usage/limits/environment/empty"),
            "Select an environment to see limits."
        );
        assert!(runtime.presented("usage/limits/pooled").is_none());
        runtime.click("usage/limits/environment/0");
        settle(&mut runtime);
        assert_eq!(
            read(&mut runtime, |app| app.usage.environments.clone()),
            None
        );
        assert!(runtime.presented("usage/limits/pooled").is_some());
        assert!(
            received.try_recv().is_err(),
            "filtering reads nothing from the server"
        );
    }

    #[test]
    fn the_access_question_saves_each_agents_usage_access() {
        let (mut runtime, mut received) = open((1440.0, 900.0));
        runtime.click("usage/limits/access/allow");
        settle(&mut runtime);
        let mut saved = Vec::new();
        while let Ok(command) = received.try_recv() {
            if let UiCommand::SaveSettings {
                provider_instance: Some(mutation),
                ..
            } = command
            {
                saved.push(mutation);
            }
        }
        assert_eq!(
            saved,
            [json!({ "operation": "upsert", "instanceId": "claudeAgent",
                     "instance": { "driver": "claudeAgent", "usageAccess": "allowed" } })]
        );
        assert!(
            runtime.presented("usage/limits/access").is_none(),
            "answered"
        );
    }

    #[test]
    fn model_prices_list_the_overrides_reset_one_and_save_the_rest() {
        let (mut runtime, mut received) = open((1440.0, 900.0));
        runtime.update(|app, _| dispatch(app, UsageAction::Metric(UsageMetric::Cost)));
        settle(&mut runtime);
        runtime.click("usage/breakdown/model/0");
        settle(&mut runtime);
        assert_eq!(words(&runtime, "usage/model/stats/cost/value"), "Unpriced");
        runtime.click("usage/model/set-price");
        settle(&mut runtime);
        assert!(runtime.presented("usage/limits/price").is_some());
        assert_eq!(
            read(&mut runtime, |app| app.usage.price_form.model.text.clone()),
            "gpt-6"
        );
        assert_eq!(
            words(&runtime, "usage/limits/price/row/0/model"),
            "gpt-6-mini"
        );
        assert_eq!(
            words(
                &runtime,
                "usage/limits/price/row/0/cacheReadCostPerMillionTokens"
            ),
            "Input rate"
        );
        assert_eq!(words(&runtime, "usage/limits/price/row/1/alias"), "gpt-6");
        runtime.click("usage/limits/price/row/0/reset");
        settle(&mut runtime);
        while received.try_recv().is_ok() {}
        runtime.click("usage/limits/price/save");
        settle(&mut runtime);
        let mut patches = Vec::new();
        while let Ok(command) = received.try_recv() {
            if let UiCommand::SaveSettings { patch, .. } = command {
                patches.push(Value::Object(patch));
            }
        }
        assert_eq!(patches, [json!({ "usagePriceOverrides": {} })]);
        assert_eq!(words(&runtime, "usage/limits/price/status"), "Saved");
        assert!(
            runtime.presented("usage/limits/price/row/1").is_none(),
            "only the mapping is left"
        );
    }
}
