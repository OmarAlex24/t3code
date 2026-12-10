//! The usage-limit types a native client shows: the `usageLimitSources` snapshots the
//! `subscribeServerConfig` stream carries, the accounts, pools and windows pooled from provider
//! limits and those snapshots (mirroring `packages/shared/src/usageLimits.ts` for a single
//! environment), and the `provider.consumeResetCredit` call that redeems a reset credit.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use t3_contracts::DateTimeUtc;

use crate::client::T3Client;
use crate::error::ClientError;

/// One reset-credit option a provider offers (`ServerProviderResetCreditOption`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ResetCreditOption {
    /// The credit's id, to redeem it by.
    pub credit_id: String,
    /// What the credit refills, in the provider's words.
    pub label: String,
    /// What the credit does, in the provider's words.
    pub description: String,
    /// How many of this credit the account holds.
    pub available_count: u64,
    /// When the credit expires, in Unix milliseconds.
    #[serde(default, rename = "expiresAt", deserialize_with = "instant")]
    pub expires_at_ms: Option<i64>,
}

/// The reset credits an account holds (`ServerProviderResetCredits`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ResetCredits {
    /// How many credits the account holds in total.
    pub available_count: u64,
    /// When the next credit expires, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub next_expires_at: Option<i64>,
    /// The credit to redeem when the user taps "reset", when the credits differ.
    #[serde(default)]
    pub next_credit_id: Option<String>,
    /// The choices, when resetting differs in what it refills.
    #[serde(default, deserialize_with = "lenient_list")]
    pub options: Vec<ResetCreditOption>,
}

/// One usage window a provider reports (`ServerProviderUsageWindow`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LimitWindow {
    /// The window's stable id.
    pub id: String,
    /// What the window measures: `session`, `weekly`, `monthly` or `other`.
    pub kind: String,
    /// What the window is called (`5h limit`, `Weekly`).
    pub label: String,
    /// The models the window applies to, when it names some.
    #[serde(default)]
    pub model_ids: Vec<String>,
    /// The provider instances the window applies to, when it names some.
    #[serde(default)]
    pub provider_ids: Vec<String>,
    /// How much is used, 0 to 100.
    pub used_percent: f64,
    /// When the window resets, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub resets_at: Option<i64>,
    /// How long the window runs, in minutes.
    #[serde(default)]
    pub window_duration_mins: Option<u64>,
}

/// The dashboard a provider's usage page links to (`ServerProviderUsageLimits.externalUsage`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExternalUsageLink {
    /// What the link is called.
    pub label: String,
    /// Where it goes.
    pub url: String,
}

/// Why an account reports no readable limits (`ServerProviderUsageLimits.unavailable`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UnavailableLimits {
    /// `unsupported` or `probeFailed`.
    pub reason: String,
    /// The provider's words, when it has any.
    pub message: Option<String>,
}

/// An account's usage limits (`ServerProviderUsageLimits`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageLimits {
    /// When the server last read them, in Unix milliseconds.
    #[serde(default, rename = "checkedAt", deserialize_with = "instant")]
    pub checked_at_ms: Option<i64>,
    /// The windows, in the provider's order.
    #[serde(default, deserialize_with = "lenient_list")]
    pub windows: Vec<LimitWindow>,
    /// A $0 monthly spend cap has no percentage, so it cannot be a window.
    #[serde(default)]
    pub zero_spend_cap: bool,
    /// Identifies the credential the limits were read with, for deduping accounts.
    #[serde(default)]
    pub credential_fingerprint: Option<String>,
    /// The reset credits the account holds.
    #[serde(default)]
    pub reset_credits: Option<ResetCredits>,
    /// The dashboard the provider's usage page links to.
    #[serde(default)]
    pub external_usage: Option<ExternalUsageLink>,
    /// Limits need usage access, and the user has not allowed it yet.
    #[serde(default)]
    pub needs_usage_access: bool,
    /// Why the account reports no readable limits.
    #[serde(default)]
    pub unavailable: Option<UnavailableLimits>,
}

impl UsageLimits {
    /// Whether the account's read failed or the provider has no limits to show, so the account
    /// earns no row (`limitsNotice` in `packages/shared/src/usageLimits.ts`).
    fn unreadable(&self) -> bool {
        match &self.unavailable {
            Some(unavailable)
                if unavailable.reason == "unsupported" || unavailable.reason == "probeFailed" =>
            {
                true
            }
            _ => self.windows.is_empty(),
        }
    }

    /// Whether `self` was read after `other`.
    fn newer_than(&self, other: &Self) -> bool {
        match (self.checked_at_ms, other.checked_at_ms) {
            (Some(mine), Some(theirs)) => mine > theirs,
            _ => false,
        }
    }
}

/// One account of a usage-limit source (`UsageLimitSourceAccount`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageLimitSourceAccount {
    /// The account's id within its source.
    pub id: String,
    /// The provider driver the account speaks for.
    pub driver: String,
    /// The account's email, when the source reads one.
    #[serde(default)]
    pub email: Option<String>,
    /// The account's plan, when the source reads one.
    #[serde(default)]
    pub plan: Option<String>,
    /// The workspace the account belongs to, when the source reads one.
    #[serde(default)]
    pub workspace_id: Option<String>,
    /// The models the account can run.
    #[serde(default)]
    pub models: Vec<String>,
    /// Its limits, as the source last read them.
    pub usage_limits: UsageLimits,
}

/// One quota window an HTTP source reports (`HttpQuotaWindow`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HttpQuotaWindow {
    /// The window's stable id.
    pub id: String,
    /// What the window measures.
    pub kind: String,
    /// What the window is called.
    pub label: String,
    /// How much is used, 0 to 100.
    pub used_percent: f64,
    /// When the window resets, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub resets_at: Option<i64>,
}

/// One account of an HTTP quota source (`HttpQuotaAccount`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HttpQuotaAccount {
    /// The account's id within its source.
    pub id: String,
    /// What the account is called.
    pub label: String,
    /// The provider instance the quota maps onto, when it maps onto one.
    #[serde(default)]
    pub provider_instance_id: Option<String>,
    /// The quota windows, in the source's order.
    #[serde(default, deserialize_with = "lenient_list")]
    pub windows: Vec<HttpQuotaWindow>,
}

/// What a usage-limit source is (`UsageLimitSourceSnapshot.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceKind {
    /// A CLI Proxy hub.
    #[default]
    #[serde(rename = "cliproxy")]
    Cliproxy,
    /// An HTTP quota endpoint.
    #[serde(rename = "http")]
    Http,
}

/// One usage-limit source as the server streams it (`UsageLimitSourceSnapshot`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageLimitSourceSnapshot {
    /// The source's id.
    pub id: String,
    /// What the source is.
    pub kind: SourceKind,
    /// What the source is called.
    pub label: String,
    /// Where the source came from, when it came from one.
    #[serde(default)]
    pub origin: Option<String>,
    /// The endpoint the source reads, when it reads one.
    #[serde(default)]
    pub endpoint: Option<String>,
    /// When the server last read the source, in Unix milliseconds.
    #[serde(default, rename = "checkedAt", deserialize_with = "instant")]
    pub checked_at_ms: Option<i64>,
    /// The hub accounts, for a `cliproxy` source.
    #[serde(default, deserialize_with = "lenient_list")]
    pub accounts: Vec<UsageLimitSourceAccount>,
    /// The quota accounts, for an `http` source.
    #[serde(default, deserialize_with = "lenient_list")]
    pub quota_accounts: Vec<HttpQuotaAccount>,
    /// The providers whose limits the source could not read.
    #[serde(default)]
    pub unread_providers: Vec<String>,
    /// Why the read failed, when it did.
    #[serde(default)]
    pub error: Option<String>,
}

/// Decodes the `usageLimitSources` list, skipping the entries this client cannot read
/// (`ForwardCompatibleArray`).
#[must_use]
pub fn decode_usage_limit_sources(value: Option<&Value>) -> Vec<UsageLimitSourceSnapshot> {
    value
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Where a limit account lives, and how its reset credits are redeemed.
#[derive(Debug, Clone, PartialEq)]
pub enum LimitAccountSource {
    /// A provider instance.
    Provider {
        /// The instance's id.
        instance_id: String,
    },
    /// An account of a usage-limit source.
    Hub {
        /// The source's id.
        source_id: String,
    },
}

/// One account's limits, pooled under its driver for display (`LimitAccount`).
#[derive(Debug, Clone, PartialEq)]
pub struct LimitAccount {
    /// The key the account dedupes under: `driver:email`, `driver:credential:<fingerprint>`,
    /// each optionally suffixed with the workspace, or the row fallback.
    pub key: String,
    /// The provider driver (`claudeAgent`, `codex`, ...).
    pub driver: String,
    /// What the server calls the account.
    pub display_name: Option<String>,
    /// The account's email, when it has one.
    pub email: Option<String>,
    /// The account's plan, when it has one.
    pub plan: Option<String>,
    /// Where the account lives.
    pub source: LimitAccountSource,
    /// How to redeem the account's next reset credit, when it has one to redeem.
    pub redeem: Option<ConsumeResetCreditInput>,
    /// Its limits, as the server last reported them.
    pub limits: UsageLimits,
}

/// The key two reports of the same account share, or `None` when nothing identifies it
/// (`accountKey` in `packages/shared/src/usageLimits.ts`).
fn account_key(
    driver: &str,
    email: Option<&str>,
    limits: &UsageLimits,
    workspace_id: Option<&str>,
) -> Option<String> {
    let email = email
        .map(str::trim)
        .filter(|email| !email.is_empty())
        .map(str::to_lowercase);
    let base = email.map(|email| format!("{driver}:{email}")).or_else(|| {
        limits
            .credential_fingerprint
            .as_deref()
            .map(|fingerprint| format!("{driver}:credential:{fingerprint}"))
    })?;
    Some(match workspace_id {
        Some(workspace) => format!("{base}:{workspace}"),
        None => base,
    })
}

/// Merges `account` into `accounts` under its key: the fresher limits win, the first identity
/// stays (`merge` in `collectLimitAccounts`).
fn merge_account(accounts: &mut Vec<LimitAccount>, account: LimitAccount) {
    if let Some(held) = accounts.iter_mut().find(|held| held.key == account.key) {
        if account.limits.newer_than(&held.limits) {
            held.limits = account.limits;
        }
        if held.redeem.is_none() {
            held.redeem = account.redeem;
        }
        if held.display_name.is_none() {
            held.display_name = account.display_name;
        }
        if held.email.is_none() {
            held.email = account.email;
        }
        if held.plan.is_none() {
            held.plan = account.plan;
        }
        return;
    }
    accounts.push(account);
}

/// The host of an endpoint URL, without scheme, port or path; `None` when it has none.
fn endpoint_host(endpoint: &str) -> Option<String> {
    let after_scheme = endpoint
        .split_once("://")
        .map_or(endpoint, |(_, rest)| rest);
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(rest) => rest.split(']').next()?.to_owned(),
        None => authority
            .rsplit_once('@')
            .map_or_else(|| authority.to_owned(), |(_, host)| host.to_owned())
            .split(':')
            .next()
            .unwrap_or_default()
            .to_owned(),
    };
    if host.is_empty() {
        None
    } else {
        Some(host.to_lowercase())
    }
}

/// Whether the host names the machine itself, so the endpoint adds nothing to an identity
/// (`hubIdentity` in `packages/shared/src/usageLimits.ts`).
fn local_host(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host.starts_with("127.")
        || host == "::1"
        || host == "0.0.0.0"
        || host == "::"
        || host == "*"
}

/// The identity a hub source's accounts share: its endpoint when it reaches another machine,
/// else the source's own id.
fn hub_identity(source: &UsageLimitSourceSnapshot) -> String {
    source
        .endpoint
        .as_deref()
        .and_then(endpoint_host)
        .filter(|host| !local_host(host))
        .unwrap_or_else(|| source.id.clone())
}

/// The account name a hub shows for an account with no email: its id without `.json`
/// (`hubAccountName`).
fn hub_account_name(account_id: &str) -> String {
    match account_id.len().checked_sub(5) {
        Some(cut) if account_id[cut..].eq_ignore_ascii_case(".json") => {
            account_id[..cut].to_owned()
        }
        _ => account_id.to_owned(),
    }
}

/// Whether the provider is enabled, installed and available (`providersWithLimits` and
/// `isProviderAvailable`).
fn provider_available(provider: &Value) -> bool {
    provider.get("enabled").and_then(Value::as_bool) == Some(true)
        && provider.get("installed").and_then(Value::as_bool) != Some(false)
        && provider.get("availability").and_then(Value::as_str) != Some("unavailable")
}

/// One native provider row, when it earns a limit account.
fn native_account(provider: &Value) -> Option<LimitAccount> {
    let field = |key: &str| provider.get(key).and_then(Value::as_str);
    if !provider_available(provider) {
        return None;
    }
    let instance_id = field("instanceId")?;
    let driver = field("driver")?;
    let limits: UsageLimits = serde_json::from_value(provider.get("usageLimits")?.clone()).ok()?;
    if limits.unreadable() {
        return None;
    }
    let email = provider
        .get("auth")
        .and_then(|auth| auth.get("email"))
        .and_then(Value::as_str);
    let workspace_id = provider
        .get("auth")
        .and_then(|auth| auth.get("workspaceId"))
        .and_then(Value::as_str);
    let key = account_key(driver, email, &limits, workspace_id)
        .unwrap_or_else(|| format!("instance:{instance_id}"));
    Some(LimitAccount {
        key,
        driver: driver.to_owned(),
        display_name: field("displayName")
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
        email: email.map(str::to_owned),
        plan: provider
            .get("auth")
            .and_then(|auth| auth.get("label"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        source: LimitAccountSource::Provider {
            instance_id: instance_id.to_owned(),
        },
        redeem: Some(ConsumeResetCreditInput::Instance {
            instance_id: instance_id.to_owned(),
            credit_id: None,
        }),
        limits,
    })
}

/// Collects the limit accounts of this environment: every enabled native provider with readable
/// limits, plus every readable hub account, merged by the key they share
/// (`collectLimitAccounts`, single environment).
#[must_use]
pub fn collect_limit_accounts(
    providers: &[Value],
    sources: &[UsageLimitSourceSnapshot],
) -> Vec<LimitAccount> {
    let mut accounts: Vec<LimitAccount> = Vec::new();
    for provider in providers {
        if let Some(account) = native_account(provider) {
            merge_account(&mut accounts, account);
        }
    }
    for source in sources {
        let identity = hub_identity(source);
        for entry in &source.accounts {
            let limits = entry.usage_limits.clone();
            if limits.unreadable() {
                continue;
            }
            let key = account_key(
                &entry.driver,
                entry.email.as_deref(),
                &limits,
                entry.workspace_id.as_deref(),
            )
            .unwrap_or_else(|| {
                format!(
                    "{identity}:{}{}",
                    entry.id,
                    entry
                        .workspace_id
                        .as_ref()
                        .map_or_else(String::new, |workspace| format!(":{workspace}"))
                )
            });
            merge_account(
                &mut accounts,
                LimitAccount {
                    key,
                    driver: entry.driver.clone(),
                    display_name: if entry
                        .email
                        .as_deref()
                        .is_some_and(|email| !email.trim().is_empty())
                    {
                        None
                    } else {
                        Some(hub_account_name(&entry.id))
                    },
                    email: entry.email.clone(),
                    plan: entry.plan.clone(),
                    source: LimitAccountSource::Hub {
                        source_id: source.id.clone(),
                    },
                    redeem: limits.reset_credits.as_ref().and_then(|credits| {
                        credits.next_credit_id.as_ref().map(|credit_id| {
                            ConsumeResetCreditInput::Source {
                                source_id: source.id.clone(),
                                account_id: entry.id.clone(),
                                credit_id: Some(credit_id.clone()),
                            }
                        })
                    }),
                    limits,
                },
            );
        }
    }
    accounts
}

/// What a member of a pooled window contributes (`LimitPoolMember`).
#[derive(Debug, Clone, PartialEq)]
pub struct LimitPoolMember {
    /// The account the member belongs to.
    pub account: LimitAccount,
    /// The window the account reported.
    pub window: LimitWindow,
    /// How much of the window this member spent, before any weekly compensation.
    pub refill_percent: f64,
}

/// One pooled window of a driver (`LimitPoolWindow`).
#[derive(Debug, Clone, PartialEq)]
pub struct LimitPoolWindow {
    /// The pool's key for the window: the window id, or the pool key for a `codex` window.
    pub id: String,
    /// What the window measures.
    pub kind: String,
    /// What the window is called.
    pub label: String,
    /// The members, in account order.
    pub members: Vec<LimitPoolMember>,
    /// The plan-weighted mean of the members' used percents, rounded.
    pub used_percent: u32,
    /// What is left of the pool, rounded.
    pub remaining_percent: u32,
    /// The earliest member reset, in Unix milliseconds, when any member names one.
    pub resets_at: Option<i64>,
}

/// One driver's pooled accounts and windows (`LimitPool`).
#[derive(Debug, Clone, PartialEq)]
pub struct LimitPool {
    /// The driver every member speaks for.
    pub driver: String,
    /// The accounts, in display order.
    pub accounts: Vec<LimitAccount>,
    /// The pooled windows, in kind order.
    pub windows: Vec<LimitPoolWindow>,
}

/// Codex plans weight a session or weekly window; Claude plans weight the session one only.
fn plan_capacity(account: &LimitAccount, kind: &str) -> Option<u32> {
    let plan = account.plan.as_deref()?;
    if account.driver == "codex" && (kind == "session" || kind == "weekly") {
        return match plan {
            "ChatGPT Plus Subscription" => Some(1),
            "ChatGPT Pro 100 Subscription" => Some(5),
            "ChatGPT Pro 200 Subscription" => Some(20),
            _ => None,
        };
    }
    if account.driver == "claudeAgent" && kind == "session" {
        return match plan {
            "Pro" => Some(1),
            "Max" => Some(5),
            "Ultra" => Some(20),
            _ => None,
        };
    }
    None
}

/// Codex window ids name slots, so its windows pool by kind; other drivers' ids identify distinct
/// allowances (`poolKey`).
fn pool_key(driver: &str, window: &LimitWindow) -> String {
    if driver == "codex" {
        window.kind.clone()
    } else {
        format!("{}:{}", window.kind, window.id)
    }
}

/// Rounds a percent to a whole number the way the web rounds it, without a lossy cast.
fn percent(value: f64) -> u32 {
    let rounded = value.round().clamp(0.0, 100.0);
    (0u32..=100)
        .find(|percent| f64::from(*percent) >= rounded)
        .unwrap_or(100)
}

/// The order kinds sort in (`WINDOW_KIND_ORDER`).
fn kind_order(kind: &str) -> u8 {
    match kind {
        "session" => 0,
        "weekly" => 1,
        "monthly" => 2,
        _ => 3,
    }
}

/// The name an account sorts by.
fn account_sort_name(account: &LimitAccount) -> String {
    account
        .display_name
        .as_deref()
        .or(account.email.as_deref())
        .unwrap_or(account.key.as_str())
        .to_lowercase()
}

/// Pools accounts by driver and their windows by pool key, weighting each member by its plan's
/// capacity when every member's plan is known (`collectLimitPools`, single environment; the
/// weekly-refill compensation and pace analysis of the web are left out).
#[must_use]
pub fn collect_limit_pools(accounts: &[LimitAccount]) -> Vec<LimitPool> {
    let mut drivers: Vec<String> = Vec::new();
    let mut by_driver: Vec<Vec<LimitAccount>> = Vec::new();
    for account in accounts {
        if let Some(index) = drivers.iter().position(|held| held == &account.driver) {
            by_driver[index].push(account.clone());
        } else {
            drivers.push(account.driver.clone());
            by_driver.push(vec![account.clone()]);
        }
    }
    drivers
        .iter()
        .zip(by_driver)
        .map(|(driver, mut members)| {
            members.sort_by(|left, right| {
                account_sort_name(left)
                    .cmp(&account_sort_name(right))
                    .then_with(|| left.key.cmp(&right.key))
            });
            let mut pooled: Vec<(String, Vec<LimitPoolMember>)> = Vec::new();
            for account in &members {
                for window in &account.limits.windows {
                    let mut key = pool_key(driver, window);
                    // A second window of the same pooled key pools under its own id.
                    if pooled.iter().any(|(_, members)| {
                        members.iter().any(|member| {
                            member.account.key == account.key && member.window.id == window.id
                        })
                    }) {
                        key = format!("{}:{}", window.kind, window.id);
                    }
                    match pooled.iter_mut().find(|(held, _)| *held == key) {
                        Some((_, members)) => members.push(LimitPoolMember {
                            account: account.clone(),
                            window: window.clone(),
                            refill_percent: window.used_percent,
                        }),
                        None => pooled.push((
                            key,
                            vec![LimitPoolMember {
                                account: account.clone(),
                                window: window.clone(),
                                refill_percent: window.used_percent,
                            }],
                        )),
                    }
                }
            }
            let mut windows: Vec<LimitPoolWindow> = pooled
                .into_iter()
                .map(|(key, members)| {
                    let first = members
                        .first()
                        .map_or_else(String::new, |member| member.window.id.clone());
                    let kind = members
                        .first()
                        .map_or_else(String::new, |member| member.window.kind.clone());
                    let label = members
                        .first()
                        .map_or_else(String::new, |member| member.window.label.clone());
                    let capacities: Option<Vec<u32>> = members
                        .iter()
                        .map(|member| plan_capacity(&member.account, &kind))
                        .collect();
                    let weights: Vec<u32> = capacities.unwrap_or_else(|| vec![1; members.len()]);
                    let total: u32 = weights.iter().sum();
                    let total = if total == 0 { 1 } else { total };
                    let mut weighted: Vec<f64> = members
                        .iter()
                        .zip(&weights)
                        .map(|(member, weight)| member.window.used_percent * f64::from(*weight))
                        .collect();
                    weighted.sort_by(f64::total_cmp);
                    let used: f64 = weighted.iter().sum::<f64>() / f64::from(total);
                    let resets_at = members
                        .iter()
                        .filter_map(|member| member.window.resets_at)
                        .min();
                    LimitPoolWindow {
                        id: if *driver == "codex" { key } else { first },
                        kind,
                        label,
                        members,
                        used_percent: percent(used),
                        remaining_percent: percent(100.0 - used),
                        resets_at,
                    }
                })
                .collect();
            windows.sort_by_key(|window| kind_order(&window.kind));
            LimitPool {
                driver: driver.clone(),
                accounts: members,
                windows,
            }
        })
        .collect()
}

/// One HTTP quota source with its quota accounts (`collectHttpQuotaSources`, single environment).
#[derive(Debug, Clone, PartialEq)]
pub struct HttpQuotaSource {
    /// The source's key: its id within this environment.
    pub key: String,
    /// The source's id.
    pub id: String,
    /// What the source is called.
    pub label: String,
    /// Where the source came from, when it came from one.
    pub origin: Option<String>,
    /// The endpoint the source reads.
    pub endpoint: Option<String>,
    /// When the server last read the source, in Unix milliseconds.
    pub checked_at_ms: Option<i64>,
    /// The quota accounts, in the source's order.
    pub accounts: Vec<HttpQuotaAccount>,
}

/// Collects the HTTP quota sources worth showing: `http` sources with quota accounts.
#[must_use]
pub fn collect_http_quota_sources(sources: &[UsageLimitSourceSnapshot]) -> Vec<HttpQuotaSource> {
    sources
        .iter()
        .filter(|source| source.kind == SourceKind::Http && !source.quota_accounts.is_empty())
        .map(|source| HttpQuotaSource {
            key: source.id.clone(),
            id: source.id.clone(),
            label: source.label.clone(),
            origin: source.origin.clone(),
            endpoint: source.endpoint.clone(),
            checked_at_ms: source.checked_at_ms,
            accounts: source.quota_accounts.clone(),
        })
        .collect()
}

/// Collects the external usage links of the enabled providers with authenticated limits, deduped
/// by URL (`collectExternalUsageLinks`, single environment).
#[must_use]
pub fn collect_external_usage_links(providers: &[Value]) -> Vec<ExternalUsageLink> {
    let mut links: Vec<ExternalUsageLink> = Vec::new();
    for provider in providers {
        if !provider_available(provider) {
            continue;
        }
        let authenticated = provider
            .get("auth")
            .and_then(|auth| auth.get("status"))
            .and_then(Value::as_str)
            == Some("authenticated");
        if !authenticated {
            continue;
        }
        let Some(external) = provider
            .get("usageLimits")
            .and_then(|limits| limits.get("externalUsage"))
        else {
            continue;
        };
        let Ok(link) = serde_json::from_value::<ExternalUsageLink>(external.clone()) else {
            continue;
        };
        if !links.iter().any(|held| held.url == link.url) {
            links.push(link);
        }
    }
    links
}

/// How a reset credit is redeemed (`ProviderConsumeResetCreditInput`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(untagged)]
pub enum ConsumeResetCreditInput {
    /// Redeem through a provider instance.
    Instance {
        /// The instance's id.
        #[serde(rename = "instanceId")]
        instance_id: String,
        /// The credit to redeem, when the instance names one.
        #[serde(rename = "creditId", skip_serializing_if = "Option::is_none")]
        credit_id: Option<String>,
    },
    /// Redeem through a usage-limit source's account.
    Source {
        /// The source's id.
        #[serde(rename = "sourceId")]
        source_id: String,
        /// The account's id within the source.
        #[serde(rename = "accountId")]
        account_id: String,
        /// The credit to redeem.
        #[serde(rename = "creditId", skip_serializing_if = "Option::is_none")]
        credit_id: Option<String>,
    },
}

/// What redeeming a reset credit came to (`ProviderConsumeResetCreditOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConsumeResetCreditOutcome {
    /// A credit was consumed and the quota reset.
    #[serde(rename = "reset")]
    Reset,
    /// There was nothing to reset.
    #[serde(rename = "nothingToReset")]
    NothingToReset,
    /// The account holds no credit.
    #[serde(rename = "noCredit")]
    NoCredit,
    /// The credit was already redeemed elsewhere.
    #[serde(rename = "alreadyRedeemed")]
    AlreadyRedeemed,
    /// An outcome this client does not know yet.
    #[default]
    #[serde(other)]
    Unknown,
}

/// The answer to `provider.consumeResetCredit` (`ProviderConsumeResetCreditResult`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConsumeResetCreditResult {
    /// What the redemption came to.
    pub outcome: ConsumeResetCreditOutcome,
    /// A warning the provider attaches, when it has one.
    pub warning: Option<String>,
}

/// `provider.consumeResetCredit`: redeems one of the account's reset credits.
pub async fn consume_reset_credit(
    client: &T3Client,
    input: &ConsumeResetCreditInput,
) -> Result<ConsumeResetCreditResult, ClientError> {
    let payload = serde_json::to_value(input)
        .map_err(|error| ClientError::decode("consume reset credit input", error))?;
    let value = client
        .connection()
        .call("provider.consumeResetCredit", payload)
        .await?;
    serde_json::from_value(value)
        .map_err(|error| ClientError::decode("consume reset credit", error))
}

/// An ISO instant as Unix milliseconds; one this client cannot read is `None`, not a failure.
fn instant<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    let raw = Option::<Value>::deserialize(deserializer)?;
    Ok(raw
        .as_ref()
        .and_then(Value::as_str)
        .and_then(|raw| DateTimeUtc::parse(raw).ok())
        .map(DateTimeUtc::epoch_millis))
}

/// Decodes a list entry by entry, keeping the entries this client can read.
fn lenient_list<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: DeserializeOwned,
{
    let values = Option::<Vec<Value>>::deserialize(deserializer)?.unwrap_or_default();
    Ok(values
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn window(id: &str, kind: &str, used: f64) -> Value {
        json!({ "id": id, "kind": kind, "label": format!("{kind} limit"), "usedPercent": used })
    }

    fn provider(instance_id: &str, driver: &str, email: Option<&str>, used: f64) -> Value {
        json!({
            "instanceId": instance_id,
            "driver": driver,
            "displayName": driver,
            "enabled": true,
            "installed": true,
            "auth": { "status": "authenticated", "email": email, "label": "Pro" },
            "usageLimits": {
                "checkedAt": "2026-12-08T09:00:00.000Z",
                "windows": [window("primary", "session", used)],
            },
        })
    }

    fn snapshot(id: &str, kind: &str, accounts: &[Value]) -> UsageLimitSourceSnapshot {
        serde_json::from_value(json!({
            "id": id,
            "kind": kind,
            "label": id,
            "checkedAt": "2026-12-08T09:00:00.000Z",
            "accounts": accounts,
        }))
        .expect("a readable snapshot")
    }

    fn hub_account(id: &str, driver: &str, email: Option<&str>, used: f64) -> Value {
        json!({
            "id": id,
            "driver": driver,
            "email": email,
            "usageLimits": {
                "checkedAt": "2026-12-08T09:00:00.000Z",
                "windows": [window("primary", "session", used)],
            },
        })
    }

    #[test]
    fn snapshots_decode_leniently_and_skip_what_they_cannot_read() {
        let value = json!([
            {
                "id": "hub", "kind": "cliproxy", "label": "Hub",
                "accounts": [
                    hub_account("a.json", "claudeAgent", Some("a@example.com"), 10.0),
                    { "id": "broken", "driver": 42 },
                ],
            },
            { "id": "future", "kind": "someNewKind", "label": "Future" },
            {
                "id": "quota", "kind": "http", "label": "Quota",
                "quotaAccounts": [
                    { "id": "q", "label": "Q", "windows": [
                        { "id": "daily", "kind": "daily", "label": "Daily", "usedPercent": 5 } ] },
                ],
            },
        ]);
        let sources = decode_usage_limit_sources(Some(&value));
        assert_eq!(sources.len(), 2, "the unknown kind is skipped");
        assert_eq!(
            sources[0].accounts.len(),
            1,
            "the broken account is skipped"
        );
        assert_eq!(sources[1].quota_accounts[0].windows[0].kind, "daily");
        assert!(decode_usage_limit_sources(None).is_empty());
    }

    #[test]
    fn accounts_merge_by_email_and_keep_the_fresher_limits() {
        let native = provider("claude", "claudeAgent", Some("Same@Example.com"), 10.0);
        let mut hub_source = snapshot(
            "hub",
            "cliproxy",
            &[hub_account(
                "same.json",
                "claudeAgent",
                Some("same@example.com"),
                40.0,
            )],
        );
        hub_source.accounts[0].usage_limits.checked_at_ms = Some(
            DateTimeUtc::parse("2026-12-08T10:00:00.000Z")
                .expect("parses")
                .epoch_millis(),
        );
        let accounts = collect_limit_accounts(&[native], &[hub_source]);
        assert_eq!(accounts.len(), 1, "the same email is one account");
        assert_eq!(
            accounts[0].limits.windows[0].used_percent, 40.0,
            "fresher wins"
        );
        assert_eq!(
            accounts[0].source,
            LimitAccountSource::Provider {
                instance_id: "claude".to_owned(),
            },
            "the first identity stays"
        );

        let two = collect_limit_accounts(
            &[provider(
                "claude",
                "claudeAgent",
                Some("a@example.com"),
                1.0,
            )],
            &[snapshot(
                "hub",
                "cliproxy",
                &[hub_account(
                    "b.json",
                    "claudeAgent",
                    Some("b@example.com"),
                    2.0,
                )],
            )],
        );
        assert_eq!(two.len(), 2, "different emails stay apart");
    }

    #[test]
    fn unreadable_and_unavailable_accounts_earn_no_row() {
        let mut disabled = provider("claude", "claudeAgent", Some("a@example.com"), 1.0);
        disabled["enabled"] = json!(false);
        let mut unavailable = provider("codex", "codex", Some("c@example.com"), 1.0);
        unavailable["usageLimits"]["unavailable"] = json!({ "reason": "probeFailed" });
        let accounts = collect_limit_accounts(
            &[disabled, unavailable],
            &[snapshot(
                "hub",
                "cliproxy",
                &[json!({
                    "id": "empty", "driver": "claudeAgent",
                    "usageLimits": { "checkedAt": "2026-12-08T09:00:00.000Z", "windows": [] },
                })],
            )],
        );
        assert!(accounts.is_empty());
    }

    #[test]
    fn pools_group_by_driver_and_weight_members_by_plan() {
        let mut pro = provider("claude-pro", "claudeAgent", Some("pro@example.com"), 20.0);
        pro["auth"]["label"] = json!("Pro");
        let mut max = provider("claude-max", "claudeAgent", Some("max@example.com"), 60.0);
        max["auth"]["label"] = json!("Max");
        let pools = collect_limit_pools(&collect_limit_accounts(&[pro, max], &[]));
        assert_eq!(pools.len(), 1);
        assert_eq!(pools[0].driver, "claudeAgent");
        assert_eq!(pools[0].accounts.len(), 2);
        assert_eq!(pools[0].windows.len(), 1);
        // Pro weighs 1, Max weighs 5: (20 + 300) / 6 = 53.3 -> 53.
        assert_eq!(pools[0].windows[0].used_percent, 53);
        assert_eq!(pools[0].windows[0].remaining_percent, 47);

        let codex = json!({
            "instanceId": "codex", "driver": "codex", "enabled": true, "installed": true,
            "auth": { "status": "authenticated" },
            "usageLimits": { "checkedAt": "2026-12-08T09:00:00.000Z", "windows": [
                window("primary", "session", 10.0), window("secondary", "session", 30.0) ] },
        });
        let pools = collect_limit_pools(&collect_limit_accounts(&[codex], &[]));
        assert_eq!(
            pools[0].windows.len(),
            1,
            "codex session windows pool by kind"
        );
        assert_eq!(pools[0].windows[0].id, "session");
        assert_eq!(pools[0].windows[0].used_percent, 20);
    }

    #[test]
    fn http_quota_sources_and_external_links_collect() {
        let sources = [snapshot("quota", "http", &[])];
        let mut quota = sources[0].clone();
        quota.quota_accounts =
            vec![serde_json::from_value(json!({
            "id": "q", "label": "Q",
            "windows": [{ "id": "daily", "kind": "daily", "label": "Daily", "usedPercent": 5 }],
        })).expect("a quota account")];
        let collected = collect_http_quota_sources(&[quota]);
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].key, "quota");
        assert_eq!(collected[0].accounts.len(), 1);

        let mut second = provider("claude-2", "claudeAgent", Some("b@example.com"), 1.0);
        second["usageLimits"]["externalUsage"] =
            json!({ "label": "Usage", "url": "https://usage.example.com" });
        let mut first = provider("claude", "claudeAgent", Some("a@example.com"), 1.0);
        first["usageLimits"]["externalUsage"] =
            json!({ "label": "Usage", "url": "https://usage.example.com" });
        let links = collect_external_usage_links(&[first.clone(), second, first]);
        assert_eq!(links.len(), 1, "deduped by URL");
        assert_eq!(links[0].url, "https://usage.example.com");
    }

    #[test]
    fn hub_account_names_drop_the_json_suffix() {
        assert_eq!(hub_account_name("work.json"), "work");
        assert_eq!(hub_account_name("work"), "work");
    }

    #[test]
    fn local_endpoints_do_not_name_an_identity() {
        let mut source = snapshot("hub", "cliproxy", &[]);
        source.endpoint = Some("http://127.0.0.1:8317".to_owned());
        assert_eq!(hub_identity(&source), "hub");
        source.endpoint = Some("https://boat.tail1234.ts.net".to_owned());
        assert_eq!(hub_identity(&source), "boat.tail1234.ts.net");
    }

    #[test]
    fn consume_inputs_serialize_their_wire_shapes() {
        assert_eq!(
            serde_json::to_value(ConsumeResetCreditInput::Instance {
                instance_id: "codex".to_owned(),
                credit_id: None,
            })
            .expect("encodes"),
            json!({ "instanceId": "codex" })
        );
        assert_eq!(
            serde_json::to_value(ConsumeResetCreditInput::Source {
                source_id: "hub".to_owned(),
                account_id: "a.json".to_owned(),
                credit_id: Some("c1".to_owned()),
            })
            .expect("encodes"),
            json!({ "sourceId": "hub", "accountId": "a.json", "creditId": "c1" })
        );
        let result: ConsumeResetCreditResult =
            serde_json::from_value(json!({ "outcome": "reset" })).expect("decodes");
        assert_eq!(result.outcome, ConsumeResetCreditOutcome::Reset);
        let unknown: ConsumeResetCreditResult =
            serde_json::from_value(json!({ "outcome": "somethingNew" })).expect("decodes");
        assert_eq!(unknown.outcome, ConsumeResetCreditOutcome::Unknown);
    }
}

#[cfg(test)]
mod wire_instants {
    use super::*;

    /// The wire spells these fields `checkedAt` and `expiresAt`, not the camelCase of the Rust
    /// names (`checkedAtMs`, `expiresAtMs`); a missing rename would silently default every
    /// instant to `None`.
    #[test]
    fn instants_read_their_iso_wire_strings() {
        let limits: UsageLimits = serde_json::from_value(serde_json::json!({
            "checkedAt": "2026-12-08T09:00:00.000Z",
        }))
        .expect("readable");
        assert_eq!(
            limits.checked_at_ms,
            Some(
                DateTimeUtc::parse("2026-12-08T09:00:00.000Z")
                    .expect("parses")
                    .epoch_millis()
            ),
        );
    }
}
