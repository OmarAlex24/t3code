//! URL-safe base64 with two decoding strictness levels.

use base64::{
    Engine, alphabet,
    engine::DecodePaddingMode,
    engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig},
};

const CANONICAL_LAST_CHARS_2: &[u8; 4] = b"AQgw";
const CANONICAL_LAST_CHARS_3: &[u8; 16] = b"AEIMQUYcgkosw048";

/// Encode bytes as URL-safe base64 without padding.
#[must_use]
pub fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Decode one JOSE compact segment: URL-safe alphabet only, canonical padding tails, no padding
/// characters allowed.
pub fn decode_canonical(segment: &str) -> Option<Vec<u8>> {
    let bytes = segment.as_bytes();
    for &byte in bytes {
        if !(byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_') {
            return None;
        }
    }
    match bytes.len() % 4 {
        0 => {}
        2 => match bytes.last() {
            Some(&last) if CANONICAL_LAST_CHARS_2.contains(&last) => {}
            _ => return None,
        },
        3 => match bytes.last() {
            Some(&last) if CANONICAL_LAST_CHARS_3.contains(&last) => {}
            _ => return None,
        },
        _ => return None,
    }
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(segment)
        .ok()
}

/// Lenient decode from `effect/encoding/Base64Url.ts`: strips CR/LF, tolerates missing or full
/// padding and non-zero trailing bits, but still requires the URL-safe alphabet.
pub fn decode_lenient(value: &str) -> Option<Vec<u8>> {
    let cleaned: String = value
        .chars()
        .filter(|character| *character != '\r' && *character != '\n')
        .collect();
    if cleaned.ends_with('=') {
        if !cleaned.len().is_multiple_of(4) {
            return None;
        }
    } else if cleaned.len() % 4 == 1 {
        return None;
    }
    let without_padding = cleaned.trim_end_matches('=');
    if cleaned.len() - without_padding.len() > 2 {
        return None;
    }
    if !without_padding
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return None;
    }
    let engine = lenient_engine();
    engine.decode(&cleaned).ok()
}

fn lenient_engine() -> GeneralPurpose {
    GeneralPurpose::new(
        &alphabet::URL_SAFE,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_is_url_safe_without_padding() {
        assert_eq!(encode(&[0xfb, 0xff]), "-_8");
        assert_eq!(encode(b""), "");
    }

    #[test]
    fn canonical_accepts_only_canonical_tails() {
        assert!(decode_canonical("AQ").is_some());
        assert_eq!(decode_canonical("AQ").as_deref(), Some(&[0x01u8][..]));
        assert!(decode_canonical("AR").is_none());
        assert!(decode_canonical("A").is_none());
        assert!(decode_canonical("AQ==").is_none());
        assert!(decode_canonical("A+").is_none());
        assert!(decode_canonical("QQ").is_some());
        assert!(decode_canonical("").is_some());
    }

    #[test]
    fn lenient_tolerates_padding_and_trailing_bits() {
        assert!(decode_lenient("AQ").is_some());
        assert_eq!(decode_lenient("AR").as_deref(), Some(&[0x01u8][..]));
        assert!(decode_lenient("A").is_none());
        assert_eq!(decode_lenient("AQ==").as_deref(), Some(&[0x01u8][..]));
        assert!(decode_lenient("A+").is_none());
        assert_eq!(decode_lenient("A\rQ==\n").as_deref(), Some(&[0x01u8][..]));
        assert_eq!(decode_lenient(""), Some(Vec::new()));
    }
}
