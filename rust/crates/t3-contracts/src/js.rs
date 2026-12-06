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

/// Largest integer JS represents exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

impl serde::Serialize for JsNumber {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = self.0;
        if !value.is_finite() {
            // JSON.stringify writes NaN and the infinities as null.
            return serializer.serialize_none();
        }
        if value.fract() == 0.0 && value.abs() <= MAX_SAFE_INTEGER {
            // reason: the guard above keeps the value integral and inside the exact i64 range.
            #[allow(clippy::cast_possible_truncation)]
            return serializer.serialize_i64(value as i64);
        }
        serializer.serialize_f64(value)
    }
}

impl<'de> serde::Deserialize<'de> for JsNumber {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        <f64 as serde::Deserialize>::deserialize(deserializer).map(JsNumber)
    }
}

#[cfg(test)]
mod js_number_tests {
    use super::JsNumber;

    #[test]
    fn prints_like_json_stringify() {
        let render = |value: f64| serde_json::to_string(&JsNumber(value)).unwrap_or_default();
        assert_eq!(render(3600.0), "3600");
        assert_eq!(render(-0.0), "0");
        assert_eq!(render(59.5), "59.5");
        assert_eq!(render(f64::NAN), "null");
        let parsed: Result<JsNumber, _> = serde_json::from_str("\"1\"");
        assert!(parsed.is_err());
    }
}
