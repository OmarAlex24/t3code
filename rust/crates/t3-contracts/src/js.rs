//! JavaScript string semantics that the wire depends on.
//!
//! `String.prototype.trim` strips ECMAScript WhiteSpace and LineTerminator code points, which is
//! not Rust's `char::is_whitespace`: JS strips U+FEFF but keeps U+0085, Rust does the opposite.

/// ECMAScript `WhiteSpace` or `LineTerminator`, the set `String.prototype.trim` strips.
pub const fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

/// `String.prototype.trim`.
pub fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_whitespace)
}

/// `String.prototype.trimStart`.
pub fn js_trim_start(value: &str) -> &str {
    value.trim_start_matches(is_js_whitespace)
}

/// `String.prototype.trimEnd`.
pub fn js_trim_end(value: &str) -> &str {
    value.trim_end_matches(is_js_whitespace)
}

/// `String.prototype.length`: UTF-16 code units, not bytes or chars.
pub fn js_length(value: &str) -> usize {
    value.chars().map(char::len_utf16).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_js_whitespace_only() {
        assert_eq!(js_trim("\u{FEFF}\u{3000} a \u{00A0}\n"), "a");
        assert_eq!(js_trim("\u{0085}a\u{0085}"), "\u{0085}a\u{0085}");
        assert_eq!(js_trim_start("  a  "), "a  ");
        assert_eq!(js_trim_end("  a  "), "  a");
    }

    #[test]
    fn counts_utf16_units() {
        assert_eq!(js_length("a€😀"), 4);
    }
}

/// A JSON number with JavaScript's `JSON.stringify` output: integral values print without `.0`.
///
/// `Schema.Number` fields hold any JS number; serde's `f64` would print `3600` as `3600.0`.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct JsNumber(pub f64);

/// ECMAScript `Number::toString(10)`: shortest round-trip digits placed per ECMA-262.
/// Returns `None` for NaN and the infinities.
pub fn js_number_to_string(value: f64) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    if value == 0.0 {
        return Some("0".to_string());
    }
    let negative = value.is_sign_negative();
    // `{:e}` prints the shortest round-trip form: e.g. `1.152921504606847e18`.
    let exp_repr = format!("{:e}", value.abs());
    let (mantissa, exp) = exp_repr.split_once('e')?;
    let Ok(exp) = exp.parse::<i32>() else {
        return None;
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = i64::try_from(digits.len()).unwrap_or(i64::MAX);
    let n = i64::from(exp) + 1;
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if k <= n && n <= 21 {
        out.push_str(&digits);
        for _ in 0..n - k {
            out.push('0');
        }
    } else if 0 < n && n <= 21 {
        // reason: the branch bounds guarantee n fits in usize.
        let n_us = usize::try_from(n).unwrap_or(0);
        out.push_str(&digits[..n_us]);
        out.push('.');
        out.push_str(&digits[n_us..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        for _ in 0..-n {
            out.push('0');
        }
        out.push_str(&digits);
    } else {
        out.push_str(&digits[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        if n > 0 {
            out.push('+');
        } else {
            out.push('-');
        }
        out.push_str(&(n - 1).abs().to_string());
    }
    Some(out)
}

impl serde::Serialize for JsNumber {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Some(text) = js_number_to_string(self.0) else {
            // JSON.stringify writes NaN and the infinities as null.
            return serializer.serialize_none();
        };
        let raw =
            serde_json::value::RawValue::from_string(text).map_err(serde::ser::Error::custom)?;
        raw.serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for JsNumber {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        <f64 as serde::Deserialize>::deserialize(deserializer).map(JsNumber)
    }
}

#[cfg(test)]
mod js_number_tests {
    use super::{JsNumber, js_number_to_string};
    use serde::Serialize;

    fn render(value: f64) -> String {
        serde_json::to_string(&JsNumber(value)).unwrap_or_else(|_| "null".to_string())
    }

    #[test]
    fn prints_like_json_stringify() {
        let cases: &[(f64, &str)] = &[
            (9_007_199_254_740_992.0, "9007199254740992"),
            (2f64.powi(60), "1152921504606847000"),
            (1e16, "10000000000000000"),
            (1e20, "100000000000000000000"),
            (1e21, "1e+21"),
            (1.5e300, "1.5e+300"),
            (1e-6, "0.000001"),
            (1.5e-6, "0.0000015"),
            (1e-7, "1e-7"),
            (-2.5e-7, "-2.5e-7"),
            (0.1, "0.1"),
            (123.456, "123.456"),
            (-0.0, "0"),
            (3600.0, "3600"),
            (59.5, "59.5"),
            (f64::NAN, "null"),
            (f64::INFINITY, "null"),
            (f64::NEG_INFINITY, "null"),
            (5e-324, "5e-324"),
            (f64::MAX, "1.7976931348623157e+308"),
        ];
        for &(value, expected) in cases {
            assert_eq!(render(value), expected, "value {value}");
            if value.is_finite() {
                assert_eq!(
                    js_number_to_string(value).as_deref(),
                    Some(expected),
                    "value {value}"
                );
            } else {
                assert_eq!(js_number_to_string(value), None, "value {value}");
            }
        }
        assert!(!cases.is_empty());
    }

    #[test]
    fn struct_field_serializes_like_json_stringify() {
        #[derive(Serialize)]
        struct Wrapper {
            n: JsNumber,
        }
        let json = serde_json::to_string(&Wrapper { n: JsNumber(1e21) })
            .expect("finite JsNumber serializes");
        assert_eq!(json, "{\"n\":1e+21}");
    }

    #[test]
    fn rejects_non_numeric_json() {
        let parsed: Result<JsNumber, _> = serde_json::from_str("\"1\"");
        assert!(parsed.is_err());
    }
}
