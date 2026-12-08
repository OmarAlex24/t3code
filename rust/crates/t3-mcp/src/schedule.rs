//! Shared scheduled-task schedule validation and webhook-secret persistence decisions.
//!
//! The RPC server and the MCP tools write the same `scheduled_tasks` rows. Keeping this logic here
//! stops the two write paths from disagreeing about what may enter `schedule_json` and where a
//! signing secret lives.

use serde_json::{Map, Value};

/// How the webhook signing secret column changes for one save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretPersistence {
    /// Store no secret (or clear the stored one).
    Clear,
    /// Keep the existing secret; used by edits that configure a signature without repeating it.
    Preserve,
    /// Store this new secret.
    Store(String),
}

fn object<'a>(value: &'a Value, what: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{what} must be an object."))
}

fn non_empty(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !text.trim().is_empty())
}

fn valid_time_of_day(value: &str) -> bool {
    let Some((hour, minute)) = value.split_once(':') else {
        return false;
    };
    !hour.is_empty()
        && hour.len() <= 2
        && minute.len() == 2
        && hour.bytes().all(|byte| byte.is_ascii_digit())
        && minute.bytes().all(|byte| byte.is_ascii_digit())
        && hour.parse::<u32>().is_ok_and(|hour| hour < 24)
        && minute.parse::<u32>().is_ok_and(|minute| minute < 60)
}

fn valid_weekdays(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Array(days)) => days
            .iter()
            .all(|day| day.as_i64().is_some_and(|day| (0..=6).contains(&day))),
        _ => false,
    }
}

/// Validates the TS `ScheduledTaskUpsertSchedule` wire shape this migration supports.
///
/// # Errors
/// A human-readable validation failure when the shape or signature configuration is invalid.
pub fn validate_schedule(schedule: &Value) -> Result<(), String> {
    let schedule_object = object(schedule, "schedule")?;
    let kind = schedule_object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "Missing or invalid type.".to_owned())?;
    match kind {
        "interval" => {
            let every_ms = schedule_object.get("everyMs").and_then(Value::as_i64);
            if every_ms.is_some_and(|value| value > 0 && value <= 86_400_000) {
                Ok(())
            } else {
                Err("Interval schedules need a positive everyMs of at most 1 day.".to_owned())
            }
        }
        "fixed_time" => {
            let valid_time = schedule_object
                .get("timeOfDay")
                .and_then(Value::as_str)
                .is_some_and(valid_time_of_day);
            if valid_time && valid_weekdays(schedule_object.get("weekdays")) {
                Ok(())
            } else {
                Err("Fixed-time schedules need timeOfDay as HH:MM and weekdays numbered 0 through 6.".to_owned())
            }
        }
        "once" => {
            if non_empty(schedule_object.get("runAt")) {
                Ok(())
            } else {
                Err("One-time schedules need runAt.".to_owned())
            }
        }
        "webhook" => validate_webhook_signature(schedule_object),
        _ => Err("Unknown schedule type.".to_owned()),
    }
}

#[allow(clippy::collapsible_if)]
fn validate_webhook_signature(schedule_object: &Map<String, Value>) -> Result<(), String> {
    let Some(signature) = schedule_object.get("signature") else {
        return Ok(());
    };
    if signature.is_null() {
        return Ok(());
    }
    let signature = object(signature, "schedule.signature")?;
    if !non_empty(signature.get("header")) {
        return Err("Webhook signature needs a header name.".to_owned());
    }
    if !matches!(
        signature.get("encoding").and_then(Value::as_str),
        Some("hex" | "base64")
    ) {
        return Err("Webhook signature encoding must be hex or base64.".to_owned());
    }
    if signature
        .get("prefix")
        .is_some_and(|value| !value.is_string())
    {
        return Err("Webhook signature prefix must be text.".to_owned());
    }
    if let Some(secret) = signature.get("secret") {
        if secret.is_null()
            || secret
                .as_str()
                .is_some_and(|secret| secret.trim().is_empty())
            || !secret.is_string()
        {
            return Err("Webhook signature secret must be non-empty text.".to_owned());
        }
    }
    if let Some(secret_ref) = signature.get("secretRef") {
        if secret_ref.is_null()
            || secret_ref
                .as_str()
                .is_some_and(|reference| reference.trim().is_empty())
            || !secret_ref.is_string()
        {
            return Err("Webhook signature secretRef must be non-empty text.".to_owned());
        }
    }
    Ok(())
}

/// The schedule safe to persist in `schedule_json`: signing configuration without either secret form.
#[must_use]
#[allow(clippy::collapsible_if)]
pub fn sanitized_schedule(schedule: &Value) -> Value {
    let Some(schedule_object) = schedule.as_object() else {
        return schedule.clone();
    };
    if schedule_object.get("type").and_then(Value::as_str) != Some("webhook") {
        return schedule.clone();
    }
    let mut sanitized = schedule_object.clone();
    if let Some(signature) = sanitized
        .get("signature")
        .filter(|value| !value.is_null())
        .cloned()
    {
        if let Some(signature_object) = signature.as_object() {
            let mut clean = Map::new();
            if let Some(header) = signature_object.get("header").and_then(Value::as_str) {
                clean.insert(
                    "header".to_owned(),
                    Value::String(header.to_ascii_lowercase()),
                );
            }
            if let Some(encoding) = signature_object.get("encoding").cloned() {
                clean.insert("encoding".to_owned(), encoding);
            }
            if let Some(prefix) = signature_object.get("prefix").cloned() {
                clean.insert("prefix".to_owned(), prefix);
            }
            sanitized.insert("signature".to_owned(), Value::Object(clean));
        }
    }
    Value::Object(sanitized)
}

/// Decides how a save affects `webhook_secret`, keeping secrets out of `schedule_json`.
///
/// `has_stored_secret` is the current row state for an update. A configured signature with no new
/// secret preserves it; `signature: null` or no signature clears it; a `secretRef` is explicit but
/// unsupported in this migration because no secret-request resolver exists yet.
///
/// # Errors
/// A missing new secret on creation, or a `secretRef` this server cannot resolve.
pub fn secret_persistence(
    input_schedule: &Value,
    has_stored_secret: bool,
) -> Result<SecretPersistence, String> {
    if input_schedule.get("type").and_then(Value::as_str) != Some("webhook") {
        return Ok(SecretPersistence::Clear);
    }
    let Some(signature) = input_schedule.get("signature") else {
        return Ok(SecretPersistence::Clear);
    };
    if signature.is_null() {
        return Ok(SecretPersistence::Clear);
    }
    let Some(signature) = signature.as_object() else {
        return Err("schedule.signature must be an object.".to_owned());
    };
    if signature.get("secretRef").and_then(Value::as_str).is_some() {
        return Err("Webhook signature secretRef could not be resolved by this server.".to_owned());
    }
    if let Some(secret) = signature.get("secret").and_then(Value::as_str) {
        return Ok(SecretPersistence::Store(secret.to_owned()));
    }
    if has_stored_secret {
        Ok(SecretPersistence::Preserve)
    } else {
        Err("A webhook signature check needs a signing secret.".to_owned())
    }
}

/// The next fixed-time instant after `from_ms`, in the migration's UTC-local representation.
///
/// Checking minutes is bounded to eight days and avoids calendar edge cases such as
/// daylight-saving gaps; the scan always terminates for a valid weekday set.
#[must_use]
pub fn next_fixed_time_ms(schedule: &Map<String, Value>, from_ms: i64) -> Option<i64> {
    let (target_minute, weekdays) = fixed_time_parts(schedule)?;
    for minute_index in
        (from_ms.div_euclid(60_000) + 1)..=(from_ms.div_euclid(60_000) + 8 * 24 * 60)
    {
        let ms = minute_index * 60_000;
        let days = ms.div_euclid(86_400_000);
        let weekday = (days + 4).rem_euclid(7);
        if weekdays.contains(&weekday) && ms.rem_euclid(86_400_000) / 60_000 == target_minute {
            return Some(ms);
        }
    }
    None
}

/// The minute-of-day and allowed weekday numbers of a valid fixed-time schedule.
#[must_use]
pub fn fixed_time_parts(schedule: &Map<String, Value>) -> Option<(i64, Vec<i64>)> {
    let time = schedule.get("timeOfDay")?.as_str()?;
    let (hour, minute) = time.split_once(':')?;
    let minute_of_day = hour.parse::<i64>().ok()? * 60 + minute.parse::<i64>().ok()?;
    let weekdays = match schedule.get("weekdays").and_then(Value::as_array) {
        Some(days) if !days.is_empty() => days.iter().filter_map(Value::as_i64).collect(),
        _ => (0..=6).collect(),
    };
    Some((minute_of_day, weekdays))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        SecretPersistence, fixed_time_parts, sanitized_schedule, secret_persistence,
        validate_schedule,
    };

    #[test]
    fn webhook_secrets_never_enter_the_persisted_schedule() {
        let input = json!({"type":"webhook","signature":{"header":"X-Hub-Signature-256","encoding":"hex","prefix":"sha256=","secret":"  secret  ","secretRef":"ref"}});
        assert!(validate_schedule(&input).is_ok());
        let clean = sanitized_schedule(&input);
        assert!(!clean.to_string().contains("secret"));
        assert_eq!(clean["signature"]["header"], json!("x-hub-signature-256"));
    }

    #[test]
    fn signature_lifecycle_is_explicit() {
        let signed =
            json!({"type":"webhook","signature":{"header":"x","encoding":"hex","secret":"new"}});
        assert_eq!(
            secret_persistence(&signed, false),
            Ok(SecretPersistence::Store("new".to_owned()))
        );
        let omitted = json!({"type":"webhook","signature":{"header":"x","encoding":"hex"}});
        assert_eq!(
            secret_persistence(&omitted, true),
            Ok(SecretPersistence::Preserve)
        );
        assert!(secret_persistence(&omitted, false).is_err());
        let clear = json!({"type":"webhook","signature":null});
        assert_eq!(
            secret_persistence(&clear, true),
            Ok(SecretPersistence::Clear)
        );
        let reference = json!({"type":"webhook","signature":{"header":"x","encoding":"hex","secretRef":"secret-ref"}});
        assert!(secret_persistence(&reference, true).is_err());
        let whitespace =
            json!({"type":"webhook","signature":{"header":"x","encoding":"hex","secret":"   "}});
        assert!(validate_schedule(&whitespace).is_err());
    }

    #[test]
    fn fixed_time_uses_the_ts_wire_shape() {
        let valid = json!({"type":"fixed_time","timeOfDay":"09:30","weekdays":[0,6]});
        assert!(validate_schedule(&valid).is_ok());
        assert_eq!(
            fixed_time_parts(valid.as_object().expect("object")),
            Some((570, vec![0, 6]))
        );
        assert_eq!(
            super::next_fixed_time_ms(valid.as_object().expect("object"), 0),
            Some(207_000_000)
        );
        let invalid = json!({"type":"fixed_time","hour":9,"minute":30,"weekdays":["monday"]});
        assert!(validate_schedule(&invalid).is_err());
    }
}
