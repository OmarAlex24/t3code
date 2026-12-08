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

/// Unicode code point count used by Effect's `isMaxCodePoints` family.
pub fn code_point_length(value: &str) -> usize {
    value.chars().count()
}

fn is_ascii_hex_digit(byte: u8) -> bool {
    byte.is_ascii_hexdigit()
}

/// Strict RFC UUID validation matching Effect `Schema.isUUID`: versions 1-8 with variant bits,
/// plus the nil and max UUIDs when no explicit version is requested.
pub fn is_uuid(value: &str, version: Option<u8>) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    if bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-' {
        return false;
    }
    if bytes
        .iter()
        .enumerate()
        .all(|(index, byte)| matches!(index, 8 | 13 | 18 | 23) || is_ascii_hex_digit(*byte))
    {
        if version.is_none() {
            if bytes.iter().take(8).all(|byte| *byte == b'0')
                && bytes[9..13].iter().all(|byte| *byte == b'0')
                && bytes[14..18].iter().all(|byte| *byte == b'0')
                && bytes[19..23].iter().all(|byte| *byte == b'0')
                && bytes[24..].iter().all(|byte| *byte == b'0')
            {
                return true;
            }
            if bytes.iter().all(|byte| matches!(byte, b'f' | b'F' | b'-')) {
                return true;
            }
        }
        let version_matches = if let Some(expected) = version {
            bytes[14] == b'0' + expected
        } else {
            (b'1'..=b'8').contains(&bytes[14])
        };
        return version_matches && matches!(bytes[19], b'8' | b'9' | b'a' | b'b' | b'A' | b'B');
    }
    false
}

/// Effect `Schema.Uint8Array` on the JSON wire: standard padded base64.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct JsUint8Array(pub Vec<u8>);

impl serde::Serialize for JsUint8Array {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use base64::Engine as _;
        serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(&self.0))
    }
}

impl<'de> serde::Deserialize<'de> for JsUint8Array {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use base64::Engine as _;
        let text = <String as serde::Deserialize>::deserialize(deserializer)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(serde::de::Error::custom)?;
        Ok(Self(bytes))
    }
}

/// Effect `Schema.URL` on the JSON wire: a WHATWG URL normalized by parsing and re-serialization.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct JsUrl(String);

impl JsUrl {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl serde::Serialize for JsUrl {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for JsUrl {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let text = <String as serde::Deserialize>::deserialize(deserializer)?;
        let parsed = url::Url::parse(&text).map_err(serde::de::Error::custom)?;
        Ok(Self(parsed.to_string()))
    }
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

    #[test]
    fn validates_strict_uuids() {
        assert!(is_uuid("00000000-0000-0000-0000-000000000000", None));
        assert!(is_uuid("ffffffff-ffff-ffff-ffff-ffffffffffff", None));
        assert!(is_uuid("018cc251-f400-7100-8100-000000000000", None));
        assert!(!is_uuid("018cc251-f400-9100-8100-000000000000", None));
        assert!(!is_uuid("018cc251-f400-7100-c100-000000000000", None));
        assert!(is_uuid("018cc251-f400-7100-8100-000000000000", Some(7)));
        assert!(!is_uuid("018cc251-f400-7100-8100-000000000000", Some(4)));
    }
}

/// JSON wire form of `Schema.Defect()` with default options.
///
/// Error-shaped objects decode to JavaScript `Error` values and encode back with exactly
/// `name`, `message`, and an optional normalized `cause` (stack and extra input keys are dropped).
/// Every other JSON value passes through unchanged.
#[derive(Debug, Clone, PartialEq)]
pub struct DefectJson(pub serde_json::Value);

fn normalize_defect_json(value: serde_json::Value) -> serde_json::Value {
    let serde_json::Value::Object(object) = value else {
        return value;
    };
    let Some(serde_json::Value::String(message)) = object.get("message").cloned() else {
        return serde_json::Value::Object(object);
    };
    let name = match object.get("name") {
        Some(serde_json::Value::String(name)) => name.clone(),
        _ => "Error".to_string(),
    };
    let mut normalized = serde_json::Map::new();
    normalized.insert("name".to_string(), serde_json::Value::String(name));
    normalized.insert("message".to_string(), serde_json::Value::String(message));
    if let Some(cause) = object.get("cause").cloned() {
        normalized.insert("cause".to_string(), normalize_defect_json(cause));
    }
    serde_json::Value::Object(normalized)
}

struct DefectJsonValue<'a>(&'a serde_json::Value);

impl serde::Serialize for DefectJsonValue<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap as _, SerializeSeq as _};

        match self.0 {
            serde_json::Value::Null => serializer.serialize_unit(),
            serde_json::Value::Bool(value) => serializer.serialize_bool(*value),
            serde_json::Value::Number(number) => {
                let value = number
                    .as_f64()
                    .ok_or_else(|| serde::ser::Error::custom("number outside f64 range"))?;
                serde::Serialize::serialize(&JsNumber(value), serializer)
            }
            serde_json::Value::String(value) => serializer.serialize_str(value),
            serde_json::Value::Array(values) => {
                let mut sequence = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    sequence.serialize_element(&DefectJsonValue(value))?;
                }
                sequence.end()
            }
            serde_json::Value::Object(entries) => {
                let mut object = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    object.serialize_entry(key, &DefectJsonValue(value))?;
                }
                object.end()
            }
        }
    }
}

impl serde::Serialize for DefectJson {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serde::Serialize::serialize(&DefectJsonValue(&self.0), serializer)
    }
}

impl<'de> serde::Deserialize<'de> for DefectJson {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = <serde_json::Value as serde::Deserialize>::deserialize(deserializer)?;
        Ok(Self(normalize_defect_json(value)))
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
    let mut buffer = ryu_js::Buffer::new();
    Some(buffer.format(value).to_string())
}

impl serde::Serialize for JsNumber {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.is_nan() {
            return serializer.serialize_str("NaN");
        }
        if self.0 == f64::INFINITY {
            return serializer.serialize_str("Infinity");
        }
        if self.0 == f64::NEG_INFINITY {
            return serializer.serialize_str("-Infinity");
        }
        let Some(text) = js_number_to_string(self.0) else {
            return serializer.serialize_none();
        };
        let raw =
            serde_json::value::RawValue::from_string(text).map_err(serde::ser::Error::custom)?;
        raw.serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for JsNumber {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match serde_json::Value::deserialize(deserializer)? {
            serde_json::Value::Number(number) => number
                .as_f64()
                .map(JsNumber)
                .ok_or_else(|| serde::de::Error::custom("number outside f64 range")),
            serde_json::Value::String(text) if text == "NaN" => Ok(JsNumber(f64::NAN)),
            serde_json::Value::String(text) if text == "Infinity" => Ok(JsNumber(f64::INFINITY)),
            serde_json::Value::String(text) if text == "-Infinity" => {
                Ok(JsNumber(f64::NEG_INFINITY))
            }
            _ => Err(serde::de::Error::custom(
                "expected a JSON number or non-finite number string",
            )),
        }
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
            (f64::NAN, "\"NaN\""),
            (f64::INFINITY, "\"Infinity\""),
            (f64::NEG_INFINITY, "\"-Infinity\""),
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
    fn decodes_machine_and_non_finite_numbers() {
        let finite: &[(f64, &str)] = &[
            (-0.0, "-0"),
            (1.0, "1"),
            (1.0, "1.0"),
            (1e21, "1e21"),
            (1e21, "1e+21"),
        ];
        for &(expected, input) in finite {
            let parsed: JsNumber = serde_json::from_str(input).expect("finite number parses");
            assert_eq!(parsed.0.to_bits(), expected.to_bits(), "input {input}");
        }
        for (input, predicate) in [
            ("\"NaN\"", f64::is_nan as fn(f64) -> bool),
            ("\"Infinity\"", f64::is_infinite as fn(f64) -> bool),
            ("\"-Infinity\"", f64::is_infinite as fn(f64) -> bool),
        ] {
            let parsed: JsNumber = serde_json::from_str(input).expect("non-finite string parses");
            assert!(predicate(parsed.0), "input {input}");
        }
        let negative_infinity: JsNumber =
            serde_json::from_str("\"-Infinity\"").expect("negative infinity parses");
        assert!(negative_infinity.0.is_sign_negative());
    }

    #[test]
    fn rejects_non_numeric_json() {
        let parsed: Result<JsNumber, _> = serde_json::from_str("\"1\"");
        assert!(parsed.is_err());
    }
}

#[cfg(test)]
mod defect_json_tests {
    use super::DefectJson;

    #[test]
    fn defect_errors_normalize_and_print_causes_like_json_stringify() {
        let defect: DefectJson = serde_json::from_str(
            r#"{"message":"outer","cause":{"message":"inner","cause":-0,"extra":true},"stack":"dropped","extra":true}"#,
        )
        .expect("defect parses");
        assert_eq!(
            serde_json::to_string(&defect).expect("defect serializes"),
            r#"{"name":"Error","message":"outer","cause":{"name":"Error","message":"inner","cause":0}}"#
        );
    }

    #[test]
    fn arbitrary_defect_json_prints_numbers_like_json_stringify() {
        let defect: DefectJson =
            serde_json::from_str(r#"{"nested":[1.0,1e20,0.1]}"#).expect("defect parses");
        assert_eq!(
            serde_json::to_string(&defect).expect("defect serializes"),
            r#"{"nested":[1,100000000000000000000,0.1]}"#
        );
    }
}
