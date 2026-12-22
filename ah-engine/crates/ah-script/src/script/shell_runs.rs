//! What a shell line really runs, for the judges that credit work (PR #1533): the agent tracker's commit and test classes and the commit
//! judge ([`super::host_git::commit_dir`]) read it here, so the two cannot disagree. Each top-level segment of the engine's shell splitter
//! is split into words; the shell keywords, assignments and wrappers before the program are taken off, and the code of a `bash -c` is read
//! the same way. The wrappers and their options are the ones every guard reads (shell.wrapper_grammar); the rest is agent_tracker.runs.

use crate::defaults::{self, V};
use crate::dispatch::shellwords::{Grammar, Word, wrapper_option_end};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One command a shell line runs.
pub struct Run {
    /// Its words, quotes resolved; the first is the program's name without its directory.
    pub words: Vec<String>,
    /// The directory it runs in, `None` when that is not known.
    pub dir: Option<PathBuf>,
}

impl Run {
    /// The words as one line for a pattern anchored at the program. A word that holds whitespace was quoted text: it is one letter here,
    /// so a pattern never reads it as several words.
    pub fn line(&self) -> String {
        self.words.iter().map(|w| if w.is_empty() || w.contains(char::is_whitespace) { "q" } else { w }).collect::<Vec<_>>().join(" ")
    }
}

fn list(v: &'static V, k: &str) -> Vec<&'static str> {
    v.get(k).map(V::strings).unwrap_or_default()
}

/// The word's last path component.
fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// The name an assignment word (`NAME=value`) sets.
fn assigned(word: &str) -> Option<&str> {
    let (k, _) = word.split_once('=')?;
    let name = !k.is_empty() && !k.starts_with(|c: char| c.is_ascii_digit()) && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    name.then_some(k)
}

/// The commands `cmd` runs when it starts in `cwd`, in order: at most agent_tracker.runs.max. `home` is what a home word of a `cd` stands
/// for. A wrapper with an option that can be read in two ways gives one command per reading.
pub fn runs(cmd: &str, cwd: &str, home: Option<&Path>) -> Vec<Run> {
    let cfg = defaults::raw("agent_tracker.runs");
    let max = cfg.get("max").and_then(V::as_integer).and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
    let mut w = Walk { cfg, grammar: crate::capcore::wrapper_grammar(), home, max, strict: false, out: Vec::new() };
    w.code(cmd, Some(PathBuf::from(cwd)).filter(|d| d.is_absolute()), 0);
    w.out
}

/// The words of every command `cmd` runs, read for a refusal rather than for credit (the role guard that cannot answer): as [`runs`],
/// and also redirections and escape characters (roles.fallback_dropped) are taken out of each word, the words of `eval`
/// (roles.script_words), the bodies of substitutions and the input a shell is fed (heredoc, here-string) are code, and no cap applies.
pub fn calls(cmd: &str) -> Vec<Vec<String>> {
    let cfg = defaults::raw("agent_tracker.runs");
    let mut w = Walk { cfg, grammar: crate::capcore::wrapper_grammar(), home: None, max: usize::MAX, strict: true, out: Vec::new() };
    w.code(cmd, None, 0);
    w.substituted(cmd, 0);
    w.out.into_iter().map(|r| r.words).collect()
}

/// The words without their redirections (`2>/dev/null`, `> f`, `restore>log`) and escape characters. A word that holds whitespace
/// was quoted text, often code of its own: it is left as it is.
fn bare(words: Vec<String>) -> Vec<String> {
    let dropped = defaults::text("roles.fallback_dropped");
    let mut out = Vec::new();
    let mut words = words.into_iter();
    while let Some(w) = words.next() {
        if w.contains(char::is_whitespace) {
            out.push(w);
            continue;
        }
        let rest = w.trim_start_matches(|c: char| c.is_ascii_digit() || c == '&');
        if rest.starts_with(['<', '>']) {
            // an operator alone takes the next word as its target
            if rest.trim_start_matches(['<', '>', '&', '|']).is_empty() {
                words.next();
            }
            continue;
        }
        let w = w.split(['<', '>']).next().unwrap_or_default();
        out.push(w.chars().filter(|c| !dropped.contains(*c)).collect());
    }
    out
}

struct Walk<'a> {
    cfg: &'static V,
    grammar: Arc<Grammar>,
    home: Option<&'a Path>,
    max: usize,
    /// Reading for a refusal ([`calls`]).
    strict: bool,
    out: Vec<Run>,
}

impl Walk<'_> {
    /// The commands of a piece of shell code, its `cd`s followed (agent_tracker.cd_follow). A `cd` after a keyword may not have run (a
    /// branch, a loop), so the directory after it is not known.
    fn code(&mut self, cmd: &str, mut dir: Option<PathBuf>, depth: usize) {
        if depth > self.grammar.max_depth {
            return;
        }
        let cf = defaults::raw("agent_tracker.cd_follow");
        let (cds, lost, dls, homes) = (list(cf, "commands"), list(cf, "unfollowed"), list(cf, "delims"), list(cf, "home"));
        let keywords = list(self.cfg, "keywords");
        let (segs, delims) = super::host_shell::split_detailed(cmd);
        for (i, s) in segs.iter().enumerate() {
            let mut toks = super::host_shell::tokenize(s);
            if self.strict {
                self.fed(cmd, &toks, depth);
                toks = bare(toks);
            }
            let at = toks.iter().take_while(|t| keywords.contains(&t.as_str())).count();
            let words = toks.get(at..).unwrap_or_default();
            let head = words.first().map_or("", String::as_str);
            if cds.contains(&head) {
                let followed = at == 0 && delims.get(i).is_some_and(|d| dls.contains(d));
                dir = if followed { super::host_git::follow_cd(words, dir, cf.str_field("non_literal"), &homes, self.home) } else { None };
                continue;
            }
            if lost.contains(&head) {
                dir = None;
            }
            self.command(words, dir.clone(), depth);
        }
    }

    /// The input a shell segment is fed is its code: the word after `<<<`, or the lines under a heredoc opener.
    fn fed(&mut self, cmd: &str, toks: &[String], depth: usize) {
        let shells = defaults::list("git.shell_verbs");
        if !toks.iter().any(|t| shells.contains(&base(t))) {
            return;
        }
        for (i, t) in toks.iter().enumerate() {
            let Some(rest) = t.strip_prefix("<<") else { continue };
            let code = match rest.strip_prefix('<') {
                Some("") => toks.get(i + 1).map(String::as_str),
                Some(word) => Some(word),
                None => cmd.split_once('\n').map(|(_, body)| body),
            };
            if let Some(code) = code {
                self.code(code, None, depth + 1);
            }
        }
    }

    /// The commands inside `$(..)` and backticks, nested ones too: the splitter keeps a quoted one inside its word.
    fn substituted(&mut self, cmd: &str, depth: usize) {
        if depth >= self.grammar.max_depth {
            return;
        }
        for body in super::host_shell::substitutions(cmd) {
            self.code(&body, None, depth + 1);
            self.substituted(&body, depth + 1);
        }
    }

    /// The command `ws` runs once its assignments and wrappers are taken off.
    fn command(&mut self, ws: &[String], mut dir: Option<PathBuf>, depth: usize) {
        if depth > self.grammar.max_depth || self.out.len() >= self.max {
            return;
        }
        // a variable that points git at another repository (agent_tracker.repo_state.env_remove) leaves the directory unknown
        let git_vars = list(defaults::raw("agent_tracker.repo_state"), "env_remove");
        let elsewhere = |w: &str| assigned(w).is_some_and(|k| git_vars.contains(&k));
        let at = ws.iter().take_while(|w| assigned(w).is_some()).count();
        let (vars, ws) = ws.split_at(at);
        if vars.iter().any(|w| elsewhere(w)) {
            dir = None;
        }
        let Some(first) = ws.first() else { return };
        let name = base(first);
        let moving = list(self.cfg, "elsewhere_opts");
        if self.grammar.rows.contains_key(&name.to_ascii_lowercase()) {
            let grammar = self.grammar.clone();
            let words: Vec<Word> = ws.iter().map(|w| Word { text: w, raw: w }).collect();
            let queries = self.cfg.get("query_opts");
            for cand in wrapper_option_end(&words, 0, &grammar).cands {
                let has = |opts: &[&str]| cand.opts.iter().any(|o| opts.contains(&o.name.as_str()));
                // an option that only looks the command up (`command -v pytest`) runs nothing
                if cand.chain.iter().any(|c| queries.is_some_and(|q| has(&list(q, c)))) {
                    continue;
                }
                let moved = has(&moving) || cand.assigns.iter().any(|i| ws.get(*i).is_some_and(|w| elsewhere(w)));
                let d = if moved { None } else { dir.clone() };
                for code in &cand.splits {
                    self.code(code, d.clone(), depth + 1);
                }
                if cand.splits.is_empty() {
                    self.command(ws.get(cand.idx..).unwrap_or_default(), d, depth + 1);
                }
            }
            return;
        }
        if let Some((at, moved)) = self.runner(ws, &moving) {
            return self.command(ws.get(at..).unwrap_or_default(), if moved { None } else { dir }, depth + 1);
        }
        if self.strict && defaults::list("roles.script_words").contains(&name) {
            return self.code(&ws.get(1..).unwrap_or_default().join(" "), dir, depth + 1);
        }
        if defaults::list("git.shell_verbs").contains(&name)
            && let Some(code) = self.shell_code(ws)
        {
            return self.code(&code, dir, depth + 1);
        }
        let mut words = ws.to_vec();
        if let Some(w) = words.first_mut() {
            *w = name.to_string();
        }
        self.out.push(Run { words, dir });
    }

    /// Where the program starts in a line of a project runner (`uv run --with x pytest`, agent_tracker.runs.runners: its words, the options
    /// that take the next word), and whether one of its options moves the directory.
    fn runner(&self, ws: &[String], moving: &[&str]) -> Option<(usize, bool)> {
        let row = self.cfg.get("runners").and_then(V::as_array)?.iter().find(|r| {
            let words = list(r, "words");
            !words.is_empty()
                && ws.len() > words.len()
                && words.iter().enumerate().all(|(i, w)| ws.get(i).is_some_and(|x| if i == 0 { base(x) } else { x } == *w))
        })?;
        let (value_opts, mut at, mut moved) = (list(row, "value_opts"), list(row, "words").len(), false);
        while let Some(o) = ws.get(at).filter(|o| o.starts_with('-')) {
            moved |= moving.contains(&o.split('=').next().unwrap_or(o));
            at += if value_opts.contains(&o.as_str()) { 2 } else { 1 };
        }
        Some((at, moved))
    }

    /// The code a shell program is given (`bash -lc '..'`): the word after the short options that hold runs.code_flag. `None`: it runs a
    /// script file or its input.
    fn shell_code(&self, ws: &[String]) -> Option<String> {
        let (code, value) = (self.cfg.str_field("code_flag"), self.cfg.str_field("value_flag"));
        let mut at = 1;
        while let Some(o) = ws.get(at).filter(|o| o.starts_with(['-', '+'])) {
            let short = !o.starts_with("--");
            if short && o.starts_with('-') && o.contains(code) {
                return ws.get(at + 1).cloned();
            }
            at += if short && o.ends_with(value) { 2 } else { 1 };
        }
        None
    }
}
