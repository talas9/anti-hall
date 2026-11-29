//! JavaScript white space and `String.prototype.trim` (the core of `checks::guardkit::text`, which re-exports them):
//! lower layers trim a version or a setting the way the Node scripts did without depending on the scan layer.

/// True for what JavaScript treats as white space (`\s`, `String.prototype.trim`): the ECMAScript WhiteSpace and
/// LineTerminator sets. Rust's `char::is_whitespace` differs (it includes U+0085 and lacks U+FEFF), so it is not used.
///
/// Mirrors the ECMAScript `\s` class; the same set is shipped as `guardkit.js_space` for regexes.
pub fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// `String.prototype.trim`.
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}
