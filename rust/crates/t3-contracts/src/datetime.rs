//! UTC date-time wire type mirroring V8 `new Date(string)` under TZ=UTC.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

use crate::base::ContractError;

/// The ECMAScript Date range limit in epoch milliseconds.
pub const MAX_EPOCH_MILLIS: i64 = 8_640_000_000_000_000;

/// A UTC instant stored as milliseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateTimeUtc {
    epoch_millis: i64,
}

impl DateTimeUtc {
    /// Wraps an epoch-millis value, rejecting values outside the ECMAScript Date range.
    pub fn from_epoch_millis(epoch_millis: i64) -> Result<Self, ContractError> {
        if !(-MAX_EPOCH_MILLIS..=MAX_EPOCH_MILLIS).contains(&epoch_millis) {
            return Err(ContractError::InvalidDateTime(epoch_millis.to_string()));
        }
        Ok(Self { epoch_millis })
    }

    /// The stored milliseconds since the Unix epoch.
    pub fn epoch_millis(self) -> i64 {
        self.epoch_millis
    }

    /// Parses the two supported grammars (ISO-like and IMF-fixdate), failing on anything else.
    pub fn parse(raw: &str) -> Result<Self, ContractError> {
        match parse_iso_like(raw).or_else(|| parse_imf_fixdate(raw)) {
            Some(epoch_millis) => Self::from_epoch_millis(epoch_millis),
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
    if rest != " GMT" {
        return None;
    }
    if !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(
        days_from_civil(year, month, day) * 86_400_000
            + (hour * 3600 + minute * 60 + second) * 1000,
    )
}

fn parse_offset_or_z(rest: &str) -> Option<(i64, &str)> {
    match rest.as_bytes()[0] {
        b'Z' | b'z' => Some((0, &rest[1..])),
        b'+' | b'-' => {
            let sign = if rest.starts_with('-') { -1 } else { 1 };
            let r = &rest[1..];
            let (oh, r) = take_digits(r, 2)?;
            if oh > 23 {
                return None;
            }
            let r = r.strip_prefix(':').unwrap_or(r);
            let (om, r) = take_digits(r, 2)?;
            if om > 59 {
                return None;
            }
            Some((sign * (oh * 3600 + om * 60) * 1000, r))
        }
        _ => None,
    }
}

fn parse_iso_like(raw: &str) -> Option<i64> {
    if raw.starts_with("-000000") {
        return None;
    }
    let (year, rest) = parse_signed_year(raw)?;

    let mut month = 1;
    let mut day = 1;
    let mut rest = rest;
    if let Some(r) = rest.strip_prefix('-') {
        let (m, r) = take_digits(r, 2)?;
        if !(1..=12).contains(&m) {
            return None;
        }
        month = m;
        rest = match r.strip_prefix('-') {
            Some(r) => {
                let (d, r) = take_digits(r, 2)?;
                if !(1..=31).contains(&d) {
                    return None;
                }
                day = d;
                r
            }
            None => r,
        };
    }

    let mut hour = 0;
    let mut minute = 0;
    let mut second = 0;
    let mut millis = 0;
    let mut offset_millis = 0;
    if !rest.is_empty() {
        match rest.chars().next() {
            Some('T' | 't' | ' ') => rest = &rest[1..],
            Some('Z' | 'z') => {
                if rest.len() > 1 {
                    return None;
                }
                // V8 parses date-only + `Z` with its legacy parser, which windows years 0..=99.
                let year = match year {
                    0..=49 => year + 2000,
                    50..=99 => year + 1900,
                    _ => year,
                };
                return Some(days_from_civil(year, month, day) * 86_400_000);
            }
            _ => return None,
        }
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
        }
        if hour == 24 && (minute != 0 || second != 0 || millis != 0) {
            return None;
        }
        if !rest.is_empty() {
            let (offset, r) = parse_offset_or_z(rest)?;
            offset_millis = offset;
            rest = r;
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
    fn v8_differential_cases() {
        const CASES: &[(&str, Option<i64>)] = &[
            ("Fri, 02 Jan 2026 03:04:05 GMTjunk", None),
            ("Fri, 02 Jan 2026 03:04:05 GMT", Some(1_767_323_045_000)),
            ("2026-01-02T24:00:01Z", None),
            ("2026-01-02T24:01:00Z", None),
            ("2026-01-02T24:00:00.001Z", None),
            ("2026-01-02T24:00:00.000Z", Some(1_767_398_400_000)),
            ("2026-01-02T24:00Z", Some(1_767_398_400_000)),
            ("2026-01-02T03:04.5Z", None),
            ("2026-01-02T03:04.123Z", None),
            ("2026-01-02T03:04:05.5Z", Some(1_767_323_045_500)),
            ("-000000-01-01T00:00:00Z", None),
            ("+275760-09-13T00:00:00.000Z", Some(8_640_000_000_000_000)),
            ("+275760-09-13T00:00:00.001Z", None),
            ("-271821-04-20T00:00:00.000Z", Some(-8_640_000_000_000_000)),
            ("-271821-04-19T23:59:59.999Z", None),
            ("2026-01-02T03:04:05+0130", Some(1_767_317_645_000)),
            ("2026-01-02T03:04:05-0130", Some(1_767_328_445_000)),
            ("2026-01-02T03:04+0130", Some(1_767_317_640_000)),
            ("2026", Some(1_767_225_600_000)),
            ("2026-03", Some(1_772_323_200_000)),
            ("2026-01-02Z", Some(1_767_312_000_000)),
            ("2026-01-02z", Some(1_767_312_000_000)),
            ("2026Z", Some(1_767_225_600_000)),
            ("2026-03Z", Some(1_772_323_200_000)),
            ("+002026-01-02", Some(1_767_312_000_000)),
            ("2026-01-02T03:04:05+01", None),
            ("2026-01-02T03:04:05+01:3", None),
            ("2026-01-02T03:04:05.Z", None),
            ("2026-01-02+01:00", None),
            ("0000Z", Some(946_684_800_000)),
            ("0050-03Z", Some(-626_054_400_000)),
            ("0100Z", Some(-59_011_459_200_000)),
            ("0000", Some(-62_167_219_200_000)),
        ];
        let mut checked = 0;
        for (input, expected) in CASES {
            checked += 1;
            match expected {
                Some(millis) => assert_eq!(
                    DateTimeUtc::parse(input).map(DateTimeUtc::epoch_millis),
                    Ok(*millis),
                    "input {input}"
                ),
                None => assert!(
                    DateTimeUtc::parse(input).is_err(),
                    "input {input} must be NaN"
                ),
            }
        }
        assert_eq!(checked, CASES.len());
        assert_ne!(checked, 0);
    }

    #[test]
    fn from_epoch_millis_enforces_date_range() {
        assert!(DateTimeUtc::from_epoch_millis(8_640_000_000_000_001).is_err());
        assert!(DateTimeUtc::from_epoch_millis(-8_640_000_000_000_001).is_err());
        assert!(DateTimeUtc::from_epoch_millis(8_640_000_000_000_000).is_ok());
        assert!(DateTimeUtc::from_epoch_millis(-8_640_000_000_000_000).is_ok());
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
