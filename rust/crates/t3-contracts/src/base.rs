//! Branded string and integer wire schemas with TS decode/encode semantics.

use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::js::{js_length, js_trim, js_trim_end, js_trim_start};

/// Errors produced by contract decoding and encoding.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContractError {
    #[error("expected a string")]
    NotAString,
    #[error("expected a non-blank string")]
    Blank,
    #[error("expected an integer")]
    NotAnInteger,
    #[error("integer out of range")]
    OutOfRange,
    #[error("unknown literal {0:?}")]
    UnknownLiteral(String),
    #[error("invalid date-time {0:?}")]
    InvalidDateTime(String),
}

/// A string schema with TS decode and encode semantics.
pub trait WireString: Sized {
    /// Decodes and validates a raw string.
    fn decode(raw: &str) -> Result<Self, ContractError>;
    /// What TS `Schema.encodeUnknown` returns for an untyped string input.
    fn encode_raw(raw: &str) -> Result<String, ContractError>;
    /// The wrapped string value.
    fn as_str(&self) -> &str;
}

/// An integer wire schema decoded from an arbitrary JSON value.
pub trait WireInt: Sized {
    /// Decodes a JSON number that is an integer within the JS safe range, then checks the schema range.
    fn decode_json(value: &serde_json::Value) -> Result<Self, ContractError>;
}

/// `String.prototype.trimEnd` then restore the first trimmed char after a trailing backslash.
pub fn trim_unescaped_cli_arg_edges(launch_args: &str) -> String {
    let start = js_trim_start(launch_args);
    let trimmed = js_trim_end(start);
    if js_length(trimmed) < js_length(start) && trimmed.ends_with('\\') {
        // TS slices `trimmed.length + 1` UTF-16 units, so the kept char is the first
        // trimmed whitespace char; JS whitespace is BMP, so whole chars align with units.
        let kept_units = js_length(trimmed) + 1;
        let mut units = 0;
        for (idx, c) in start.char_indices() {
            units += c.len_utf16();
            if units >= kept_units {
                return start[..idx + c.len_utf8()].to_string();
            }
        }
        start.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Strips only ASCII whitespace (U+0020, U+0009..=U+000D) from both ends, like Git ref rules.
pub fn trim_ascii_whitespace(value: &str) -> &str {
    fn is_ascii_whitespace(c: char) -> bool {
        c == '\u{0020}' || ('\u{0009}'..='\u{000D}').contains(&c)
    }
    value
        .trim_start_matches(is_ascii_whitespace)
        .trim_end_matches(is_ascii_whitespace)
}

macro_rules! string_newtype {
    ($name:ident, $transform:path) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        pub struct $name(String);

        impl WireString for $name {
            /// Decodes and validates a raw string.
            fn decode(raw: &str) -> Result<Self, ContractError> {
                Ok($name($transform(raw)?))
            }
            /// Encodes an untyped string input the way TS `encodeUnknown` does.
            fn encode_raw(raw: &str) -> Result<String, ContractError> {
                $transform(raw)
            }
            /// The wrapped string value.
            fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            /// The wrapped string value.
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl std::borrow::Borrow<str> for $name {
            /// The wrapped string value.
            fn borrow(&self) -> &str {
                &self.0
            }
        }

        impl From<$name> for String {
            /// The wrapped string value.
            fn from(value: $name) -> String {
                value.0
            }
        }

        impl std::str::FromStr for $name {
            /// Decoding errors from the schema transform.
            type Err = ContractError;
            /// Decodes and validates a raw string via the schema transform.
            fn from_str(raw: &str) -> Result<Self, Self::Err> {
                <Self as WireString>::decode(raw)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let raw = String::deserialize(deserializer).map_err(D::Error::custom)?;
                <Self as WireString>::decode(&raw).map_err(D::Error::custom)
            }
        }
    };
}

// Uniform signature shared with the failing string transforms for the string_newtype macro.
#[allow(clippy::unnecessary_wraps)]
fn trim_string(raw: &str) -> Result<String, ContractError> {
    Ok(js_trim(raw).to_string())
}

fn trim_non_empty(raw: &str) -> Result<String, ContractError> {
    let trimmed = js_trim(raw);
    if trimmed.is_empty() {
        Err(ContractError::Blank)
    } else {
        Ok(trimmed.to_string())
    }
}

fn non_blank(raw: &str) -> Result<String, ContractError> {
    if js_trim(raw).is_empty() {
        Err(ContractError::Blank)
    } else {
        Ok(raw.to_string())
    }
}

// Uniform signature shared with the failing string transforms for the string_newtype macro.
#[allow(clippy::unnecessary_wraps)]
fn cli_args(raw: &str) -> Result<String, ContractError> {
    Ok(trim_unescaped_cli_arg_edges(raw))
}

fn git_ref(raw: &str) -> Result<String, ContractError> {
    let trimmed = trim_ascii_whitespace(raw);
    if trimmed.is_empty() {
        Err(ContractError::Blank)
    } else {
        Ok(trimmed.to_string())
    }
}

string_newtype!(TrimmedString, trim_string);
string_newtype!(TrimmedNonEmptyString, trim_non_empty);
string_newtype!(NonBlankString, non_blank);
string_newtype!(CliArgsString, cli_args);
string_newtype!(GitRefName, git_ref);

/// `Schema.NonEmptyString`: a non-empty string kept exactly as given (no trim).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct NonEmptyString(String);

impl NonEmptyString {
    /// Decodes a raw string: only the empty string fails; whitespace is kept.
    fn decode_non_empty(raw: &str) -> Result<Self, ContractError> {
        if raw.is_empty() {
            Err(ContractError::Blank)
        } else {
            Ok(NonEmptyString(raw.to_string()))
        }
    }
}

impl WireString for NonEmptyString {
    /// Decodes and validates a raw string.
    fn decode(raw: &str) -> Result<Self, ContractError> {
        Self::decode_non_empty(raw)
    }
    /// Encodes an untyped string input the way TS `encodeUnknown` does.
    fn encode_raw(raw: &str) -> Result<String, ContractError> {
        Self::decode_non_empty(raw).map(|value| value.0)
    }
    /// The wrapped string value.
    fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for NonEmptyString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for NonEmptyString {
    /// The wrapped string value.
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for NonEmptyString {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer).map_err(D::Error::custom)?;
        Self::decode_non_empty(&raw).map_err(D::Error::custom)
    }
}

/// The TS `IsoDateTime` schema is plain `Schema.String`: identity decode and encode.
pub type IsoDateTime = String;

const JS_SAFE_MAX: i64 = 9_007_199_254_740_991;
const JS_SAFE_MAX_F: f64 = 9_007_199_254_740_991.0;

// The f64 branch is range- and integrality-checked before the cast, so truncation cannot occur.
#[allow(clippy::cast_possible_truncation)]
fn decode_safe_int(value: &serde_json::Value) -> Result<i64, ContractError> {
    let serde_json::Value::Number(number) = value else {
        return Err(ContractError::NotAnInteger);
    };
    if let Some(int) = number.as_i64() {
        if (-JS_SAFE_MAX..=JS_SAFE_MAX).contains(&int) {
            Ok(int)
        } else {
            Err(ContractError::NotAnInteger)
        }
    } else if let Some(float) = number.as_f64() {
        if float.fract() != 0.0 || !(-JS_SAFE_MAX_F..=JS_SAFE_MAX_F).contains(&float) {
            return Err(ContractError::NotAnInteger);
        }
        Ok(float as i64)
    } else {
        Err(ContractError::NotAnInteger)
    }
}

fn decode_non_negative_int(value: &serde_json::Value) -> Result<NonNegativeInt, ContractError> {
    let int = decode_safe_int(value)?;
    if int < 0 {
        return Err(ContractError::OutOfRange);
    }
    Ok(NonNegativeInt(
        u64::try_from(int).map_err(|_| ContractError::OutOfRange)?,
    ))
}

fn decode_positive_int(value: &serde_json::Value) -> Result<PositiveInt, ContractError> {
    let int = decode_safe_int(value)?;
    if int < 1 {
        return Err(ContractError::OutOfRange);
    }
    Ok(PositiveInt(
        u64::try_from(int).map_err(|_| ContractError::OutOfRange)?,
    ))
}

fn decode_port(value: &serde_json::Value) -> Result<Port, ContractError> {
    let int = decode_safe_int(value)?;
    if int < 1 {
        return Err(ContractError::OutOfRange);
    }
    Ok(Port(
        u16::try_from(int).map_err(|_| ContractError::OutOfRange)?,
    ))
}

fn decode_rpc_client_id(value: &serde_json::Value) -> Result<RpcClientId, ContractError> {
    let int = decode_safe_int(value)?;
    if int < 0 {
        return Err(ContractError::OutOfRange);
    }
    Ok(RpcClientId(
        u64::try_from(int).map_err(|_| ContractError::OutOfRange)?,
    ))
}

fn decode_safe_int_newtype(value: &serde_json::Value) -> Result<SafeInt, ContractError> {
    Ok(SafeInt(decode_safe_int(value)?))
}

macro_rules! int_newtype {
    ($name:ident($inner:ty), $transform:path) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name($inner);

        impl WireInt for $name {
            /// Decodes a JSON integer within the JS safe range, then the schema range.
            fn decode_json(value: &serde_json::Value) -> Result<Self, ContractError> {
                $transform(value)
            }
        }

        impl $name {
            /// The wrapped integer.
            pub fn get(self) -> $inner {
                self.0
            }
        }

        impl From<$name> for $inner {
            /// The wrapped integer.
            fn from(value: $name) -> $inner {
                value.0
            }
        }

        impl std::fmt::Display for $name {
            /// Prints the wrapped integer.
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                std::fmt::Display::fmt(&self.0, f)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let value =
                    serde_json::Value::deserialize(deserializer).map_err(D::Error::custom)?;
                <Self as WireInt>::decode_json(&value).map_err(D::Error::custom)
            }
        }
    };
}

int_newtype!(NonNegativeInt(u64), decode_non_negative_int);
int_newtype!(PositiveInt(u64), decode_positive_int);
int_newtype!(Port(u16), decode_port);
int_newtype!(RpcClientId(u64), decode_rpc_client_id);
int_newtype!(SafeInt(i64), decode_safe_int_newtype);

macro_rules! literal_enum {
    ($name:ident { $($variant:ident => $value:literal),* $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $value)] $variant,)*
        }

        impl $name {
            /// Every literal in TS declaration order.
            pub const ALL: &'static [Self] = &[ $($name::$variant),* ];

            /// The exact wire string of this literal.
            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $value,)*
                }
            }
        }
    };
}

literal_enum!(DpopFailureReason {
    TimeWindow => "time_window",
    KeyMismatch => "key_mismatch",
    RequestMismatch => "request_mismatch",
    TokenMismatch => "token_mismatch",
    Replay => "replay",
    InvalidProof => "invalid_proof",
});

literal_enum!(ClientSurface {
    Web => "web",
    Desktop => "desktop",
    Mobile => "mobile",
    Cli => "cli",
});

literal_enum!(ClientOs {
    MacOS => "macOS",
    Windows => "Windows",
    Linux => "Linux",
    Ios => "iOS",
    Android => "Android",
    ChromeOS => "ChromeOS",
    Other => "other",
    Unknown => "unknown",
});

literal_enum!(ClientDeviceType {
    Desktop => "desktop",
    Phone => "phone",
    Tablet => "tablet",
    Unknown => "unknown",
});

literal_enum!(ClientWebDeployment {
    Hosted => "hosted",
    Server => "server",
});

literal_enum!(ClientConnectionMethod {
    Direct => "direct",
    Ssh => "ssh",
    Relay => "relay",
    Unknown => "unknown",
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_args_keeps_escaped_space() {
        assert_eq!(trim_unescaped_cli_arg_edges("foo\\ "), "foo\\ ");
        assert_eq!(trim_unescaped_cli_arg_edges("foo\\  "), "foo\\ ");
        assert_eq!(trim_unescaped_cli_arg_edges("a\\"), "a\\");
        assert_eq!(trim_unescaped_cli_arg_edges("  abc  "), "abc");
    }

    #[test]
    fn cli_args_keeps_escaped_nbsp() {
        assert_eq!(
            trim_unescaped_cli_arg_edges("foo\\\u{00A0}"),
            "foo\\\u{00A0}"
        );
    }

    #[test]
    fn git_ref_keeps_unicode_whitespace() {
        assert_eq!(
            GitRefName::decode("\u{3000}main\u{3000}").unwrap().as_str(),
            "\u{3000}main\u{3000}"
        );
        assert_eq!(
            GitRefName::decode("\u{00A0}x").unwrap().as_str(),
            "\u{00A0}x"
        );
        assert_eq!(GitRefName::decode(" \tmain\r\n").unwrap().as_str(), "main");
        assert!(GitRefName::decode(" \t").is_err());
        assert!(GitRefName::decode(" ").is_err());
        assert_eq!(
            GitRefName::decode("\u{3000} ").unwrap().as_str(),
            "\u{3000}"
        );
    }

    #[test]
    fn trimmed_non_empty_trims_and_rejects_blank() {
        assert_eq!(
            TrimmedNonEmptyString::decode("  id  ").unwrap().as_str(),
            "id"
        );
        assert!(TrimmedNonEmptyString::decode("  \u{00A0} ").is_err());
        assert_eq!(NonBlankString::decode("  id  ").unwrap().as_str(), "  id  ");
        assert!(NonBlankString::decode("\u{3000}").is_err());
    }

    #[test]
    fn port_rejects_out_of_range() {
        assert_eq!(Port::decode_json(&serde_json::json!(1)).unwrap(), Port(1));
        assert_eq!(
            Port::decode_json(&serde_json::json!(65535)).unwrap(),
            Port(65535)
        );
        assert_eq!(
            Port::decode_json(&serde_json::json!(0)),
            Err(ContractError::OutOfRange)
        );
        assert_eq!(
            Port::decode_json(&serde_json::json!(65536)),
            Err(ContractError::OutOfRange)
        );
        assert_eq!(
            Port::decode_json(&serde_json::json!("1")),
            Err(ContractError::NotAnInteger)
        );
        assert_eq!(
            Port::decode_json(&serde_json::json!(1.5)),
            Err(ContractError::NotAnInteger)
        );
        assert_eq!(
            Port::decode_json(&serde_json::json!(9_007_199_254_740_992.0)),
            Err(ContractError::NotAnInteger)
        );
    }

    #[test]
    fn int_deserialize_roundtrips() {
        assert_eq!(
            serde_json::from_str::<NonNegativeInt>("0").unwrap(),
            NonNegativeInt(0)
        );
        assert!(serde_json::from_str::<NonNegativeInt>("-1").is_err());
        assert_eq!(
            serde_json::from_str::<RpcClientId>("9007199254740991").unwrap(),
            RpcClientId(9_007_199_254_740_991)
        );
    }

    #[test]
    fn safe_int_follows_js_safe_integer_rules() {
        assert_eq!(
            SafeInt::decode_json(&serde_json::json!(9_007_199_254_740_991i64)).unwrap(),
            SafeInt(9_007_199_254_740_991i64)
        );
        assert_eq!(
            SafeInt::decode_json(&serde_json::json!(9_007_199_254_740_992i64)),
            Err(ContractError::NotAnInteger)
        );
        assert_eq!(
            SafeInt::decode_json(&serde_json::json!(1.0)).unwrap(),
            SafeInt(1)
        );
        assert_eq!(
            SafeInt::decode_json(&serde_json::json!(1.5)),
            Err(ContractError::NotAnInteger)
        );
        assert_eq!(serde_json::from_str::<SafeInt>("1.0").unwrap(), SafeInt(1));
        assert_eq!(serde_json::to_string(&SafeInt(1)).unwrap(), "1");
        assert_eq!(SafeInt(1).get(), 1);
    }

    #[test]
    fn literals_map_to_wire_strings() {
        assert_eq!(DpopFailureReason::ALL.len(), 6);
        assert_eq!(ClientOs::MacOS.as_str(), "macOS");
        assert_eq!(
            serde_json::from_str::<ClientSurface>("\"web\"").unwrap(),
            ClientSurface::Web
        );
        assert!(serde_json::from_str::<ClientSurface>("\"nope\"").is_err());
    }

    #[test]
    fn string_deserialize_rejects_non_strings() {
        assert!(serde_json::from_str::<TrimmedString>("5").is_err());
        assert!(serde_json::from_str::<TrimmedString>("\"abc\"").is_ok());
    }

    #[test]
    fn newtype_ergonomics() {
        let port = Port::decode_json(&serde_json::json!(8080)).unwrap();
        assert_eq!(port.get(), 8080);
        assert_eq!(u16::from(port), 8080);
        assert_eq!(port.to_string(), "8080");
        assert_eq!(
            "  a ".parse::<TrimmedNonEmptyString>().unwrap(),
            TrimmedNonEmptyString::decode("a").unwrap()
        );
        assert!("   ".parse::<TrimmedNonEmptyString>().is_err());
    }
}
