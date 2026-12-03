//! Shared owner-settings JSON parser for the engine and the thin launcher.
use serde_json::Value;

/// A SETTINGS file read the way JavaScript reads it for one class only: each number outside the f64 range (JavaScript's `Infinity`, which no
/// setting accepts) becomes `null`, so only that key is invalid (every reader treats `null` as "not set" and falls to the next source, the
/// default at the end) and the rest of the file still counts (#569). Returns the value and how many numbers were replaced. `None` when the text
/// still does not parse for serde: a lone surrogate escape or nesting past serde's limit stays "readable only by JavaScript"
/// (the caller handles those cases with its failure policy).
pub fn parse_settings_as_js(txt: &str) -> Option<(Value, usize)> {
    if let Ok(v) = serde_json::from_str::<Value>(txt) {
        return Some((v, 0));
    }
    let (fixed, replaced) = null_out_of_range_numbers(txt);
    if replaced == 0 {
        return None;
    }
    serde_json::from_str::<Value>(&fixed).ok().map(|v| (v, replaced))
}

/// `txt` with every number token outside the f64 range (outside strings) written as `null`, and how many there were.
fn null_out_of_range_numbers(txt: &str) -> (String, usize) {
    let char_at = |at: usize| txt.get(at..).and_then(|s| s.chars().next());
    let (mut out, mut i, mut replaced, mut in_str) = (String::with_capacity(txt.len()), 0usize, 0usize, false);
    while let Some(ch) = char_at(i) {
        let w = ch.len_utf8();
        if in_str {
            // copy the escape pair or the character whole, so a multi-byte character is never split
            let n = if ch == '\\' { w + char_at(i + w).map_or(0, char::len_utf8) } else { w };
            out.push_str(txt.get(i..i + n).unwrap_or(""));
            if ch == '"' {
                in_str = false;
            }
            i += n;
        } else if ch == '"' {
            in_str = true;
            out.push('"');
            i += w;
        } else if ch == '-' || ch.is_ascii_digit() {
            let start = i;
            while char_at(i).is_some_and(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E')) {
                i += 1;
            }
            let tok = txt.get(start..i).unwrap_or("");
            // only a token that is a JSON number can overflow: Rust's f64 parser also reads `01e400`, which JavaScript rejects
            if is_json_number(tok) && tok.parse::<f64>().is_ok_and(f64::is_infinite) {
                replaced += 1;
                out.push_str("null");
            } else {
                out.push_str(tok);
            }
        } else {
            out.push(ch);
            i += w;
        }
    }
    (out, replaced)
}

/// True when `tok` is a number by the JSON grammar: `-? (0 | [1-9][0-9]*) (. [0-9]+)? ([eE] [+-]? [0-9]+)?`, nothing before or after.
pub(super) fn is_json_number(tok: &str) -> bool {
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let rest = tok.strip_prefix('-').unwrap_or(tok);
    let int = digits(rest);
    let Some(after_int) = rest.get(int..) else {
        return false;
    };
    if int == 0 || (int > 1 && rest.starts_with('0')) {
        return false;
    }
    let after_frac = match after_int.strip_prefix('.') {
        Some(f) if digits(f) > 0 => f.get(digits(f)..).unwrap_or("!"),
        Some(_) => return false,
        None => after_int,
    };
    match after_frac.strip_prefix(['e', 'E']) {
        Some(e) => {
            let e = e.strip_prefix(['+', '-']).unwrap_or(e);
            digits(e) > 0 && e.get(digits(e)..).is_some_and(str::is_empty)
        }
        None => after_frac.is_empty(),
    }
}
