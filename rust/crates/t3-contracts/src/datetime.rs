//! UTC date-time wire type mirroring V8 `new Date(string)` under TZ=UTC.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

use crate::base::ContractError;

/// A UTC instant stored as milliseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateTimeUtc {
    epoch_millis: i64,
}

impl DateTimeUtc {
    /// Wraps an epoch-millis value.
    pub fn from_epoch_millis(epoch_millis: i64) -> Self {
        Self { epoch_millis }
    }

    /// The stored milliseconds since the Unix epoch.
    pub fn epoch_millis(self) -> i64 {
        self.epoch_millis
    }

    /// Parses the two supported grammars (ISO-like and IMF-fixdate), failing on anything else.
    pub fn parse(raw: &str) -> Result<Self, ContractError> {
        match parse_iso_like(raw).or_else(|| parse_imf_fixdate(raw)) {
            Some(epoch_millis) => Ok(Self::from_epoch_millis(epoch_millis)),
            None => Err(ContractError::InvalidDateTime(raw.to_string())),
        }
    }

    /// Formats like JS `Date.prototype.toISOString`: `YYYY-MM-DDTHH:MM:SS.sssZ`.
    pub fn to_iso_string(self) -> String {
        let millis = self.epoch_millis.rem_euclid(1000);
        let secs = self.epoch_millis.div_euclid(1000);
        let days = secs.div_euclid(86_400);
        let secs_of_day = secs.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        let year = if (0..=9999).contains(&year) {
            format!("{year:04}")
        } else if year < 0 {
            format!("-{:06}", -year)
        } else {
            format!("+{year:06}")
        };
        format!(
            "{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
            secs_of_day / 3600,
            secs_of_day / 60 % 60,
            secs_of_day % 60
        )
    }
}

impl fmt::Display for DateTimeUtc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_iso_string())
    }
}

impl Serialize for DateTimeUtc {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_iso_string())
    }
}

impl<'de> Deserialize<'de> for DateTimeUtc {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer).map_err(serde::de::Error::custom)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    // Howard Hinnant's days_from_civil; day overflow (e.g. Feb 30) rolls into the next month.
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * mp + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn take_digits(raw: &str, count: usize) -> Option<(i64, &str)> {
    let bytes = raw.as_bytes();
    if bytes.len() < count {
        return None;
    }
    let mut value = 0i64;
    for &byte in &bytes[..count] {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(byte - b'0');
    }
    Some((value, &raw[count..]))
}

fn parse_signed_year(raw: &str) -> Option<(i64, &str)> {
    if let Some(rest) = raw.strip_prefix('-') {
        let (year, rest) = take_digits(rest, 6)?;
        Some((-year, rest))
    } else if let Some(rest) = raw.strip_prefix('+') {
        take_digits(rest, 6)
    } else {
        take_digits(raw, 4)
    }
}

fn parse_imf_fixdate(raw: &str) -> Option<i64> {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let rest = raw.strip_prefix(DAYS.iter().find(|day| raw.starts_with(*day))?)?;
    let rest = rest.strip_prefix(", ")?;
    let (day, rest) = take_digits(rest, 2)?;
    let rest = rest.strip_prefix(' ')?;
    let month = MONTHS
        .iter()
        .position(|name| rest.starts_with(name))
        .and_then(|index| i64::try_from(index).ok())
        .map(|index| index + 1)?;
    let rest = rest[3..].strip_prefix(' ')?;
    let (year, rest) = take_digits(rest, 4)?;
    let rest = rest.strip_prefix(' ')?;
    let (hour, rest) = take_digits(rest, 2)?;
    let rest = rest.strip_prefix(':')?;
    let (minute, rest) = take_digits(rest, 2)?;
    let rest = rest.strip_prefix(':')?;
    let (second, rest) = take_digits(rest, 2)?;
    let _ = rest.strip_prefix(" GMT")?;
    if !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(
        days_from_civil(year, month, day) * 86_400_000
            + (hour * 3600 + minute * 60 + second) * 1000,
    )
}

fn parse_iso_like(raw: &str) -> Option<i64> {
    let (year, rest) = parse_signed_year(raw)?;
    let rest = rest.strip_prefix('-')?;
    let (month, rest) = take_digits(rest, 2)?;
    let rest = rest.strip_prefix('-')?;
    let (day, rest) = take_digits(rest, 2)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let mut hour = 0;
    let mut minute = 0;
    let mut second = 0;
    let mut millis = 0;
    let mut offset_millis = 0;
    let mut rest = rest;
    if !rest.is_empty() {
        rest = match rest.chars().next() {
            Some('T' | 't' | ' ') => &rest[1..],
            _ => return None,
        };
        let (h, r) = take_digits(rest, 2)?;
        if h > 24 {
            return None;
        }
        let r = r.strip_prefix(':')?;
        let (m, r) = take_digits(r, 2)?;
        if m > 59 {
            return None;
        }
        hour = h;
        minute = m;
        rest = r;
        if let Some(r) = rest.strip_prefix(':') {
            let (s, r) = take_digits(r, 2)?;
            if s > 59 {
                return None;
            }
            second = s;
            rest = r;
        }
        if let Some(r) = rest.strip_prefix('.') {
            let digits = r.chars().take_while(char::is_ascii_digit).count();
            if digits == 0 {
                return None;
            }
            let take = digits.min(3);
            let (value, r) = take_digits(r, take)?;
            millis = value * [1, 10, 100][3 - take];
            rest = r.trim_start_matches(|c: char| c.is_ascii_digit());
        }
        if !rest.is_empty() {
            match rest.as_bytes()[0] {
                b'Z' | b'z' => rest = &rest[1..],
                b'+' | b'-' => {
                    let sign = if rest.starts_with('-') { -1 } else { 1 };
                    let r = &rest[1..];
                    let (oh, r) = take_digits(r, 2)?;
                    if oh > 23 {
                        return None;
                    }
                    let r = r.strip_prefix(':')?;
                    let (om, r) = take_digits(r, 2)?;
                    if om > 59 {
                        return None;
                    }
                    offset_millis = sign * (oh * 3600 + om * 60) * 1000;
                    rest = r;
                }
                _ => return None,
            }
        }
    }
    if !rest.is_empty() {
        return None;
    }
    Some(
        days_from_civil(year, month, day) * 86_400_000
            + (hour * 3600 + minute * 60 + second) * 1000
            + millis
            - offset_millis,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_iso_with_offsets_and_rollover() {
        assert_eq!(
            DateTimeUtc::parse("2026-01-02T03:04:05.678Z")
                .unwrap()
                .epoch_millis(),
            1_767_323_045_678
        );
        assert_eq!(
            DateTimeUtc::parse("2026-02-30T00:00:00.000Z")
                .unwrap()
                .to_iso_string(),
            "2026-03-02T00:00:00.000Z"
        );
        assert_eq!(
            DateTimeUtc::parse("2026-01-02T24:00:00Z")
                .unwrap()
                .to_iso_string(),
            "2026-01-03T00:00:00.000Z"
        );
        assert_eq!(
            DateTimeUtc::parse("2026-01-02T03:04:05.123456Z")
                .unwrap()
                .to_iso_string(),
            "2026-01-02T03:04:05.123Z"
        );
    }

    #[test]
    fn wide_years_format_with_sign() {
        let dt = DateTimeUtc::parse("-000001-01-01T00:00:00.000Z").unwrap();
        assert_eq!(dt.epoch_millis(), -62_198_755_200_000);
        assert_eq!(dt.to_iso_string(), "-000001-01-01T00:00:00.000Z");
    }

    #[test]
    fn rejects_junk_and_whitespace() {
        assert!(DateTimeUtc::parse("  2026-01-02T03:04:05Z  ").is_err());
        assert!(DateTimeUtc::parse("not a date").is_err());
        assert!(DateTimeUtc::parse("").is_err());
        assert!(DateTimeUtc::parse("2026-13-01T00:00:00.000Z").is_err());
    }

    #[test]
    fn imf_fixdate() {
        assert_eq!(
            DateTimeUtc::parse("Fri, 02 Jan 2026 03:04:05 GMT")
                .unwrap()
                .epoch_millis(),
            1_767_323_045_000
        );
        assert!(DateTimeUtc::parse("Fri, 02 Jan 2026 03:04:05").is_err());
    }

    #[test]
    fn serde_roundtrips() {
        let dt = DateTimeUtc::parse("2026-01-02T03:04").unwrap();
        assert_eq!(
            serde_json::to_string(&dt).unwrap(),
            "\"2026-01-02T03:04:00.000Z\""
        );
        assert_eq!(
            serde_json::from_str::<DateTimeUtc>("\"2026-01-02T03:04\"").unwrap(),
            dt
        );
        assert!(serde_json::from_str::<DateTimeUtc>("0").is_err());
        assert!(serde_json::from_str::<DateTimeUtc>("null").is_err());
    }
}
