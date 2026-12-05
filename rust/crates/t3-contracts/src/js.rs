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
