//! The retired `grok` driver kind.
//!
//! TS replaced the Grok ACP adapter (`grok agent stdio`) with the Grok Build SDK integration
//! (#46363): Grok Build turns now run through the `cursor` driver kind
//! ([`crate::drivers::cursor_driver::CursorDriver`]), and a `grok` instance only reports its
//! retirement (`ProviderAdapterRegistryLookupError`, `ProviderInstanceRegistry.ts`). This driver
//! does the same, so an existing `grok` thread fails its turn with the TS wording instead of an
//! unknown-instance error.
//!
//! What TS still reads from the legacy integration is its session transcripts, for usage
//! (`apps/server/src/usage/grokTranscriptUsage.ts`); [`parse_grok_frame`] ports that parser.

use serde_json::Value;
use tokio::sync::{mpsc, watch};

use crate::drivers::emit;
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// `ProviderAdapterRegistryLookupError.message` for the `grok` instance.
pub const GROK_RETIRED_MESSAGE: &str =
    "The legacy Grok Build ACP integration was retired. Choose another provider to continue.";

/// The snapshot reason `ProviderInstanceRegistry.ts` shows for a configured `grok` instance.
pub const GROK_RETIRED_SNAPSHOT_REASON: &str = "The legacy Grok Build ACP integration was retired. You can read existing threads and start new work with Grok Build.";

/// `GROK_COST_USD_TICKS_PER_DOLLAR`.
pub const GROK_COST_USD_TICKS_PER_DOLLAR: f64 = 10_000_000_000.0;

/// `UsageTokenTotals`: Grok's `inputTokens` include the cached portion, so the uncached part is
/// derived.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GrokUsageTotals {
    /// Prompt tokens neither read from nor written to cache.
    pub uncached_input_tokens: u64,
    /// Prompt tokens read from cache.
    pub cached_input_tokens: u64,
    /// Prompt tokens written to cache.
    pub cache_creation_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Reasoning tokens, capped at `output_tokens` (they are a subset of it).
    pub reasoning_tokens: u64,
}

impl GrokUsageTotals {
    /// `totalTokens`: reasoning is already inside the output.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.uncached_input_tokens
            + self.cached_input_tokens
            + self.cache_creation_tokens
            + self.output_tokens
    }
}

/// One usage record (`UsageRecord` with `provider: "grok"`).
#[derive(Debug, Clone, PartialEq)]
pub struct GrokUsageRecord {
    /// When the turn completed, in epoch milliseconds.
    pub timestamp_ms: f64,
    /// The model id, or `grok` when the transcript has no per-model split.
    pub model: String,
    /// The Grok session id.
    pub session_id: String,
    /// The token totals.
    pub totals: GrokUsageTotals,
    /// The provider-reported cost in USD, when it reported one.
    pub reported_cost_usd: Option<f64>,
    /// The number of model calls, when more than one.
    pub model_calls: Option<u64>,
    /// The dedupe key, `None` without a prompt id.
    pub dedupe_key: Option<String>,
}

/// One usage block (`readGrokUsageTotals`).
#[derive(Debug, Clone, Copy)]
struct RawTotals {
    input: u64,
    output: u64,
    cached_read: u64,
    cache_creation: u64,
    reasoning: u64,
    model_calls: u64,
    cost_ticks: Option<f64>,
}

impl RawTotals {
    fn read(value: &Value) -> Option<Self> {
        let record = value.as_object()?;
        let count = |key: &str| record.get(key).map_or(0, token_count);
        Some(Self {
            input: count("inputTokens"),
            output: count("outputTokens"),
            cached_read: count("cachedReadTokens"),
            cache_creation: count("cacheCreationTokens"),
            reasoning: count("reasoningTokens"),
            model_calls: count("modelCalls"),
            cost_ticks: record
                .get("costUsdTicks")
                .and_then(Value::as_f64)
                .filter(|ticks| ticks.is_finite()),
        })
    }

    /// `grokTotalsToUsage`.
    fn usage(self) -> GrokUsageTotals {
        GrokUsageTotals {
            uncached_input_tokens: self
                .input
                .saturating_sub(self.cached_read)
                .saturating_sub(self.cache_creation),
            cached_input_tokens: self.cached_read,
            cache_creation_tokens: self.cache_creation,
            output_tokens: self.output,
            reasoning_tokens: self.reasoning.min(self.output),
        }
    }
}

/// `grokCostTicksToUsd`.
fn ticks_to_usd(ticks: Option<f64>) -> Option<f64> {
    ticks
        .filter(|ticks| *ticks >= 0.0)
        .map(|ticks| ticks / GROK_COST_USD_TICKS_PER_DOLLAR)
}

/// Parses one legacy Grok transcript line (`parseGrokLine`): a `turn_completed` session update
/// becomes one usage record per model (cost split over models that reported no ticks), or one
/// `grok` record without a per-model split. Anything else yields no records.
#[must_use]
pub fn parse_grok_frame(line: &str) -> Vec<GrokUsageRecord> {
    serde_json::from_str::<Value>(line)
        .map_or_else(|_| Vec::new(), |value| parse_grok_record(&value))
}

/// [`parse_grok_frame`] for an already parsed line (`parseGrokRecord`).
#[must_use]
// reason: a line-for-line port of `parseGrokRecord`; splitting it would hide the TS mapping.
#[allow(clippy::too_many_lines)]
pub fn parse_grok_record(record: &Value) -> Vec<GrokUsageRecord> {
    let Some(params) = record.get("params").filter(|params| params.is_object()) else {
        return Vec::new();
    };
    let Some(update) = params.get("update").filter(|update| update.is_object()) else {
        return Vec::new();
    };
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("turn_completed") {
        return Vec::new();
    }
    let Some(usage) = update.get("usage").filter(|usage| usage.is_object()) else {
        return Vec::new();
    };
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    // T3's prompt ids restart with each Grok process, so a resumed session reuses them.
    let prompt_id = update.get("prompt_id").and_then(Value::as_str);
    let timestamp_ms = params
        .pointer("/_meta/agentTimestampMs")
        .and_then(Value::as_f64)
        .filter(|ms| ms.is_finite())
        .or_else(|| {
            record
                .get("timestamp")
                .and_then(Value::as_f64)
                .filter(|seconds| seconds.is_finite())
                .map(|stamp| if stamp > 1e12 { stamp } else { stamp * 1000.0 })
        });
    let Some(timestamp_ms) = timestamp_ms else {
        return Vec::new();
    };
    let Some(top) = RawTotals::read(usage) else {
        return Vec::new();
    };
    let dedupe = |model: &str| {
        prompt_id.map(|prompt| format!("{session_id}:{prompt}:{}:{model}", format_ms(timestamp_ms)))
    };
    let models: Vec<(String, RawTotals)> = usage
        .get("modelUsage")
        .and_then(Value::as_object)
        .map(|models| {
            models
                .iter()
                .filter(|(model, _)| !model.is_empty())
                .filter_map(|(model, raw)| Some((model.clone(), RawTotals::read(raw)?)))
                .collect()
        })
        .unwrap_or_default();

    if models.is_empty() {
        let totals = top.usage();
        if totals.total() == 0 {
            return Vec::new();
        }
        return vec![GrokUsageRecord {
            timestamp_ms,
            model: "grok".to_owned(),
            session_id: session_id.clone(),
            totals,
            reported_cost_usd: ticks_to_usd(top.cost_ticks),
            model_calls: (top.model_calls > 1).then_some(top.model_calls),
            dedupe_key: dedupe("grok"),
        }];
    }

    let top_cost = ticks_to_usd(top.cost_ticks);
    let mut ticked_cost = 0.0;
    let mut unticked_tokens: u64 = 0;
    for (_, raw) in &models {
        let tokens = raw.usage().total();
        if tokens == 0 {
            continue;
        }
        match raw.cost_ticks {
            Some(_) => ticked_cost += ticks_to_usd(raw.cost_ticks).unwrap_or(0.0),
            None => unticked_tokens += tokens,
        }
    }
    let remaining = top_cost.map(|cost| (cost - ticked_cost).max(0.0));
    let single = models.len() == 1;
    models
        .iter()
        .filter_map(|(model, raw)| {
            let totals = raw.usage();
            let tokens = totals.total();
            if tokens == 0 {
                return None;
            }
            let mut cost = ticks_to_usd(raw.cost_ticks);
            if cost.is_none()
                && let Some(remaining) = remaining
                && unticked_tokens > 0
            {
                // reason: token totals stay far below 2^53, where f64 is exact.
                #[allow(clippy::cast_precision_loss)]
                let share = tokens as f64 / unticked_tokens as f64;
                cost = Some(remaining * share);
            }
            let calls = if raw.model_calls > 0 {
                raw.model_calls
            } else if single {
                top.model_calls
            } else {
                1
            };
            Some(GrokUsageRecord {
                timestamp_ms,
                model: model.clone(),
                session_id: session_id.clone(),
                totals,
                reported_cost_usd: cost,
                model_calls: (calls > 1).then_some(calls),
                dedupe_key: dedupe(model),
            })
        })
        .collect()
}

/// A millisecond timestamp the way JavaScript stringifies it (no `.0` on integers).
fn format_ms(ms: f64) -> String {
    if ms.fract() == 0.0 && ms.abs() < 9_007_199_254_740_992.0 {
        // reason: guarded to integral values below 2^53, which i64 holds exactly.
        #[allow(clippy::cast_possible_truncation)]
        let whole = ms as i64;
        whole.to_string()
    } else {
        ms.to_string()
    }
}

/// `tokenCount`: a finite positive number truncated, else 0.
fn token_count(value: &Value) -> u64 {
    match value.as_f64() {
        Some(number) if number.is_finite() && number > 0.0 => {
            // reason: token counts are far below 2^53; truncation is the TS `Math.trunc`.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let count = number.trunc() as u64;
            count
        }
        _ => 0,
    }
}

/// The driver: every turn fails with the TS retirement message.
#[derive(Debug, Clone, Copy, Default)]
pub struct GrokDriver;

impl GrokDriver {
    /// The driver.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl ProviderDriver for GrokDriver {
    fn kind(&self) -> &'static str {
        "grok"
    }

    fn run_turn(
        &self,
        _request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        _interrupt: watch::Receiver<bool>,
    ) -> impl Future<Output = Result<(), ProviderError>> + Send {
        std::future::ready(emit(
            &events,
            ProviderRuntimeEvent::TurnFailed {
                message: GROK_RETIRED_MESSAGE.to_owned(),
            },
        ))
    }
}
