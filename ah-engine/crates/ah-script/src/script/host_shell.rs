//! Shell-text scanners of the `command` check as host functions (the character-by-character walks were the bulk of the check's
//! CPU when run in the interpreter). Each is a line-for-line port of the plugin's reference function in
//! `engine/logic/command.js`, which stays in the script as the differential oracle (`tokenizeQuotedJs`,
//! `extractSubstitutionsJs`, `splitSegmentsDetailedJs`, `scannersReference`): `tests` below runs both on a fixed fixture set,
//! a generated shell-ish alphabet and the replay and real-command corpora, and requires zero differences.
//!
//! | raw function | what it does |
//! |---|---|
//! | `shellTokenize(segment)` | the quote-respecting words of a segment (`tokenizeQuotedRaw`) |
//! | `shellSubstitutions(text)` | the bodies of `$(...)` and backtick substitutions, heredoc bodies skipped (`extractSubstitutionsRaw`) |
//! | `shellSplit(cmd)` | `[segments, delimiters]` of a command line (`splitSegmentsDetailedRaw`) |
//!
//! Strings are scanned as `char` vectors; every special character is ASCII or BMP, so splitting by code point instead of by
//! UTF-16 unit changes nothing (a surrogate pair is never torn apart in the output).

use crate::checks::git::tokenize::{ArithScan, js_trim, parse_heredoc_at};
use crate::defaults;
use rquickjs::{Ctx, Function, Object};
use std::collections::HashMap;

/// The character at `i`, as JavaScript's `s[i]` (nothing past the end).
fn at(v: &[char], i: usize) -> Option<char> {
    v.get(i).copied()
}

/// What sh, bash and zsh split words on: space, tab, newline. A carriage return, vertical tab, form feed or no-break space is part
/// of its word.
pub(super) fn shell_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n')
}

/// `tokenizeQuotedRaw`: words split on the shell's blanks outside quotes, the quote characters removed.
pub fn tokenize(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let (mut cur, mut q, mut any) = (String::new(), None::<char>, false);
    let mut chars = segment.chars().peekable();
    while let Some(c) = chars.next() {
        // outside single quotes the shell takes out a backslash-newline, joining the lines; `\\` is a literal backslash, so the
        // newline after it stays
        if c == '\\' && q != Some('\'') {
            if chars.next_if_eq(&'\n').is_some() {
                continue;
            }
            if chars.next_if_eq(&'\\').is_some() {
                cur.push_str("\\\\");
                any = true;
                continue;
            }
        }
        if let Some(open) = q {
            if c == open {
                q = None;
            } else {
                cur.push(c);
            }
            any = true;
            continue;
        }
        if c == '\'' || c == '"' {
            q = Some(c);
            any = true;
            continue;
        }
        if shell_blank(c) {
            if any {
                tokens.push(std::mem::take(&mut cur));
                any = false;
            }
            continue;
        }
        cur.push(c);
        any = true;
    }
    if any {
        tokens.push(cur);
    }
    tokens
}

/// `extractSubstitutionsRaw`: the walk that reads comments as text, plus whatever only another walk finds: one that skips
/// comments (an apostrophe in a comment opens a quote in the first walk and hides every substitution after it), and both again on
/// the text with each backslash-newline taken out (`$\<NL>(cmd)`). The union only ever adds.
pub fn substitutions(text: &str) -> Vec<String> {
    let mut found = substitutions_walk(text, false);
    let joined = text.contains("\\\n").then(|| text.replace("\\\n", ""));
    // the same join, but not inside a comment, where the shell joins nothing
    let outside = text.contains("\\\n").then(|| join_outside_comments(text)).filter(|t| Some(t) != joined.as_ref());
    let readings = [(Some(text), true), (joined.as_deref(), false), (joined.as_deref(), true), (outside.as_deref(), false), (outside.as_deref(), true)];
    for (t, comments) in readings {
        let Some(t) = t.filter(|t| !comments || t.contains('#')) else { continue };
        // how many of each body the readings before this one found: it adds only what it finds beyond that
        let mut have: HashMap<String, usize> = HashMap::new();
        for s in &found {
            *have.entry(s.clone()).or_default() += 1;
        }
        for s in substitutions_walk(t, comments) {
            match have.get_mut(&s).filter(|n| **n > 0) {
                Some(n) => *n -= 1,
                None => found.push(s),
            }
        }
    }
    found
}

/// Whether an odd number of backslashes stands before `p`, looking no further back than `floor`.
///
/// `floor` here and below is the newline that ended the last skipped comment (0: none). Nothing in a comment escapes or joins, so no
/// look back crosses it.
fn escaped(s: &[char], p: usize, floor: usize) -> bool {
    s.get(floor..p).unwrap_or_default().iter().rev().take_while(|&&c| c == '\\').count() % 2 == 1
}

/// `at` with the backslash-newline pairs before it stepped over: the shell takes them out before it reads on.
fn unjoined(s: &[char], mut at: usize, floor: usize) -> usize {
    while at >= floor + 2 && s.get(at - 1) == Some(&'\n') && s.get(at - 2) == Some(&'\\') && !escaped(s, at - 2, floor) {
        at -= 2;
    }
    at
}

/// The position before the blanks (and removed backslash-newlines) that end at `p`.
fn before_blanks(s: &[char], p: usize, floor: usize) -> usize {
    let mut p = unjoined(s, p, floor);
    while p > floor && matches!(at(s, p - 1), Some(' ' | '\t')) {
        p = unjoined(s, p - 1, floor);
    }
    p
}

/// Whether what ends at `p` is the start of the text or an operator a command can follow.
fn command_follows(s: &[char], p: usize, floor: usize) -> bool {
    p == 0 || (!escaped(s, p - 1, floor) && matches!(at(s, p - 1), Some('\n' | ';' | '&' | '|' | '(')))
}

/// Whether one of command.test_keywords ends at `p` and itself stands at command position (`then (x)`, not `echo then (x)`).
fn keyword_ends(s: &[char], p: usize, floor: usize) -> bool {
    let start = p - s.get(..p).unwrap_or_default().iter().rev().take_while(|c| c.is_ascii_lowercase()).count();
    let word: String = s.get(start..p).unwrap_or_default().iter().collect();
    defaults::raw("command.test_keywords").strings().contains(&word.as_str()) && command_follows(s, before_blanks(s, start, floor), floor)
}

/// Whether the `(` at `pos` opens a subshell: it stands where a command starts. Anywhere else it may be part of a word (`$(`, `a=(`,
/// `=~ (`, a glob), whose `)` ends no word, so a `#` after it stays text. `closed`: just after the last `)` that ended a subshell.
fn operator_paren(s: &[char], pos: usize, floor: usize, closed: usize) -> bool {
    let p = before_blanks(s, pos, floor);
    if command_follows(s, p, floor) {
        return true;
    }
    if escaped(s, p - 1, floor) {
        return false;
    }
    match at(s, p - 1) {
        // after a subshell or a case pattern, or the `()` of a function
        Some(')') => {
            let q = before_blanks(s, p - 1, floor);
            closed == p || (q > 0 && at(s, q - 1) == Some('('))
        }
        Some('{') => command_follows(s, before_blanks(s, p - 1, floor), floor),
        _ => keyword_ends(s, p, floor),
    }
}

/// Open the `(` at `pos` in `parens`: inside a `(` that is part of a word, every `(` is one too.
fn open_paren(parens: &mut Vec<bool>, s: &[char], pos: usize, floor: usize, closed: usize) {
    let inside = parens.last().copied().unwrap_or(true);
    parens.push(inside && operator_paren(s, pos, floor, closed));
}

/// Whether the `#` at `hash` starts a comment: it starts a word, or follows a `)` that ended a subshell (`closed`: the index just after
/// the last such one).
fn comment_start(s: &[char], hash: usize, closed: usize, floor: usize) -> bool {
    let p = unjoined(s, hash, floor);
    p == 0 || (!escaped(s, p - 1, floor) && (closed == p || at(s, p - 1).is_some_and(word_start)))
}

/// `text` with each backslash-newline outside single quotes and comments taken out.
fn join_outside_comments(text: &str) -> String {
    let s: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let (mut i, mut single, mut double, mut closed, mut floor) = (0usize, false, false, 0usize, 0usize);
    let mut parens: Vec<bool> = Vec::new();
    while let Some(c) = at(&s, i) {
        if single {
            single = c != '\'';
        } else if c == '\\' {
            if at(&s, i + 1) != Some('\n') {
                out.push(c);
                out.extend(at(&s, i + 1));
            }
            i += 2;
            continue;
        } else if c == '"' {
            double = !double;
        } else if !double {
            match c {
                '\'' => single = true,
                '(' => open_paren(&mut parens, &s, i, floor, closed),
                ')' if parens.pop().unwrap_or(true) => closed = i + 1,
                '#' if comment_start(&s, i, closed, floor) || (i > 0 && at(&s, i - 1) == Some('(')) => {
                    while let Some(x) = at(&s, i).filter(|&x| x != '\n') {
                        out.push(x);
                        i += 1;
                    }
                    floor = i;
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// One walk of [`substitutions`]; `comments`: an unquoted `#` that starts a word ends the line.
fn substitutions_walk(text: &str, comments: bool) -> Vec<String> {
    let s: Vec<char> = text.chars().collect();
    let n = s.len();
    let mut st = ArithScan::new();
    let mut found = Vec::new();
    let (mut i, mut in_single, mut in_double) = (0usize, false, false);
    let (mut parens, mut closed, mut floor) = (Vec::<bool>::new(), 0usize, 0usize);
    while i < n {
        let Some(c) = at(&s, i) else { break };
        let c2 = at(&s, i + 1);
        let comment = comments && !in_single && !in_double && c == '#';
        if comment && (comment_start(&s, i, closed, floor) || (i > 0 && at(&s, i - 1) == Some('(') && !escaped(&s, i - 1, floor))) {
            while at(&s, i).is_some_and(|x| x != '\n') {
                i += 1;
            }
            floor = i;
            continue;
        }
        if !in_single
            && !in_double
            && c == '<'
            && c2 == Some('<')
            && let Some(h) = parse_heredoc_at(&s, i, &mut st)
        {
            // the rest of the opener line (`cat <<EOF \<NL>$(cmd)`, `cat <<'EOF' $(cmd)`) is ordinary command text: its substitutions run
            let rest: String = s.get(h.opener_end..i + h.opener_len).unwrap_or_default().iter().collect();
            if !rest.is_empty() {
                found.extend(substitutions_walk(&rest, comments));
            }
            if h.quoted {
                i = h.end;
            } else {
                i += h.opener_len;
                if at(&s, i) == Some('\n') {
                    i += 1;
                }
            }
            continue;
        }
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if !in_double && c == '$' && c2 == Some('\'') {
            i += 2;
            while at(&s, i).is_some_and(|x| x != '\'') {
                i += if at(&s, i) == Some('\\') { 2 } else { 1 };
            }
            i += 1;
            continue;
        }
        if !in_double && c == '\'' {
            in_single = true;
            i += 1;
            continue;
        }
        // #972 wave 2: a backslash outside single quotes makes the next character literal: an escaped backtick or `\$(` in a quoted
        // argument (`gh issue comment --body "run \`git pull\`"`) is text, not a substitution
        if c == '\\' {
            i += 2;
            continue;
        }
        if c == '"' {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if c == '$' && c2 == Some('(') {
            let (mut depth, mut j) = (1usize, i + 2);
            let mut inner = String::new();
            while j < n && depth > 0 {
                let Some(cj) = at(&s, j) else { break };
                if cj == '(' {
                    depth += 1;
                } else if cj == ')' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                inner.push(cj);
                j += 1;
            }
            if !js_trim(&inner).is_empty() {
                found.push(inner);
            }
            i = j + 1;
            continue;
        }
        if c == '`' {
            let mut j = i + 1;
            let mut inner = String::new();
            while let Some(x) = at(&s, j).filter(|&x| x != '`') {
                inner.push(x);
                j += 1;
            }
            if !js_trim(&inner).is_empty() {
                found.push(inner);
            }
            i = j + 1;
            continue;
        }
        if !in_double && c == '(' {
            open_paren(&mut parens, &s, i, floor, closed);
        } else if !in_double && c == ')' && parens.pop().unwrap_or(true) {
            closed = i + 1;
        }
        i += 1;
    }
    found
}

/// The `[ \t\n;&|]` test of a comment start: the character before an unquoted `#`.
fn word_start(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | ';' | '&' | '|')
}

#[derive(Default)]
struct Splitter {
    segments: Vec<String>,
    delims: Vec<&'static str>,
    cur: String,
    /// The subshells open here (`(`, `$(` or a backtick, and its number).
    open: Vec<(char, usize)>,
    scopes: Scopes,
    /// For each open `(`: whether it is a subshell.
    parens: Vec<bool>,
    /// Inside `[[ … ]]`, and the open `case … esac`: there a `(` after a newline or a `|` can be part of a pattern.
    test: bool,
    /// One per open `case`, with the number of `(` open around it; `None` when the word may not be the keyword.
    cases: Vec<Option<usize>>,
}

/// The subshells around the segments of one split. Kept as a tree, so it grows with the text and not with the square of its nesting.
#[derive(Default, Debug)]
pub struct Scopes {
    /// The subshell around subshell `i + 1` (0: none). A subshell's number is larger than the number of the one around it.
    parents: Vec<usize>,
    /// The innermost subshell around each segment (0: none).
    of: Vec<usize>,
}

impl Splitter {
    fn flush(&mut self, delim: &'static str) {
        if !js_trim(&self.cur).is_empty() {
            self.note_words();
            self.segments.push(std::mem::take(&mut self.cur));
            self.delims.push(delim);
            self.scopes.of.push(self.open.last().map_or(0, |o| o.1));
        }
        self.cur.clear();
    }

    /// Follow the `[[` and `case` words of the segment that ends here.
    fn note_words(&mut self) {
        let words: Vec<&str> = self.cur.split(shell_blank).filter(|w| !w.is_empty()).collect();
        for (k, word) in words.iter().enumerate() {
            match *word {
                "[[" => self.test = true,
                "]]" => self.test = false,
                "case" => self.cases.push((k == 0 || words.get(k + 2) == Some(&"in")).then_some(self.parens.len())),
                w if k == 0 && w.strip_prefix("esac").is_some_and(|r| r.is_empty() || r.starts_with(['<', '>'])) => {
                    self.cases.pop();
                }
                _ => {}
            }
        }
    }

    /// Whether a `)` here may be part of a pattern, so that only a word start begins a comment.
    fn in_pattern_text(&self) -> bool {
        self.test || !self.cases.is_empty()
    }

    /// Whether a `)` here closes a case pattern: no `(` was opened since its `case`. It ends no subshell.
    fn ends_pattern(&self) -> bool {
        self.cases.last() == Some(&Some(self.parens.len()))
    }

    fn enter(&mut self, kind: char) {
        self.scopes.parents.push(self.open.last().map_or(0, |o| o.1));
        self.open.push((kind, self.scopes.parents.len()));
    }

    /// End the innermost subshell when it is one of `kind`.
    fn leave(&mut self, kind: char) -> bool {
        let ends = self.open.last().is_some_and(|o| o.0 == kind);
        if ends {
            self.open.pop();
        }
        ends
    }
}

/// `splitSegmentsDetailedRaw`: `(segments, delims)`, delims[i] being what terminated segments[i].
pub fn split_detailed(text: &str) -> (Vec<String>, Vec<&'static str>) {
    let sp = split(text);
    (sp.segments, sp.delims)
}

/// [`split_detailed`] with the subshells around each segment: what a `cd` inside one changes ends with it.
pub fn split_scoped(text: &str) -> (Vec<String>, Vec<&'static str>, Scopes) {
    let sp = split(text);
    (sp.segments, sp.delims, sp.scopes)
}

fn split(text: &str) -> Splitter {
    let cmd: Vec<char> = text.chars().collect();
    let n = cmd.len();
    let mut st = ArithScan::new();
    let mut sp = Splitter::default();
    let (mut i, mut in_single, mut in_double, mut in_tick) = (0usize, false, false, false);
    let mut nest: Vec<char> = Vec::new();
    let mut esc_end: i64 = -1;
    // `closed`: just after the last `)` that ended one; `crlf`: just after the
    // last CR LF continuation, which is read as a blank that starts no comment
    let (mut closed, mut crlf) = (0usize, 0usize);
    // the newline that ended the last skipped comment (see `escaped`)
    let mut floor = 0usize;
    // the pending heredoc: (end of its opener line, end of its body)
    let mut heredoc: Option<(usize, usize)> = None;
    while i < n {
        if let Some((line_end, end)) = heredoc
            && i >= line_end
        {
            sp.flush("heredoc");
            i = i.max(end);
            heredoc = None;
            in_single = false;
            in_double = false;
            continue;
        }
        let Some(c) = at(&cmd, i) else { break };
        let c2 = at(&cmd, i + 1);
        if in_single {
            sp.cur.push(c);
            if c == '\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if c == '\\'
                && let Some(d) = c2
            {
                sp.cur.push(c);
                sp.cur.push(d);
                i += 2;
                continue;
            }
            sp.cur.push(c);
            if c == '"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if c == '$' && c2 == Some('\'') {
            let mut j = i + 2;
            while at(&cmd, j).is_some_and(|x| x != '\'') {
                j += if at(&cmd, j) == Some('\\') { 2 } else { 1 };
            }
            j = (j + 1).min(n);
            sp.cur.extend(cmd.get(i..j).unwrap_or_default());
            i = j;
            continue;
        }
        if c == '\'' {
            in_single = true;
            sp.cur.push(c);
            i += 1;
            continue;
        }
        if c == '"' {
            in_double = true;
            sp.cur.push(c);
            i += 1;
            continue;
        }
        if c == '\\' && (c2 == Some('\n') || (c2 == Some('\r') && cmd.get(i + 2) == Some(&'\n'))) {
            // a backslash-newline is taken out, as the shell does; the CR LF form keeps its old reading (a blank)
            if c2 == Some('\r') {
                sp.cur.push(' ');
                i += 3;
                crlf = i;
            } else {
                i += 2;
            }
            esc_end = i as i64;
            continue;
        }
        if c == '\\'
            && let Some(d) = c2
        {
            sp.cur.push(c);
            sp.cur.push(d);
            i += 2;
            esc_end = i as i64;
            continue;
        }
        if c == '#' && nest.is_empty() && !in_tick && (crlf == 0 || crlf != i) && comment_start(&cmd, i, if sp.in_pattern_text() { 0 } else { closed }, floor) {
            i = cmd.get(i..).unwrap_or_default().iter().position(|&x| x == '\n').map_or(n, |p| p + i);
            floor = i;
            continue;
        }
        if c == '<'
            && c2 == Some('<')
            && heredoc.is_none()
            && let Some(h) = parse_heredoc_at(&cmd, i, &mut st)
        {
            sp.cur.extend(cmd.get(i..h.opener_end).unwrap_or_default());
            i = h.opener_end;
            if let Some(le) = h.line_end {
                heredoc = Some((le, h.end));
            }
            continue;
        }
        if c == '&' && c2 == Some('&') {
            sp.flush("&&");
            i += 2;
            continue;
        }
        if c == '|' && c2 == Some('|') {
            sp.flush("||");
            i += 2;
            continue;
        }
        if c == '|' {
            sp.flush("|");
            i += 1;
            continue;
        }
        if c == ';' {
            sp.flush(";");
            i += 1;
            continue;
        }
        if c == '&' && ((esc_end != i as i64 && i > 0 && matches!(at(&cmd, i - 1), Some('>' | '<'))) || c2 == Some('>')) {
            sp.cur.push(c);
            i += 1;
            continue;
        }
        if c == '&' {
            sp.flush("&");
            i += 1;
            continue;
        }
        if c == '\n' {
            sp.flush("\n");
            i += 1;
            continue;
        }
        if matches!(c, ')' | '(' | '{' | '}') {
            if c == '(' || c == '{' {
                nest.push(c);
            } else if nest.last() == Some(&(if c == ')' { '(' } else { '{' })) {
                nest.pop();
            }
            // flush first: the segment that ends here may hold the `case` this `)` belongs to
            sp.flush("group");
            if c == '(' {
                open_paren(&mut sp.parens, &cmd, i, floor, closed);
                sp.enter('(');
            } else if c == ')' {
                if sp.ends_pattern() {
                    closed = i + 1;
                } else {
                    if sp.parens.pop().unwrap_or(true) {
                        closed = i + 1;
                    }
                    sp.leave('(');
                }
            }
            i += 1;
            continue;
        }
        if c == '$' && c2 == Some('(') {
            nest.push('(');
            sp.flush("subst");
            sp.parens.push(false);
            sp.enter('(');
            i += 2;
            continue;
        }
        if c == '`' {
            in_tick = !in_tick;
            sp.flush("subst");
            if !sp.leave('`') {
                sp.enter('`');
            }
            i += 1;
            continue;
        }
        if c == '$' && c2 == Some('[') {
            nest.push('[');
            sp.cur.push_str("$[");
            i += 2;
            continue;
        }
        if c == '[' && nest.last() == Some(&'[') {
            nest.push('[');
        } else if c == ']' && nest.last() == Some(&'[') {
            nest.pop();
        }
        sp.cur.push(c);
        i += 1;
    }
    sp.flush("end");
    sp
}

/// The directory to judge segment `i` in: leaving a subshell puts back the one it started in. `saved` holds the subshells open so
/// far, each with the directory before it.
pub fn scoped_dir<T: Clone>(saved: &mut Vec<(usize, T)>, scopes: &Scopes, i: usize, mut dir: T) -> T {
    let mut id = scopes.of.get(i).copied().unwrap_or(0);
    let mut entered = Vec::new();
    loop {
        // a saved subshell numbered above `id` is not around this segment: it has ended
        while let Some((_, before)) = saved.pop_if(|s| s.0 > id) {
            dir = before;
        }
        if id == 0 || saved.last().is_some_and(|s| s.0 == id) {
            break;
        }
        entered.push(id);
        id = id.checked_sub(1).and_then(|p| scopes.parents.get(p)).copied().unwrap_or(0);
    }
    saved.extend(entered.into_iter().rev().map(|id| (id, dir.clone())));
    dir
}

/// Add the shell scanners to `ahHost`.
pub fn install<'a>(c: &Ctx<'a>, h: &Object<'a>) -> rquickjs::Result<()> {
    h.set("shellTokenize", Function::new(c.clone(), |s: String| tokenize(&s))?)?;
    h.set("shellSubstitutions", Function::new(c.clone(), |s: String| substitutions(&s))?)?;
    h.set(
        "shellSplit",
        Function::new(c.clone(), |s: String| -> Vec<Vec<String>> {
            let (segments, delims) = split_detailed(&s);
            vec![segments, delims.into_iter().map(str::to_string).collect()]
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checks::guardkit::text::is_js_space;
    use serde_json::{Value, json};

    /// What `scannersWith` returns for one command, computed by the native functions directly.
    fn native(cmd: &str) -> Value {
        let (segments, delims) = split_detailed(cmd);
        let mut subs: Vec<Vec<String>> = Vec::new();
        let mut queue = vec![cmd.to_string()];
        let mut k = 0;
        while k < queue.len() && k < 64 {
            let f = substitutions(&queue[k]);
            queue.extend(f.iter().cloned());
            subs.push(f);
            k += 1;
        }
        let tokens: Vec<Vec<String>> = segments.iter().map(|s| tokenize(s)).collect();
        json!({"segments": segments, "delims": delims, "tokens": tokens, "subs": subs})
    }

    /// Commands the reference walks and the native ones must read the same: each a quoting, comment, heredoc, substitution or
    /// arithmetic corner of the shell grammar the scanners model.
    const FIXTURES: &[&str] = &[
        "",
        " ",
        "ls -la",
        "cd app && npm test | tail -5; echo done",
        "echo 'a ; b' \"c && d\" e\\ f",
        "git commit -m \" ; npm test ; echo \"",
        "git commit -m \\\" ; npm test ; echo \\\"",
        "x=$'a\\' # '; go build",
        "echo $(npm run build) `ls` \"$(a)\" '$(b)'",
        "echo $(echo $(a (b) c) d) e",
        "echo $(unterminated",
        "echo `unterminated",
        "cat <<EOF | git commit -F -\nbody $(not run) `x`\nEOF\nnpm test",
        "cat <<'EOF'\n$(quoted)\nEOF\necho $(after)",
        "cat <<-EOF\n\tbody\n\tEOF\nls",
        "cat <<EOF\nno terminator",
        "cat <<EOF",
        "echo $((1<<2)) && echo <<<here",
        "echo $(( a << b )) ; cat <<X\nz\nX",
        "a # comment ; b\nc",
        "a#b ; c $#x ${#y} z",
        "echo ${x:- #} ; ls",
        "echo `# not a comment` ; ls",
        "echo a\\\nb && c",
        "echo a\\\r\nb",
        "x 2>&1 | tail ; y &> f ; z >&2 ; w <&3 ; q & r",
        "x \\>& y",
        "(a; b) && { c; d; }",
        "echo $[ 1 # 2 ] ; ls",
        "echo $[ $[ 1 ] ] && x",
        "echo é 😀 \"é\" 'é' | cat",
        "echo '😀' $'😀\\'' x",
        "\t  leading  \n  trailing  \t",
        "echo \u{a0}nbsp\u{2003}em\u{feff}bom",
        "a \\",
        "a \"b \\\" c\" d",
        "a 'b",
        "a \"b",
        "$'",
        "$'abc",
        "$(",
        "`",
        "<<",
        "<<<",
        "<<-",
        "cat <<\"E O\"\nx\nE O\n",
        "cat <<E\\OF\nx\nEOF\n",
        "cat <<$VAR\nx\n",
        "bash -c 'echo $(ls)' ; eval \"npm test\"",
        "gh issue comment 1 --body \"use \\`git pull --ff-only\\` and \\$(npm test)\" ; echo \\`ls\\`",
        "echo \"`npm test`\" \"$(cargo build)\" '`x`' \\\\`ls`",
    ];

    /// The rest of a heredoc opener line is ordinary command text (also when the line is continued with a backslash-newline, or the
    /// delimiter is quoted): its substitutions run. The reference walk and the native one read the same.
    #[test]
    fn the_substitutions_of_a_heredoc_opener_line_are_found() {
        for (cmd, want) in [
            ("cat <<EOF \\\n$(cmd)\nbody\nEOF\n", vec!["cmd"]),
            ("cat <<'EOF' $(cmd)\n$(not)\nEOF\n", vec!["cmd"]),
            ("cat <<EOF `one` \\\n`two`\nbody\nEOF\n", vec!["one", "two"]),
            ("cat <<'EOF'\n$(not)\nEOF\n", vec![]),
        ] {
            assert_eq!(substitutions(cmd), want.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "{cmd:?}");
            assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree on {cmd:?}");
        }
    }

    /// A `#` right after an emoji: the character before it is half of a surrogate pair, which the script must hand to the host whole
    /// (the lone half is not valid text there and failed the whole scan).
    #[test]
    fn a_comment_mark_after_an_emoji_is_judged_on_the_whole_character() {
        let cmds = ["cat <<EOF 😀#x\nb\nEOF\n".to_string(), "cat <<EOF a😀 #x\nb\nEOF\n".to_string()];
        assert!(differences(&cmds).is_empty());
    }

    /// A quote, a heredoc opener or a closing backslash inside a comment opens nothing: a substitution on a later line still runs.
    #[test]
    fn a_comment_hides_no_substitution_after_it() {
        for cmd in [
            "echo a # it's\necho $(cmd)",
            "echo a # it's\necho \"$(cmd)\"",
            "echo a; # say \"\necho '\"' $(cmd)",
            "echo a # <<'EOF'\necho $(cmd)",
            "echo a # tail \\\necho '#' $(cmd)",
            "(echo a # it's\necho $(cmd))",
            "echo a # it's\necho `cmd`",
            "echo ${x:- # '\n' $(cmd)}",
        ] {
            assert!(substitutions(cmd).contains(&"cmd".to_string()), "{cmd:?}: {:?}", substitutions(cmd));
            assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree on {cmd:?}");
        }
        // no comment: a `#` inside a word, escaped, quoted or in a parameter expansion leaves the quote after it a quote
        for cmd in ["echo a#'$(no)'", "echo \\ #'$(no)'", "echo \"# \" '$(no)'", "echo ${#x} '$(no)'"] {
            assert!(substitutions(cmd).is_empty(), "{cmd:?}: {:?}", substitutions(cmd));
        }
    }

    /// T-1148: a `#` after the `)` that ends a subshell, or after a removed backslash-newline, starts a comment, and a backslash at
    /// the end of a comment joins nothing: an apostrophe there hides no command after it.
    #[test]
    fn a_comment_after_a_subshell_or_a_joined_line_hides_nothing_t1148() {
        for cmd in ["(echo a)# it's\necho $(cmd)", "echo a \\\n# it's \\\necho $(cmd)", "echo a # it's \\\necho $\\\n(cmd)", "x) # y\n(a)# it's\necho `cmd`"] {
            assert!(substitutions(cmd).contains(&"cmd".to_string()), "{cmd:?}: {:?}", substitutions(cmd));
            assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree on {cmd:?}");
        }
        for cmd in ["(echo a)# it's\nnpm test", "echo a \\\n# it's \\\nnpm test"] {
            assert!(split_detailed(cmd).0.iter().any(|s| s == "npm test"), "{cmd:?}: {:?}", split_detailed(cmd).0);
            assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree on {cmd:?}");
        }
        // no comment: the `)` of a substitution, an array, an extended glob or an escape is inside a word
        for cmd in [
            "echo $(x)#; npm test",
            "echo $((1))#; npm test",
            "echo <(x)#; npm test",
            "a=(x)#; npm test",
            "echo @(x)#; npm test",
            "echo $\\\n(x)#; npm test",
            "echo \\)#; npm test",
            "echo a\\\n#b; npm test",
            "echo a \\\\\n# c; x\nnpm test",
        ] {
            assert!(split_detailed(cmd).0.iter().any(|s| s.trim() == "npm test"), "{cmd:?}: {:?}", split_detailed(cmd).0);
            assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree on {cmd:?}");
        }
        assert!(substitutions("echo $(a)# '$(no)'").iter().all(|s| s != "no"));
    }

    /// T-1148: a comment that ends in a backslash joins nothing: the comment on the next line stays one, and the apostrophe in it
    /// hides no command.
    #[test]
    fn a_backslash_at_the_end_of_a_comment_joins_nothing_t1148() {
        for (cmd, want) in [
            ("echo a # tail\\\n# it's\nnpm test", vec!["echo a ", "npm test"]),
            ("echo a # tail\\\n# it's \\\n# more'\nnpm test", vec!["echo a ", "npm test"]),
            ("# tail\\\n(echo x)# it's\nnpm test", vec!["echo x", "npm test"]),
        ] {
            assert_eq!(split_detailed(cmd).0, want, "{cmd:?}");
            assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree on {cmd:?}");
        }
        for cmd in ["echo a # tail\\\n# it's\necho $(cmd)", "echo a # tail\\\n# it's\necho $\\\n(cmd)"] {
            assert_eq!(substitutions(cmd), ["cmd"], "{cmd:?}");
            assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree on {cmd:?}");
        }
    }

    /// T-1148: a `)#` inside a word (a `[[` pattern, a case pattern, a glob) starts no comment: the commands after it still show.
    #[test]
    fn a_paren_inside_a_word_starts_no_comment_t1148() {
        for (cmd, want) in [
            ("[[ ab =~ (a)#b ]]; npm test", vec!["[[ ab =~ ", "a", "#b ]]", " npm test"]),
            ("[[ ab ==\n(a)#b ]]; npm test", vec!["[[ ab ==", "a", "#b ]]", " npm test"]),
            ("[[ ab =~ ((a))#b ]]; npm test", vec!["[[ ab =~ ", "a", "#b ]]", " npm test"]),
            ("[[ ab =~ (a|(b))#c ]]; npm test", vec!["[[ ab =~ ", "a", "b", "#c ]]", " npm test"]),
            ("case ab in x(a|b)#) echo no;; esac; npm test", vec!["case ab in x", "a", "b", "#", " echo no", " esac", " npm test"]),
            ("case ab in x|(a)#) echo no;; esac; npm test", vec!["case ab in x", "a", "#", " echo no", " esac", " npm test"]),
            ("case ab in\n(a)#b) echo no;; esac; npm test", vec!["case ab in", "a", "#b", " echo no", " esac", " npm test"]),
            ("case ab in q) :;; (a)#b) echo no;; esac; npm test", vec!["case ab in q", " :", "a", "#b", " echo no", " esac", " npm test"]),
            ("case ab in x || (a)#b) echo no;; esac; npm test", vec!["case ab in x ", "a", "#b", " echo no", " esac", " npm test"]),
            ("echo x(a)(b)#c; npm test", vec!["echo x", "a", "b", "#c", " npm test"]),
            ("echo do (a)#b; npm test", vec!["echo do ", "a", "#b", " npm test"]),
            ("echo a=(x)#y; npm test", vec!["echo a=", "x", "#y", " npm test"]),
            ("a=(\n(x)#y\n); npm test", vec!["a=", "x", "#y", " npm test"]),
            ("echo @(a|(b))#c; npm test", vec!["echo @", "a", "b", "#c", " npm test"]),
        ] {
            assert_eq!(split_detailed(cmd).0, want, "{cmd:?}");
            assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree on {cmd:?}");
        }
    }

    /// T-1148: the `)` of a subshell at command position still ends the word, so the comment after it stays one and its text hides
    /// nothing.
    #[test]
    fn a_comment_after_a_subshell_at_command_position_stays_one_t1148() {
        for (cmd, want) in [
            ("(echo x)#b ; hidden", vec!["echo x"]),
            ("((1))# it's\nnpm test", vec!["1", "npm test"]),
            ("((:))# it's\nnpm test", vec![":", "npm test"]),
            ("x() (:)# it's\nnpm test", vec!["x", ":", "npm test"]),
            (": && (:)# it's\nnpm test", vec![": ", ":", "npm test"]),
            (": | (:)# it's\nnpm test", vec![": ", ":", "npm test"]),
            ("if (:)# it's\nthen :; fi\nnpm test", vec!["if ", ":", "then :", " fi", "npm test"]),
            (": ; then (:)# it's\nnpm test", vec![": ", " then ", ":", "npm test"]),
            ("case x in x) :;; esac\n(echo a)# it's\nnpm test", vec!["case x in x", " :", " esac", "echo a", "npm test"]),
            ("[[ -f x ]] && (echo a)# it's\nnpm test", vec!["[[ -f x ]] ", "echo a", "npm test"]),
        ] {
            assert_eq!(split_detailed(cmd).0, want, "{cmd:?}");
            assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree on {cmd:?}");
        }
    }

    /// T-1148: a later reading adds only the bodies it finds more of than the readings before it, repeats counted.
    #[test]
    fn repeated_substitutions_keep_their_counts_t1148() {
        let cmd = "echo $(a) $(a) # $(a)\necho $\\\n(b) $\\\n(a)";
        assert_eq!(substitutions(cmd), ["a", "a", "a", "b", "a"]);
        assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree");
        let many: String = (0..5000).map(|k| format!("$(c{k}) ")).collect();
        assert_eq!(substitutions(&format!("echo {many}# c\necho $\\\n(z)")).len(), 5001);
    }

    /// T-1148: the `)` of a case pattern ends no subshell, so what follows in the case is still judged inside it.
    #[test]
    fn a_case_pattern_ends_no_subshell_t1148() {
        for cmd in [
            "(cd /x; case a in a) git commit -m y;; esac); ls",
            "$(cd /x; case a in (a) git commit -m y;; esac); ls",
            "(cd /x; true; then case $v in a|b) git commit -m y;; esac); ls",
        ] {
            let (segs, _, scopes) = split_scoped(cmd);
            let of = |want: &str| scopes.of[segs.iter().position(|s| s.trim() == want).unwrap_or_else(|| panic!("{want} in {segs:?}"))];
            assert!(of("cd /x") != 0 && of("git commit -m y") == of("cd /x"), "{cmd:?}: {segs:?} {scopes:?}");
            assert_eq!(of("ls"), 0, "{cmd:?}: {segs:?} {scopes:?}");
        }
        // the `)` of `$(` still ends no word after the case in it: the `#` stays text
        let cmd = "echo $(case a in a) :;; esac)#b; npm test";
        assert_eq!(split_detailed(cmd).0, ["echo ", "case a in a", " :", " esac", "#b", " npm test"], "{cmd:?}");
        assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree");
    }

    /// T-1148: more shapes around both rules: nested parentheses, joined lines, functions, arithmetic, `$(…)` and arrays.
    #[test]
    fn comment_marks_around_parentheses_and_joined_lines_t1148() {
        for (cmd, want) in [
            ("( (:) )# it's\nnpm test", vec![":", "npm test"]),
            (": && \\\n(:)# it's\nnpm test", vec![": ", ":", "npm test"]),
            (": # tail\\\n(:)# it's\nnpm test", vec![": ", ":", "npm test"]),
            ("f () (:)# it's\nnpm test", vec!["f ", ":", "npm test"]),
            ("echo $(:)#b; npm test", vec!["echo ", ":", "#b", " npm test"]),
            ("echo $((1))#b; npm test", vec!["echo ", "1", "#b", " npm test"]),
        ] {
            assert_eq!(split_detailed(cmd).0, want, "{cmd:?}");
            assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree on {cmd:?}");
        }
    }

    /// T-1148: what the scopes hold grows with the number of segments, not with the square of the nesting.
    #[test]
    fn deep_nesting_keeps_the_scopes_small_t1148() {
        let n = 2000;
        let (segs, _, scopes) = split_scoped(&"(a ".repeat(n));
        assert_eq!(segs.len(), n);
        let size = format!("{scopes:?}").len();
        assert!(size < 40 * n, "{size} characters of scopes for {n} levels");
    }

    /// A backslash-newline joins the two lines into one word outside single quotes, as the shell does.
    #[test]
    fn a_backslash_newline_joins_the_word() {
        let cmd = "git push --fo\\\nrce && x \"a\\\nb\" 'c\\\nd' $\\\n(sub) e\\\\\nf";
        let (segs, _) = split_detailed(cmd);
        assert_eq!(tokenize(&segs[0]), ["git", "push", "--force"]);
        assert_eq!(tokenize("x \"a\\\nb\" 'c\\\nd'"), ["x", "ab", "c\\\nd"]);
        assert_eq!(tokenize("--fo\\\nrce a \\\n b"), ["--force", "a", "b"]);
        assert_eq!(tokenize("e\\\\\nf"), ["e\\\\", "f"]);
        assert!(substitutions(cmd).contains(&"sub".to_string()), "{:?}", substitutions(cmd));
        assert!(differences(&[cmd.to_string()]).is_empty(), "reference and native agree");
    }

    /// Words split on the shell's blanks only (space, tab, newline): sh, bash and zsh keep CR, VT, FF, a no-break space and every
    /// other character JavaScript calls white space inside the word.
    #[test]
    fn words_split_on_the_shells_blanks_only() {
        let odd: Vec<char> = (char::MIN..=char::MAX).filter(|c| is_js_space(*c) && !" \t\n".contains(*c)).collect();
        for c in odd {
            let cmd = format!("{c}a{c}b c{c}");
            assert_eq!(tokenize(&cmd), vec![format!("{c}a{c}b"), format!("c{c}")], "U+{:04X}", c as u32);
            assert!(differences(std::slice::from_ref(&cmd)).is_empty(), "reference and native agree on {cmd:?}");
        }
        assert_eq!(tokenize(" \ta\t b\nc "), ["a", "b", "c"]);
    }

    /// #972 wave 2 (item 2): an escaped backtick or `\$(` is literal text, quoted or not; an unescaped one inside double quotes still
    /// runs (true positive), and nothing inside single quotes does.
    #[test]
    fn escaped_backticks_and_dollar_parens_are_no_substitution() {
        assert!(substitutions("gh issue comment 1 --body \"run \\`git pull --ff-only\\` first\"").is_empty());
        assert!(substitutions("echo \\`git pull\\` \\$(npm test)").is_empty());
        assert!(substitutions("echo '`git pull`' '$(npm test)'").is_empty());
        assert_eq!(substitutions("gh issue comment 1 --body \"run `git pull` first\""), vec!["git pull".to_string()]);
        assert_eq!(substitutions("echo \"$(npm test)\""), vec!["npm test".to_string()]);
        // an escaped backslash leaves the backtick after it live
        assert_eq!(substitutions("echo \\\\`ls`"), vec!["ls".to_string()]);
    }

    /// A deterministic mix of shell-ish fragments: `n` strings of up to `max` fragments.
    fn generated(n: usize, max: usize) -> Vec<String> {
        const PARTS: &[&str] = &[
            "a", "b", "ls", " ", "\t", "\n", "\r", "'", "\"", "\\", "$(", ")", "(", "{", "}", "`", "#", ";", "&", "&&", "|", "||", "<<", "<<-", "<", "<<<",
            ">", "EOF", "'EOF'", "$'", "$[", "]", "[", "((", "))", "$((", "é", "😀", "\\\n", " # ", "2>&1", "&>", "x=1", "\u{a0}", "$", "-c", ")#", "=(", "<(",
            "#'", "case ", " in ", ";;", "esac", "[[ ", " ]]", "if ", "{ ",
        ];
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        (0..n)
            .map(|_| {
                let k = 1 + (next() as usize % max);
                (0..k).map(|_| PARTS[next() as usize % PARTS.len()]).collect::<String>()
            })
            .collect()
    }

    /// Run the reference (JS) and the host-backed script entries and the direct native functions over `cmds`; the commands that differ.
    fn differences(cmds: &[String]) -> Vec<String> {
        let mut bad = Vec::new();
        let mut at = 0;
        while at < cmds.len() {
            // a chunk bounded by size: one script call has a time limit
            let mut end = at;
            let mut bytes = 0;
            while end < cmds.len() && (end == at || bytes + cmds[end].len() < 24_000) && end - at < 200 {
                bytes += cmds[end].len();
                end += 1;
            }
            let chunk = &cmds[at..end];
            let args = json!({"cmds": chunk});
            let reference = crate::script::call_fn("command", "scannersReference", &args).expect("reference entry answered");
            let via_host = crate::script::call_fn("command", "scannersNative", &args).expect("native entry answered");
            for (k, cmd) in chunk.iter().enumerate() {
                let direct = native(cmd);
                if reference[k] != via_host[k] || reference[k] != direct {
                    bad.push(format!("{cmd:?}\n  js:     {}\n  host:   {}\n  direct: {direct}", reference[k], via_host[k]));
                }
            }
            at = end;
        }
        bad
    }

    fn report(bad: &[String], total: usize, what: &str) {
        assert!(bad.is_empty(), "{} of {total} {what} differ; first:\n{}", bad.len(), bad.iter().take(3).cloned().collect::<Vec<_>>().join("\n"));
    }

    #[test]
    fn the_native_scanners_equal_the_reference_walks_on_the_fixtures_and_generated_commands() {
        let mut cmds: Vec<String> = FIXTURES.iter().map(|s| s.to_string()).collect();
        cmds.extend(generated(3000, 24));
        report(&differences(&cmds), cmds.len(), "fixture and generated commands");
    }

    /// The commands of the frozen replay sample (PreToolUse Bash) and of the real-command corpus; the paths are
    /// `AH_SCANNER_CORPORA` (colon separated), else the two default work files. Absent files are skipped: the always-run test
    /// above is the gate, this one is the zero-difference proof on real commands.
    #[test]
    fn the_native_scanners_equal_the_reference_walks_on_the_replay_and_real_command_corpora() {
        let home = std::env::var("HOME").unwrap_or_default();
        let paths = std::env::var("AH_SCANNER_CORPORA")
            .unwrap_or_else(|_| format!("{home}/.anti-hall/work/replay/sample-frozen.ndjson:{home}/.anti-hall/work/fpr/cmds.jsonl"));
        let mut cmds: Vec<String> = Vec::new();
        for p in paths.split(':').filter(|p| !p.is_empty()) {
            let Ok(text) = std::fs::read_to_string(p) else {
                eprintln!("corpus {p} absent: skipped");
                continue;
            };
            for line in text.lines() {
                let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
                let cmd = v.pointer("/payload/tool_input/command").or_else(|| v.get("cmd")).and_then(Value::as_str);
                if let Some(c) = cmd {
                    cmds.push(c.to_string());
                }
            }
        }
        eprintln!("corpus commands: {}", cmds.len());
        report(&differences(&cmds), cmds.len(), "corpus commands");
    }
}
