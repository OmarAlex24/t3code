//! Settings → Secrets (`SecretsSettings.tsx`, `SecretProviderDialog.logic.ts`): the secret
//! providers a server's settings name, the 1Password draft the dialog checks, and what reads
//! from a provider. Only names and accounts are shown; secret values never reach a client.

use serde_json::{Map, Value, json};
use t3_contracts::server::ServerConfig;

/// The kind the dialog adds (`one_password`).
pub const ONE_PASSWORD: &str = "one_password";
/// `SecretProviderLabel`'s and `SecretProviderSlug`'s length cap.
const LABEL_MAX: usize = 64;
/// `OnePasswordAccount`'s length cap.
const ACCOUNT_MAX: usize = 253;

/// Whether the server enables secret providers (`hasFeatureFlag(config, "secretProviders")`),
/// which shows the Secrets page, its navigation row and its search results.
#[must_use]
pub fn enabled(config: Option<&ServerConfig>) -> bool {
    config
        .and_then(|config| config.feature_flags.as_ref())
        .and_then(|flags| flags.secret_providers)
        == Some(true)
}

/// Whether settings patches may carry `secretProviders` (`secretProviderSettings`); older
/// servers drop the key.
#[must_use]
pub fn settings_supported(config: &ServerConfig) -> bool {
    config.secret_provider_settings == Some(true)
}

/// One configured provider (`SecretProviderConfig`), classified (`classifySecretProvider`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretProviderRow {
    /// Its id, the settings key.
    pub id: String,
    /// Its name.
    pub label: String,
    /// Its kind as stored.
    pub kind: String,
    /// A 1Password provider's account; `None` for a kind or config this client cannot read.
    pub account: Option<String>,
}

/// The providers `settings.secretProviders` holds, in its order.
#[must_use]
pub fn providers(settings: &Map<String, Value>) -> Vec<SecretProviderRow> {
    settings
        .get("secretProviders")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(id, provider)| {
            let kind = provider.get("kind")?.as_str()?.to_owned();
            let label = provider.get("label")?.as_str()?.to_owned();
            let account = (kind == ONE_PASSWORD)
                .then(|| provider.pointer("/config/account")?.as_str())
                .flatten()
                .filter(|account| account_problem(account).is_none())
                .map(str::to_owned);
            Some(SecretProviderRow {
                id: id.clone(),
                label,
                kind,
                account,
            })
        })
        .collect()
}

const REDACTED_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

/// `redactedPlaceholder`: as many look-alike characters as `value` has, the same for the same
/// value, keeping `@ . - _` so an address still reads as one.
#[must_use]
pub fn redacted_placeholder(value: &str) -> String {
    let mut state: u32 = 0x811c_9dc5;
    for unit in value.encode_utf16() {
        state ^= u32::from(unit);
        state = state.wrapping_mul(0x0100_0193);
    }
    let mut next = || {
        state = (state ^ (state >> 13)).wrapping_mul(0x85eb_ca6b);
        state = (state ^ (state >> 16)).wrapping_mul(0xc2b2_ae35);
        // `Math.abs` of the signed 32-bit value, as the web reads it.
        let signed = i64::from(i32::from_ne_bytes(state.to_ne_bytes()));
        let index = usize::try_from(signed.unsigned_abs() % 31).unwrap_or(0);
        char::from(REDACTED_ALPHABET[index])
    };
    value
        .chars()
        .map(|c| match c {
            '@' | '.' | '-' | '_' => c,
            _ => next(),
        })
        .collect()
}

/// The dialog's fields (`SecretProviderDraft`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretProviderDraft {
    /// The name.
    pub name: String,
    /// The 1Password account.
    pub account: String,
}

/// What the dialog adds or edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftTarget {
    /// A new provider.
    Add,
    /// The provider of this id.
    Edit(String),
}

/// Why a draft cannot be saved, one message per field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftIssues {
    /// The name's problem.
    pub name: Option<String>,
    /// The account's problem.
    pub account: Option<String>,
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn account_problem(account: &str) -> Option<String> {
    let mut chars = account.chars();
    let pattern = chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if utf16_len(account) > ACCOUNT_MAX {
        Some(format!(
            "Expected a value with a length of at most {ACCOUNT_MAX}"
        ))
    } else if !pattern {
        Some("1Password account must be a shorthand, sign-in address, or ID with no spaces.".into())
    } else {
        None
    }
}

fn is_slug(slug: &str) -> bool {
    let mut chars = slug.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        && slug.len() <= LABEL_MAX
}

/// `secretProviderIdFromName`: the name as a stable slug, `None` without a Latin letter or digit.
#[must_use]
pub fn id_from_name(name: &str) -> Option<String> {
    let lower = name.to_lowercase();
    let mut slug = String::new();
    let mut dash = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if dash && !slug.is_empty() {
                slug.push('-');
            }
            dash = false;
            slug.push(c);
        } else {
            dash = true;
        }
    }
    let cut: String = slug.chars().take(LABEL_MAX).collect();
    let cut = cut.trim_end_matches('-').to_owned();
    is_slug(&cut).then_some(cut)
}

/// `fallbackSecretProviderId`: the first free `one-password`, `one-password-2`, ...
#[must_use]
pub fn fallback_id(existing: &[String]) -> String {
    // One more candidate than there are ids, so one is free.
    (1..=existing.len() + 1)
        .map(|n| {
            if n == 1 {
                "one-password".to_owned()
            } else {
                format!("one-password-{n}")
            }
        })
        .find(|id| !existing.contains(id))
        .unwrap_or_default()
}

/// `secretProviderFromDraft`: the provider's id and its `SecretProviderConfig`, or each field
/// that blocks it.
pub fn provider_from_draft(
    draft: &SecretProviderDraft,
    existing: &[String],
    target: &DraftTarget,
) -> Result<(String, Value), DraftIssues> {
    let label = draft.name.trim();
    let account = draft.account.trim();
    let mut issues = DraftIssues::default();
    if label.is_empty() {
        issues.name = Some("Enter a name.".to_owned());
    } else if utf16_len(label) > LABEL_MAX {
        issues.name = Some(format!(
            "Expected a value with a length of at most {LABEL_MAX}"
        ));
    }
    if account.is_empty() {
        issues.account = Some("Enter the 1Password account.".to_owned());
    } else {
        issues.account = account_problem(account);
    }
    let mut id = None;
    if issues.name.is_none() {
        match target {
            DraftTarget::Edit(edited) => id = Some(edited.clone()),
            DraftTarget::Add => {
                let candidate = id_from_name(label).unwrap_or_else(|| fallback_id(existing));
                if existing.contains(&candidate) {
                    issues.name = Some("A secret provider with this name exists.".to_owned());
                } else {
                    id = Some(candidate);
                }
            }
        }
    }
    match id {
        Some(id) if issues.account.is_none() => Ok((
            id,
            json!({ "kind": ONE_PASSWORD, "label": label, "config": { "account": account } }),
        )),
        _ => Err(issues),
    }
}

/// The `server.updateSettings` patch that writes one provider, or removes it with `None`.
#[must_use]
pub fn patch(id: &str, provider: Option<Value>) -> Map<String, Value> {
    let mut providers = Map::new();
    providers.insert(id.to_owned(), provider.unwrap_or(Value::Null));
    let mut patch = Map::new();
    patch.insert("secretProviders".to_owned(), Value::Object(providers));
    patch
}

/// Whether `value` is a `SecretReference` to `provider`.
fn references(value: &Value, provider: &str) -> bool {
    value.get("provider").and_then(Value::as_str) == Some(provider)
        && value.get("reference").and_then(Value::as_str).is_some()
}

/// The fields under `value` that hold a reference to `provider`, by their key path.
fn referencing_fields(value: &Value, provider: &str, path: &str, found: &mut Vec<String>) {
    if references(value, provider) {
        found.push(path.to_owned());
        return;
    }
    match value {
        Value::Object(fields) => {
            for (key, field) in fields {
                let next = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                referencing_fields(field, provider, &next, found);
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                referencing_fields(item, provider, &format!("{path}[{index}]"), found);
            }
        }
        _ => {}
    }
}

/// `secretProviderUses`: what reads from `provider`, one readable name per field, in settings
/// order: each provider instance's config fields and environment variables, then every other
/// setting that holds a reference to it.
#[must_use]
pub fn uses(settings: &Map<String, Value>, provider: &str) -> Vec<String> {
    let mut labels = Vec::new();
    for (instance_id, instance) in settings
        .get("providerInstances")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let owner = instance
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or(instance_id);
        let mut fields = Vec::new();
        if let Some(config) = instance.get("config") {
            referencing_fields(config, provider, "", &mut fields);
        }
        labels.extend(fields.into_iter().map(|field| format!("{owner} · {field}")));
        for variable in instance
            .get("environment")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let (Some(name), Some(value)) = (
                variable.get("name").and_then(Value::as_str),
                variable.get("value"),
            ) && references(value, provider)
            {
                labels.push(format!("{owner} · {name}"));
            }
        }
    }
    for (key, value) in settings {
        if key == "providerInstances" || key == "secretProviders" {
            continue;
        }
        let mut fields = Vec::new();
        referencing_fields(value, provider, "", &mut fields);
        labels.extend(fields.into_iter().map(|field| {
            if field.is_empty() {
                key.clone()
            } else {
                format!("{key} · {field}")
            }
        }));
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_slugs_its_name_and_checks_the_account() {
        let existing = vec!["personal".to_owned()];
        let added = provider_from_draft(
            &SecretProviderDraft {
                name: " Work Vault ".into(),
                account: "my.1password.com".into(),
            },
            &existing,
            &DraftTarget::Add,
        )
        .expect("valid");
        assert_eq!(added.0, "work-vault");
        assert_eq!(
            added.1,
            json!({ "kind": "one_password", "label": "Work Vault",
                    "config": { "account": "my.1password.com" } })
        );
        let taken = provider_from_draft(
            &SecretProviderDraft {
                name: "Personal".into(),
                account: "bad account".into(),
            },
            &existing,
            &DraftTarget::Add,
        )
        .expect_err("refused");
        assert_eq!(
            taken.name.as_deref(),
            Some("A secret provider with this name exists.")
        );
        assert!(taken.account.is_some_and(|text| text.contains("no spaces")));
        let empty = provider_from_draft(
            &SecretProviderDraft::default(),
            &existing,
            &DraftTarget::Add,
        )
        .expect_err("refused");
        assert_eq!(empty.name.as_deref(), Some("Enter a name."));
        assert_eq!(
            empty.account.as_deref(),
            Some("Enter the 1Password account.")
        );
        assert_eq!(id_from_name("Личный"), None);
        assert_eq!(fallback_id(&["one-password".into()]), "one-password-2");
    }

    #[test]
    fn redaction_keeps_separators_and_never_shows_the_value() {
        let redacted = redacted_placeholder("omar@my.1password.com");
        assert_eq!(
            redacted.chars().count(),
            "omar@my.1password.com".chars().count()
        );
        assert_eq!(redacted.find('@'), Some(4));
        assert_ne!(redacted, "omar@my.1password.com");
        assert_eq!(redacted, redacted_placeholder("omar@my.1password.com"));
    }

    #[test]
    fn uses_name_each_field_that_reads_from_the_provider() {
        let settings = json!({
            "providerInstances": { "codex": { "displayName": "Codex", "environment": [
                { "name": "OPENAI_API_KEY",
                  "value": { "provider": "personal", "reference": "op://v/i/f" } },
                { "name": "OTHER", "value": "plain" }
            ] } },
            "textGenerators": { "local": { "apiKey":
                { "provider": "personal", "reference": "op://v/i/k" } } },
            "secretProviders": { "personal": { "kind": "one_password", "label": "Personal",
                                               "config": { "account": "my" } } }
        });
        let settings = settings.as_object().expect("an object");
        assert_eq!(
            uses(settings, "personal"),
            ["Codex · OPENAI_API_KEY", "textGenerators · local.apiKey"]
        );
        let rows = providers(settings);
        assert_eq!(rows[0].account.as_deref(), Some("my"));
    }
}
