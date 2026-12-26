//! #907: shell-word normalisation for `dispatch.capacity_hold`, std only. One file, two crates: ah-engine (src/dispatch/shellwords.rs)
//! and ah-launcher (src/shellwords.rs) carry byte-identical copies (a test in ah-engine holds them equal), so both matchers read a
//! command the way the shell does before the hold rules see it.
//!
//! What it does: strips in-word quotes and backslashes (`g"i"t pu\sh` becomes `git push`), splits on UNQUOTED separators only (a
//! quoted `;` `&` `|` or newline inside an argument becomes a space, so it neither ends a command nor hides one), blanks the free text
//! a gh pr/issue/release command publishes (its body, title or notes value), and finds a git subcommand that is not a known one (an
//! alias or an external command). It carries no list of its own: every word list comes in through [`Cfg`], read from the plugin's
//! `dispatch.capacity_hold` table.
//!
//! The review of #907 added what the shell does that a word list misses: an unquoted `#` at the start of a word comments out the
//! rest of its line (a quote in a comment opens nothing), a heredoc body is data up to its delimiter line (its quotes open nothing,
//! its `$(..)` still runs when the delimiter is unquoted), `<(..)` and `>(..)` run a command, `$"..."` is a quoted word, `\u`/`\U` spell a
//! character in `$'..'`, a brace list `{a,b}` expands to words, a command can open with `(` `{` `!` `$(` or a backtick, and the
//! joined words are read again (`Cfg::passes` times) so a string a nested shell runs (`sh -c '..'`, `eval "..."`, `env -S '..'`) is
//! read like a command too.

/// A capacity hold on parsed git arguments. Switches are matched before the pathspec separator.
#[derive(Default, Clone)]
pub struct GitHold {
    /// Resulting hold class.
    pub rule: String,
    /// Git subcommand.
    pub sub: String,
    /// Optional first positional argument (a subcommand such as stash drop).
    pub action: String,
    /// At least one of these arguments must match when populated.
    pub any: Vec<String>,
    /// Each of these arguments must match.
    pub all: Vec<String>,
    /// Any of these arguments exempts this row.
    pub unless: Vec<String>,
    /// Options consuming a value that must not be mistaken for a flag or action.
    pub value_opts: Vec<String>,
    /// Long options git spells exactly that are also a proper prefix of a longer option of this row (`--prune` of `--prune-tags`):
    /// an exact spelling wins over prefix expansion, so it is never read as an abbreviation of the longer one.
    pub exact: Vec<String>,
    /// When set, the row also needs a refspec among the arguments (a word `src:dst` that is no option) whose destination is NOT under
    /// one of these prefixes (`refs/remotes/`) or holds one of `dest_deny` (`..`): `fetch --prune` deletes what the refspec
    /// maps onto, which is harmless under `refs/remotes/` and a local branch anywhere else. A plain `fetch --prune origin` has no
    /// refspec and passes.
    pub unless_dest: Vec<String>,
    /// Text a destination must not contain (`..`: it climbs out of the prefix).
    pub dest_deny: Vec<String>,
    /// When set, only a refspec whose destination also contains one of these (`*`: a pattern refspec that can write many refs) counts
    /// for `unless_dest`.
    pub dest_has: Vec<String>,
}

impl GitHold {
    /// Git accepts any unambiguous prefix of a long option (`--forc` is `--force`, `--refm=x` is `--refmap=x`). `word` is a long
    /// option, optionally with `=value`; this returns its spelling under each long option of the row (its `any`, `all`, `unless`
    /// and `value_opts` entries) that the option name is a proper prefix of. A prefix two options share is ambiguous: git refuses
    /// it, and every candidate is returned here, so a refused spelling is held rather than passed. Short options, `--`, an exact
    /// option name and an option the row lists under `exact` return nothing (the word matches as itself).
    fn expand_long(&self, word: &str) -> Vec<String> {
        let Some(body) = word.strip_prefix("--").filter(|b| !b.is_empty()) else { return Vec::new() };
        let (name, tail) = body.split_once('=').map_or((body, ""), |(n, _)| (n, word.get(2 + n.len()..).unwrap_or_default()));
        if self.exact.iter().any(|e| e.strip_prefix("--") == Some(name)) {
            return Vec::new();
        }
        let mut found: Vec<String> = Vec::new();
        for pattern in self.any.iter().chain(&self.all).chain(&self.unless).chain(&self.value_opts) {
            let Some(long) = pattern.strip_prefix("--") else { continue };
            let long = long.split_once('=').map_or(long, |(n, _)| n).trim_end_matches('*');
            if long.len() > name.len() && long.starts_with(name) {
                let full = format!("--{long}{tail}");
                if !found.contains(&full) {
                    found.push(full);
                }
            }
        }
        found
    }

    fn matches(&self, args: &[(String, bool, String)]) -> bool {
        let mut skip = false;
        let mut words = Vec::new();
        // A long option's operand stays data (it never matches as a flag), but its `--opt=operand` spelling is matched, so a row can
        // name an operand it must hold (`--refmap=+*`) in either the attached or the separate-word form. The spellings of an
        // abbreviated option ([`Self::expand_long`]) are matched the same way.
        let mut joined: Vec<String> = Vec::new();
        let mut pending: Option<String> = None;
        // the words after `--`: never a switch, but still the positional words a refspec check reads (`fetch --prune -- origin a:b`)
        let mut after: Vec<&str> = Vec::new();
        let mut past_dashes = false;
        for (word, ..) in args {
            if past_dashes {
                after.push(word);
                continue;
            }
            if std::mem::take(&mut skip) {
                if let Some(opt) = pending.take() {
                    joined.push(format!("{opt}={word}"));
                }
                continue;
            }
            let full = self.expand_long(word);
            joined.extend(full.iter().cloned());
            // an option that takes its value as the next word, spelled in full or abbreviated (`--refm +x:y`)
            let value_opt = if self.value_opts.contains(word) { Some(word.clone()) } else { full.iter().find(|f| self.value_opts.contains(f)).cloned() };
            if let Some(opt) = value_opt.filter(|_| !word.contains('=')) {
                skip = true;
                pending = opt.starts_with("--").then_some(opt);
                continue;
            }
            // In a short cluster, an option taking a value consumes its suffix (-ef, -qef).
            let mut flags = word.as_str();
            if let Some(cluster) = word.strip_prefix('-').filter(|s| !s.starts_with('-'))
                && let Some(at) = cluster.bytes().position(|b| self.value_opts.iter().any(|opt| opt.as_bytes() == [b'-', b]))
                // `at` indexes `cluster`, one byte behind the leading '-': this is '-' plus the switches before the value
                // option, ending on a char boundary because the matched byte equals an option's ASCII letter
                && let Some(prefix) = word.get(..=at)
            {
                flags = prefix;
                skip = at + 1 == cluster.len();
            }
            words.push(flags);
            past_dashes = word == "--";
        }
        let has = |pattern: &String| {
            let tail: &[&str] = if pattern.starts_with('-') { &[] } else { after.as_slice() };
            words.iter().copied().chain(joined.iter().map(String::as_str)).chain(tail.iter().copied()).any(|word| {
                word == pattern
                    || pattern.strip_suffix('*').is_some_and(|p| word.starts_with(p))
                    || (pattern.len() == 2
                        && pattern != "--"
                        && pattern.strip_prefix('-').is_some_and(|short| {
                            word.strip_prefix('-')
                                .is_some_and(|flags| !flags.is_empty() && flags.bytes().all(|b| b.is_ascii_alphanumeric()) && flags.contains(short))
                        }))
            })
        };
        (self.action.is_empty() || words.iter().find(|w| !w.starts_with('-')).copied() == Some(self.action.as_str()))
            && (self.any.is_empty() || self.any.iter().any(has))
            && self.all.iter().all(has)
            && !self.unless.iter().any(has)
            // the first positional word is the repository (`git@host:o/r` has a colon and is no refspec)
            && (self.unless_dest.is_empty() || words.iter().copied().filter(|w| !w.starts_with('-')).chain(after.iter().copied()).skip(1).any(|w| self.unsafe_refspec(w)))
    }

    /// Whether `word` is a refspec (`[+]src:dst`) that may write outside `unless_dest`: a destination that is not exactly one
    /// `:`-separated part under an allowed prefix, or one that climbs out of it.
    fn unsafe_refspec(&self, word: &str) -> bool {
        if !word.contains(':') {
            return false;
        }
        let mut parts = word.split(':');
        let (Some(_), Some(dest), None) = (parts.next(), parts.next(), parts.next()) else { return true };
        (self.dest_has.is_empty() || self.dest_has.iter().any(|h| dest.contains(h.as_str())))
            && (!self.unless_dest.iter().any(|prefix| dest.starts_with(prefix.as_str())) || self.dest_deny.iter().any(|bad| dest.contains(bad.as_str())))
    }
}

/// A configured Git setting that makes a subcommand irreversible even without a shell command value.
#[derive(Default, Clone)]
pub struct GitConfigHold {
    /// Resulting hold class.
    pub rule: String,
    /// Subcommands affected by the setting.
    pub subs: Vec<String>,
    /// Case-insensitive key patterns, with an optional wildcard between a prefix and suffix.
    pub keys: Vec<String>,
    /// Matching values: `*` matches any text anywhere (a glob), a pattern without one is an exact word.
    pub values: Vec<String>,
    /// Values that prove the setting cannot enable the destructive behavior (the same patterns as `values`).
    pub unless_values: Vec<String>,
    /// A refspec value (`[+]src:dst`) is exempt when it has exactly one `:` and its destination (the text after it) starts with one
    /// of these prefixes (`refs/remotes/`) and holds none of `dest_deny`. A glob over the whole value is not enough: `+a:refs/remotes/x:refs/heads/main`
    /// and `+refs/heads/*:refs/remotes/../heads/*` both contain the prefix and still write a local branch.
    pub unless_dest: Vec<String>,
    /// Text a destination must not contain (`..`: it climbs out of the prefix).
    pub dest_deny: Vec<String>,
    /// When set, the command line must also carry one of these switches (`--prune`, `-p`: a short one may sit in a cluster, a long
    /// one may be abbreviated to at least `--pru`), because the setting is only destructive together with it.
    pub with_any: Vec<String>,
    /// Key patterns of settings that enable the same behavior as `with_any` (`fetch.prune`): one of them among the invocation's own
    /// `-c`, `--config-env` or environment settings, with a value outside `with_off`, satisfies `with_any` too.
    pub with_keys: Vec<String>,
    /// Values of a `with_keys` setting that leave it off (`false`, `no`, `off`, `0`; any integer zero is off too).
    pub with_off: Vec<String>,
    /// When set, the command line must also carry a refspec (a positional word after the repository) that `unless_dest` and
    /// `dest_deny` do not clear: a prune setting deletes what an explicit refspec maps onto.
    pub arg_refspec: bool,
}

impl GitConfigHold {
    /// Whether `value` is off for git's boolean parsing beyond the named words: any integer that is zero (`0`, `00`, `+0`, `0x0`, `0k`).
    fn is_zero_int(value: &str) -> bool {
        let v = value.trim_start_matches(['+', '-']);
        let v = v.strip_suffix(['k', 'K', 'm', 'M', 'g', 'G']).unwrap_or(v);
        let v = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")).map_or(v, |h| if h.is_empty() { "x" } else { h });
        !v.is_empty() && v.bytes().all(|b| b == b'0')
    }

    /// Whether config key `key` matches `pattern` (case-insensitive, one `*` between a prefix and a suffix).
    fn key_is(pattern: &str, key: &str) -> bool {
        let key = key.to_ascii_lowercase();
        match pattern.to_ascii_lowercase().split_once('*') {
            Some((prefix, suffix)) => key.starts_with(prefix) && key.ends_with(suffix) && key.len() >= prefix.len() + suffix.len(),
            None => key.eq_ignore_ascii_case(pattern),
        }
    }

    /// Whether the words after the subcommand carry one of `with_any` (or the invocation's own settings hold a `with_keys` one that is
    /// on) and, with `arg_refspec`, an unsafe refspec.
    fn command_line_matches(&self, rest: &[ShellArg], pairs: &[(String, String)]) -> bool {
        let words: Vec<&str> = rest.iter().map(|(w, ..)| w.as_str()).take_while(|w| *w != "--").collect();
        let switch = |p: &String| {
            words.iter().any(|w| {
                *w == p
                    || (p.len() == 2 && p.strip_prefix('-').is_some_and(|c| w.strip_prefix('-').is_some_and(|f| !f.starts_with('-') && f.contains(c))))
                    // a long switch is matched exactly or with `=value`: git refuses a shorter abbreviation of it as ambiguous
                    || (p.starts_with("--") && w.split_once('=').is_some_and(|(name, _)| name == p))
            })
        };
        let configured = || {
            pairs.iter().any(|(k, v)| {
                self.with_keys.iter().any(|pattern| Self::key_is(pattern, k))
                    && !self.with_off.iter().any(|off| Self::value_is(off, v))
                    && !Self::is_zero_int(v)
            })
        };
        if (!self.with_any.is_empty() || !self.with_keys.is_empty()) && !self.with_any.iter().any(switch) && !configured() {
            return false;
        }
        !self.arg_refspec
            || rest.iter().map(|(w, ..)| w.as_str()).filter(|w| *w != "--" && !w.starts_with('-')).skip(1).any(|w| {
                let mut parts = w.split(':');
                match (parts.next(), parts.next(), parts.next()) {
                    (_, None, _) => false,
                    (_, Some(dest), None) => {
                        !self.unless_dest.iter().any(|prefix| dest.starts_with(prefix.as_str())) || self.dest_deny.iter().any(|bad| dest.contains(bad.as_str()))
                    }
                    _ => true,
                }
            })
    }

    /// Whether `value` matches `pattern`: `*` stands for any text (a glob, case-sensitive); a pattern without one is an exact,
    /// case-insensitive word.
    fn value_is(pattern: &str, value: &str) -> bool {
        if !pattern.contains('*') {
            return value.eq_ignore_ascii_case(pattern);
        }
        let mut parts = pattern.split('*');
        let first = parts.next().unwrap_or_default();
        let Some(mut rest) = value.strip_prefix(first) else { return false };
        let mut parts: Vec<&str> = parts.collect();
        let last = parts.pop().unwrap_or_default();
        for part in parts {
            let Some(at) = rest.find(part) else { return false };
            rest = rest.get(at + part.len()..).unwrap_or_default();
        }
        rest.ends_with(last)
    }

    /// `sub` is the git subcommand and `action` its first positional word. A `subs` entry is a subcommand (`fetch`) or a subcommand
    /// and action (`remote update`).
    fn matches(&self, sub: &str, action: &str, key: &str, value: &str, rest: &[ShellArg], pairs: &[(String, String)]) -> bool {
        self.subs.iter().any(|s| s == sub || s.split_once(' ').is_some_and(|(s, a)| s == sub && a == action))
            && self.keys.iter().any(|pattern| Self::key_is(pattern, key))
            && self.values.iter().any(|pattern| Self::value_is(pattern, value))
            && !self.unless_values.iter().any(|safe| Self::value_is(safe, value))
            && !(!self.unless_values.is_empty() && Self::is_zero_int(value))
            && !self.dest_is_safe(value)
            && self.command_line_matches(rest, pairs)
    }

    /// Whether `value` is a refspec whose only possible destination lies under one of `unless_dest` (see the field).
    fn dest_is_safe(&self, value: &str) -> bool {
        let mut parts = value.split(':');
        let (Some(_), Some(dest), None) = (parts.next(), parts.next(), parts.next()) else { return false };
        self.unless_dest.iter().any(|prefix| dest.starts_with(prefix.as_str())) && !self.dest_deny.iter().any(|bad| dest.contains(bad.as_str()))
    }
}

/// The word lists the normaliser reads, all from the plugin's config (empty = that step does nothing).
#[derive(Default, Clone)]
pub struct Cfg {
    /// The command whose text values are data (`gh`), the subcommands that publish text (`pr`, `issue`, `release`) and the options that
    /// carry it (`--body`, `--title`, ...; the `--opt=value` spelling too).
    pub text_verb: String,
    /// The subcommands of `text_verb` that publish text.
    pub text_subs: Vec<String>,
    /// The options whose value is that text.
    pub text_opts: Vec<String>,
    /// The hold rule a git subcommand outside `git_known` falls under (empty = off), the subcommands git itself defines (an alias can
    /// not shadow them), the global options that take their value as the next word, and the words that run another command (a git
    /// behind one of them is still a git command).
    pub git_rule: String,
    /// Capacity class for a configuration value the command line cannot resolve.
    pub git_unreadable: String,
    /// The subcommands git itself defines.
    pub git_known: Vec<String>,
    /// The global options that take their value as the next word.
    pub git_opts_with_arg: Vec<String>,
    /// Capacity classes matched against the git subcommand and its argv.
    pub git_holds: Vec<GitHold>,
    /// Inline configuration values that change an operation into a destructive one.
    pub git_config_holds: Vec<GitConfigHold>,
    /// Keys whose unresolved environment value cannot run a command or change a hold class.
    pub git_config_env_safe: Vec<String>,
    /// Commands that pass a trailing command line to another shell (ssh).
    pub git_remote_shells: Vec<String>,
    /// Git options whose value is a shell command.
    pub git_shell_values: Vec<String>,
    /// The words that run another command.
    pub git_wrappers: Vec<String>,
    /// How many times the joined words are read again (a string a nested shell runs is a command too); 0 = once only.
    pub passes: usize,
    /// The most words one brace list expands to (0 = brace lists are not expanded).
    pub brace_cap: usize,
    /// How deep a heredoc body's substitutions are read as commands (0 = not at all).
    pub body_depth: usize,
    /// #920: the hold rule a gh subcommand outside `gh_known` falls under (empty = off: a gh alias is a command no word list knows),
    /// the subcommands gh itself defines, and the options in front of the subcommand that take their value as the next word.
    pub gh_rule: String,
    /// The subcommands gh itself defines.
    pub gh_known: Vec<String>,
    /// The gh options that take their value as the next word.
    pub gh_opts_with_arg: Vec<String>,
    /// #920: the command names that are no alias or function (builtins, keywords, read-only binaries); a command word outside this
    /// list is reported in `Normalised::unknown_cmds`. Empty = off.
    pub unknown_known: Vec<String>,
    /// #920: the interpreters whose first non-option word is a script they run (`bash x.sh`, `python3 x.py`, `source x`).
    pub script_interps: Vec<String>,
    /// #920: the interpreter flags that take the code inline (`-c`, `-e`): no script then.
    pub script_inline_flags: Vec<String>,
    /// #920: the words that run the command after them, for the unknown-name and script reading (`git_wrappers` without the words
    /// whose next word is no command: `find`'s path, `source`'s script).
    pub cmd_wrappers: Vec<String>,
    /// Shell control prefixes skipped for command discovery, without executable-wrapper read obligations.
    pub cmd_keyword_prefixes: Vec<String>,
    /// #920: the words after which another command starts inside the same simple command (`find .. -exec cmd`).
    pub cmd_markers: Vec<String>,
    /// #920: the commands that change the directory the commands after them run in (`cd`, `pushd`): a relative script path is
    /// read from there too.
    pub cd_cmds: Vec<String>,
    /// #928: the project-local tool directories (`.venv/bin`, `node_modules/.bin`, `target/debug`) whose executables are known
    /// commands when they resolve inside the repo, and the entry (`.git`) that marks the repo root. Empty = off.
    pub local_dirs: Vec<String>,
    /// The entry that marks the repo root.
    pub repo_marker: String,
    /// #928: per wrapper word (`sudo`, `env`, `nice`, `timeout`), the options that take the next word as their value, so that
    /// value is not read as the command.
    pub wrapper_opts: Vec<(String, Vec<String>)>,
    /// #928 (Codex review): per wrapper word, the options (a subset of `wrapper_opts`' values, plus attached spellings
    /// `--opt=VALUE` / `-oVALUE`) whose value is itself a command line (`env -S './x.sh'`): the value is read again as a command,
    /// so a script it names is resolved like a top-level one.
    pub wrapper_split_opts: Vec<(String, Vec<String>)>,
    /// Shared option grammar. None preserves the programmatic legacy option-list API.
    pub wrapper_grammar: Option<std::sync::Arc<Grammar>>,
    /// Wrappers whose split payload is followed by the original trailing argv.
    pub wrapper_split_append: Vec<String>,
    /// The parsed read exemption ([`read_only_parts`]): the separators that end one command of a list (`&&`, `;`, a newline ...;
    /// empty = the exemption is off). A pipe `|` joins the commands of one pipeline; any other separator exempts nothing.
    pub ro_seps: Vec<String>,
    /// The commands that only change the directory (`cd`, `pushd`), dropped from the list when alone in their pipeline.
    pub ro_skip: Vec<String>,
    /// The variables whose `$NAME` / `${NAME}` may stand in an argument (`HOME`, `PWD`, `TMPDIR`): set by the environment, a path
    /// or a name, never a flag. Any other expansion exempts nothing.
    pub ro_vars: Vec<String>,
    /// The word an allowed variable is read as (the read exemption's pattern then sees no `$`).
    pub ro_placeholder: String,
    /// The variable that holds the home directory (`HOME`): a leading `$HOME/`, `${HOME}/` or the home path itself reads as `~/`
    /// in a command word and an assignment's value.
    pub ro_home: String,
    /// The engine's own binary, as a command word or an assignment's value may spell it (`ah-engine`, `~/.anti-hall/...`). Only a
    /// variable assigned one of these (`E=<path>; "$E" status`) may stand in a command word.
    pub ro_programs: Vec<String>,
    /// The engine's local, reversible verbs: per entry, its leading words (`*` = any one word) and the flags (words that start
    /// with `-`) that must stand as a whole word somewhere after the program (`config set --check`).
    pub ro_verbs: Vec<String>,
    /// #969: the shells whose code argument (`bash -c '..'`, and `eval ..`'s words) runs as a command: its command words count as
    /// the call's own ([`Normalised::cmds`]); a quoted argument of any other program never does.
    pub ro_shells: Vec<String>,
    /// #971: the variables a list may not assign for the exemption (`PATH`, `IFS`: the shell itself reads them; `NAME*` = any name
    /// that starts with NAME). An assignment of one exempts nothing.
    pub ro_assign_deny: Vec<String>,
    /// #971: the commands that may assign a shell variable (`printf -v`, `read`, `export`, `eval`): after one, no variable assigned
    /// earlier in the list is known any more.
    pub ro_assigners: Vec<String>,
    /// #971: the engine options whose value is free text (`--message`, `--summary`): a value with no substitution and no unquoted
    /// expansion is data, not read for its expansions.
    pub ro_text_opts: Vec<String>,
    /// #971: the system directories (`/usr/bin/`, `/bin/`) a reader's command word may be spelled with: `/usr/bin/grep` reads as
    /// `grep`.
    pub ro_bin_dirs: Vec<String>,
    /// #971: the commands that never assign a shell variable (`echo`, `grep`, `git`, `sleep`): after a pipeline every command of
    /// which is one of these, the variables of [`local_spans`]' reading stay known; after any other they are unknown.
    pub ro_inert: Vec<String>,
    /// #1305: the characters an argument of a plain read may hold only as data (`(`, `|`, `>` inside a quoted grep pattern): each
    /// is read as `ro_placeholder` in [`Part::Read`]'s `text`, so the read pattern judges the command, its flags and its words, never
    /// a pattern's punctuation. Empty = none is replaced (the read pattern then sees them as written).
    pub ro_data_chars: String,
    /// #1305: the readers (`awk`, `sed`) whose program text no expansion may reach: a plain read of one of these with any word
    /// that expands (a variable, even a quoted one) is no read at all, since the value could hide a `|`, a `>` or a `;e` the
    /// patterns look for. Empty = none.
    pub ro_no_expand: Vec<String>,
    /// #1305 round 6: the readers (besides `ro_no_expand`) whose words are checked as written ([`written_expands`]): a glob, brace
    /// list, tilde, backslash or `$'..'` in one makes the read no plain read. An entry is a command (`sort`) or a command and a
    /// subcommand word (`git ls-files`). The readers the base read pattern already exempted keep their behaviour, so they are not here.
    pub ro_expand_checked: Vec<String>,
    /// #1305 round 3: the readers (`sed`, `awk`) judged word by word ([`reader_words_ok`]), never from their joined text, in which
    /// a space inside a quoted script reads as a word boundary. From `parsed.readers`.
    pub ro_readers: Vec<Reader>,
}

/// #1305 round 3: how one reader's argv is judged word by word, from `parsed.readers.<name>`: every pattern must match a whole
/// word. A reader the config does not list has no word-level reading and is never a read by this route.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Reader {
    /// The command word.
    pub name: String,
    /// Option words that take no value, spelled whole (`-n`).
    pub opts: Vec<String>,
    /// Option words whose value is the next word (`-F`); that word must match `value`.
    pub opts_value: Vec<String>,
    /// A pattern an option word with its value attached must match (`-F,`); empty = none.
    pub opt_attached: String,
    /// The pattern the next word of an `opts_value` option must match.
    pub value: String,
    /// Words that introduce a script (`-e`): the next word is a script and must match `script`.
    pub script_opts: Vec<String>,
    /// The pattern a script word must match: the first word that is no option when no `script_opts` word came earlier.
    pub script: String,
    /// The pattern every word after the script must match (a file operand).
    pub files: String,
}

impl Reader {
    /// A reader named `name` from its config table: `list(key)` gives a string-list key, `text(key)` a string key (empty when absent).
    pub fn from_config(name: &str, list: &dyn Fn(&str) -> Vec<String>, text: &dyn Fn(&str) -> String) -> Self {
        Self {
            name: name.to_string(),
            opts: list("opts"),
            opts_value: list("opts_value"),
            opt_attached: text("opt_attached"),
            value: text("value"),
            script_opts: list("script_opts"),
            script: text("script"),
            files: text("files"),
        }
    }
}

/// #1305 round 3: whether `words` (a reader's argv, command word first, each word with its boundaries as the shell passes it on)
/// is a read of a reader in `readers`: options from its lists only, at least one script that matches `script` as a whole word, and
/// file operands that match `files`. `is_match(pattern, word)` is the caller's regular-expression match; a pattern it can not
/// compile must answer false, so a broken config refuses. A reader not in `readers` is no read.
pub fn reader_words_ok(words: &[String], readers: &[Reader], is_match: &dyn Fn(&str, &str) -> bool) -> bool {
    let Some(r) = words.first().and_then(|h| readers.iter().find(|r| &r.name == h)) else { return false };
    let (mut have_script, mut i) = (false, 1);
    while let Some(w) = words.get(i) {
        i += 1;
        if r.script_opts.contains(w) {
            let Some(script) = words.get(i) else { return false };
            i += 1;
            if !is_match(&r.script, script) {
                return false;
            }
            have_script = true;
        } else if r.opts.contains(w) {
        } else if r.opts_value.contains(w) {
            let Some(val) = words.get(i) else { return false };
            i += 1;
            if !is_match(&r.value, val) {
                return false;
            }
        } else if !r.opt_attached.is_empty() && is_match(&r.opt_attached, w) {
        } else if !have_script {
            if !is_match(&r.script, w) {
                return false;
            }
            have_script = true;
        } else if !is_match(&r.files, w) {
            return false;
        }
    }
    have_script
}

impl Cfg {
    /// Keep legacy owner lists from treating a control prefix as an executable wrapper.
    pub fn without_keyword_wrappers(mut self) -> Self {
        self.cmd_wrappers.retain(|name| !self.cmd_keyword_prefixes.iter().any(|keyword| keyword.eq_ignore_ascii_case(base(name))));
        self
    }
}

/// What the parsed read exemption ([`read_only_parts`]) made of one pipeline of a command list.
#[derive(Debug, PartialEq, Eq)]
pub enum Part {
    /// A pipeline of plain reads, its expansions resolved (#1305).
    Read {
        /// Each element of the pipeline as text, which the caller's read pattern must match whole: every `ro_data_chars`
        /// character of an argument reads as `ro_placeholder`.
        texts: Vec<String>,
        /// Each element of the pipeline as read, punctuation kept, for the caller's deny patterns.
        elems: Vec<String>,
        /// The redirections of every element (operator and target joined, the target's variables resolved), which the caller's
        /// redirection pattern must match.
        redirs: Vec<String>,
        /// Each element's words as the shell passes them on (command word first, redirections out, nothing blanked or masked), so
        /// a reader can be judged word by word ([`reader_words_ok`]).
        words: Vec<Vec<String>>,
    },
    /// An engine verb of `ro_verbs`, the rest of its pipeline (`head -5 | grep x`, empty = none), which the caller's read
    /// pattern must match, and its redirections (`2>&1`, `>/dev/null`, `>>/tmp/x`: operator and target joined, the target's
    /// variables resolved), which the caller's redirection pattern must match.
    Local(String, Vec<String>),
}

/// #971: where a word stands, for [`ro_expand`]: a command word (only an engine variable or the home variable leads it), an
/// argument (an allowed variable reads as the placeholder), or a redirection target (only a variable assigned in the list).
#[derive(Clone, Copy, PartialEq, Eq)]
enum At {
    Command,
    Arg,
    Target,
}

/// #971: a variable a list assigned: its value, and whether that value is the engine's own binary (only then may it stand as a
/// command word).
struct Var {
    name: String,
    value: String,
    program: bool,
}

/// `word` with its expansions resolved for the parsed read exemption, `None` when one is not allowed. A word with no expansion
/// outside single quotes (`exp` [`Exp::Lit`]) is its text. Otherwise a variable assigned earlier in the list (`vars`) reads as its
/// value (as a command word only the engine binary; unquoted, only a value with no space or glob character, which the shell would
/// split), an allowed variable (`ro_vars`) in an argument as `ro_placeholder`, the home variable at the start of a command word as
/// `~`; `${..}` with an operator, `${!x}`, a positional or special parameter, `$(..)`, a backtick and `<(..)`/`>(..)` exempt nothing.
fn ro_expand(word: &str, exp: Exp, vars: &[Var], cfg: &Cfg, home: Option<&std::ffi::OsStr>, at: At) -> Option<String> {
    let command = at == At::Command;
    let out = if exp == Exp::Lit { word.to_string() } else { ro_subst(word, exp, vars, cfg, at)? };
    let under_home = home.and_then(|h| h.to_str()).filter(|h| command && !h.is_empty()).and_then(|h| out.strip_prefix(h)).filter(|r| r.starts_with('/'));
    Some(under_home.map_or_else(|| out.clone(), |rest| format!("~{rest}")))
}

/// The expansions of a word that has some ([`ro_expand`]).
fn ro_subst(word: &str, exp: Exp, vars: &[Var], cfg: &Cfg, at: At) -> Option<String> {
    if word.contains('`') || word.contains("<(") || word.contains(">(") {
        return None;
    }
    let name_char = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let cs: Vec<char> = word.chars().collect();
    let (mut out, mut i) = (String::new(), 0);
    while i < cs.len() {
        if cs[i] != '$' {
            out.push(cs[i]);
            i += 1;
            continue;
        }
        let (name, next): (String, usize) = if cs.get(i + 1) == Some(&'{') {
            let close = cs[i + 2..].iter().position(|c| *c == '}')? + i + 2;
            (cs[i + 2..close].iter().collect(), close + 1)
        } else {
            let len = cs[i + 1..].iter().take_while(|c| name_char(**c)).count();
            (cs[i + 1..i + 1 + len].iter().collect(), i + 1 + len)
        };
        if name.is_empty() || !name.chars().all(name_char) || name.starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        // #971 review: zsh reads an unbraced `$NAME[..]` as a subscript, evaluated as arithmetic (`x[$(..)]` runs a command)
        if cs.get(i + 1) != Some(&'{') && cs.get(next) == Some(&'[') {
            return None;
        }
        if let Some(v) = vars.iter().find(|v| v.name == name) {
            let split = exp == Exp::Bare && v.value.contains([' ', '\t', '\n', '*', '?', '[']);
            if split || (at == At::Command && !v.program) {
                return None;
            }
            out.push_str(&v.value);
        } else if at == At::Command {
            if i != 0 || cfg.ro_home.is_empty() || name != cfg.ro_home {
                return None;
            }
            out.push('~');
        } else if at == At::Arg && cfg.ro_vars.contains(&name) {
            out.push_str(&cfg.ro_placeholder);
        } else {
            return None;
        }
        i = next;
    }
    Some(out)
}

/// Whether `word` (a command word as written, or a script path a command runs) is the engine's own binary (`ro_programs`, the home
/// directory read as `~`): it is never read as a script (#969: it is far over any read cap and would be held as unread).
pub fn is_engine_program(word: &str, cfg: &Cfg, home: Option<&std::ffi::OsStr>) -> bool {
    !cfg.ro_programs.is_empty() && ro_expand(word, Exp::Quoted, &[], cfg, home, At::Command).is_some_and(|w| cfg.ro_programs.contains(&w))
}

/// Whether the words after the engine program are one of its local verbs (`ro_verbs`). An entry's words: the leading words (a flag
/// that stands before any plain word is one too: `--version`), then flags that must stand as a whole word somewhere after
/// (`config set --check`), and `!--flag` words that must NOT appear anywhere (`doctor !--repair`: the read-only form of a verb
/// that also writes).
fn ro_verb(words: &[String], verbs: &[String]) -> bool {
    verbs.iter().any(|v| {
        let (mut lead, mut need, mut deny) = (Vec::new(), Vec::new(), Vec::new());
        for w in v.split_whitespace() {
            if let Some(d) = w.strip_prefix('!') {
                deny.push(d);
            } else if w.starts_with('-') && !lead.is_empty() {
                need.push(w);
            } else {
                lead.push(w);
            }
        }
        !lead.is_empty()
            && lead.len() <= words.len()
            && lead.iter().zip(words).all(|(p, w)| *p == "*" || *p == w.as_str())
            && need.iter().all(|f| words.iter().any(|w| w.as_str() == *f))
            && !deny.iter().any(|f| words.iter().any(|w| w.as_str() == *f))
    })
}

/// #971 review: whether a double-quoted free-text value (`--message "..."`) holds only text and plain `$NAME` / `${NAME}`: no
/// substitution (`$(..)`, a backtick, `<(..)`), no operator, flag, subscript or modifier (zsh `${(e)X}` and bash `${X@P}` run the
/// value as code; `${Z[Y]}` and zsh `$Z[Y]` evaluate `Y` as arithmetic, which runs a `$(..)` inside it).
fn ro_text(v: &str) -> bool {
    if v.contains('`') || v.contains("<(") || v.contains(">(") {
        return false;
    }
    let cs: Vec<char> = v.chars().collect();
    let name_char = |c: &char| c.is_ascii_alphanumeric() || *c == '_';
    let mut i = 0;
    while i < cs.len() {
        if cs.get(i) != Some(&'$') {
            i += 1;
            continue;
        }
        let braced = cs.get(i + 1) == Some(&'{');
        let start = i + 1 + usize::from(braced);
        // a name, or a positional parameter (`$5`: digits only), both plain values
        let digits = cs.get(start).is_some_and(char::is_ascii_digit);
        let len = cs.get(start..).unwrap_or_default().iter().take_while(|c| if digits { c.is_ascii_digit() } else { name_char(c) }).count();
        if len == 0 {
            return false;
        }
        let mut j = start + len;
        if braced {
            if cs.get(j) != Some(&'}') {
                return false;
            }
            j += 1;
        } else if cs.get(j) == Some(&'[') || (cs.get(j) == Some(&':') && cs.get(j + 1).is_some_and(|c| c.is_ascii_alphabetic() || *c == '&')) {
            return false;
        }
        i = j;
    }
    true
}

/// #971 review: whether a word as written (`raw`, quotes included) holds an unquoted `(` `)` `<` or `>` after its first `skip`
/// chars (a redirection's operator): the shell reads one as a grouping, a function definition, a glob qualifier, a process
/// substitution or a redirection, never as text. A quote it reads differently from the shell only ever leaves a char unquoted.
fn bare_meta(raw: &[char], skip: usize) -> bool {
    let (mut i, mut dollar) = (0, false);
    while i < raw.len() {
        let c = raw[i];
        match c {
            '\\' => i += 1,
            '\'' => {
                // `$'..'` honours backslash escapes, a plain single quote does not
                let ansi = dollar;
                i += 1;
                while let Some(&q) = raw.get(i)
                    && q != '\''
                {
                    i += if ansi && q == '\\' { 2 } else { 1 };
                }
            }
            '"' => {
                i += 1;
                while let Some(&q) = raw.get(i)
                    && q != '"'
                {
                    i += if q == '\\' { 2 } else { 1 };
                }
            }
            '(' | ')' | '<' | '>' if i >= skip => return true,
            _ => {}
        }
        dollar = c == '$';
        i += 1;
    }
    false
}

/// #1305 round 5: whether a word as written (`raw`, quotes included) holds an expansion the shell applies before it passes the word
/// on: outside quotes a backslash, a glob char (`*` `?` `[`), a tilde, a brace (`{`), or a `$'..'` / `$".."` (quoted text, a
/// double-quoted escape included, is read the way the shell reads it). A `$NAME` or a substitution is judged by `ro_expand` (the known variables), not here. Such a word is never a plain
/// read: what the reading resolves of it is not the argv the shell builds (a quoted or escaped `,` `{` `}` is no brace, a glob is
/// a file list), so a reader holding one exempts nothing. A quote it reads differently from the shell only ever leaves a char unquoted.
fn written_expands(raw: &[char]) -> bool {
    let mut i = 0;
    while let Some(&c) = raw.get(i) {
        match c {
            '\\' | '*' | '?' | '[' | '~' | '{' => return true,
            '$' if matches!(raw.get(i + 1), Some('\'' | '"')) => return true,
            '\'' => {
                i += 1;
                while raw.get(i).is_some_and(|&q| q != '\'') {
                    i += 1;
                }
            }
            '"' => {
                i += 1;
                while let Some(&q) = raw.get(i)
                    && q != '"'
                {
                    i += if q == '\\' { 2 } else { 1 };
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// #971 review: an assignment the plain form misses (`NAME+=..`, `NAME[..]=..`): an append, or an element of an array or a hash
/// (zsh `commands[x]=`, `functions[x]=`, `fpath+=`), can rebind the name a later command runs.
fn assign_ext(word: &str) -> bool {
    let Some((k, _)) = word.split_once('=') else { return false };
    let (k, append) = k.strip_suffix('+').map_or((k, false), |k| (k, true));
    let (name, sub) = k.strip_suffix(']').and_then(|k| k.split_once('[')).map_or((k, false), |(n, _)| (n, true));
    (append || sub) && !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit())
}

/// The parsed read exemption of `dispatch.capacity_hold` (`parsed`): the pipelines of a command list the caller's read pattern
/// must pass, `None` when the list can not be read this way (the exemption then exempts nothing and the rules decide). A bare
/// `cd <dir>` alone in its pipeline (`ro_skip`, no redirection) is dropped. An assignment alone in its pipeline is dropped and its
/// variable resolves later in the list (#971: any value the reading can resolve; only the engine binary, `ro_programs`, may then
/// stand in a command word: `E=<path>; "$E" mesh send ..`); an assignment of a variable in `ro_assign_deny` exempts nothing, and
/// one that may not run (after `&&` or `||`), runs in a subshell (`&` after it, a pipeline) or follows a command of `ro_assigners`
/// (`printf -v`) leaves its variable unknown. An allowed variable in an argument is read as `ro_placeholder`; a word with no
/// expansion outside single quotes is its text. The engine's own program with a local verb (`ro_verbs`) is a [`Part::Local`] with
/// its redirections (operator and target), the value of a `ro_text_opts` option with no substitution and no unquoted expansion
/// read as data. A reader spelled by a `ro_bin_dirs` path reads as its name. A heredoc, a substitution, an assignment in front of
/// a command, a separator outside `ro_seps` and `|`, or any other expansion exempts nothing. `home` is the home directory's path
/// (a command word that starts with it reads as `~/`).
pub fn read_only_parts(cmd: &str, cfg: &Cfg, home: Option<&std::ffi::OsStr>) -> Option<Vec<Part>> {
    ro_walk(cmd, cfg, home, false).map(|v| v.into_iter().map(|(_, p)| p).collect())
}

/// #971: the engine-local calls of a list the parsed read exemption could not pass as a whole, each with its place in `cmd` (byte
/// range of its pipeline, pipe tail included) for the caller to judge (tail and redirections) and mask out, so that the rest of the
/// list is decided as it would be without them (an engine-local call is no reason to hold what passes on its own). It reads the list
/// as [`read_only_parts`] does, but a pipeline it can not vouch for is kept for the rules instead of voiding the list; after such a
/// pipeline no variable assigned before it is known, and after an assignment of a `ro_assign_deny` variable, a `ro_assigners`
/// command or a function definition (anywhere in the list) no later call is masked. `None` when the list can not be split (a
/// heredoc, a separator outside `ro_seps` and `|`, an open quote) or `ro_seps` is empty.
pub fn local_spans(cmd: &str, cfg: &Cfg, home: Option<&std::ffi::OsStr>) -> Option<Vec<(std::ops::Range<usize>, Part)>> {
    let bytes: Vec<usize> = cmd.char_indices().map(|(b, _)| b).chain(std::iter::once(cmd.len())).collect();
    let spans = ro_walk(cmd, cfg, home, true)?;
    Some(spans.into_iter().filter(|(_, p)| matches!(p, Part::Local(..))).filter_map(|((a, b), p)| Some((*bytes.get(a)?..*bytes.get(b)?, p))).collect())
}

/// The reading of [`read_only_parts`] (`lenient` false: any pipeline it can not vouch for voids the list) and of [`local_spans`]
/// (`lenient` true: such a pipeline is left out, see there); each part with its pipeline's char range in the command.
fn ro_walk(cmd: &str, cfg: &Cfg, home: Option<&std::ffi::OsStr>, lenient: bool) -> Option<Vec<(Span, Part)>> {
    if cfg.ro_seps.is_empty() {
        return None;
    }
    // each list item: its pipeline elements (words with how they expand), the separators before and after it, and its char range
    struct Item {
        pipe: Vec<Vec<(String, Exp)>>,
        /// #1305: each word's value as the shell passes it on (nothing blanked), element by element as `pipe`
        vals: Vec<Vec<String>>,
        /// #1305 round 5: whether each word as written holds an expansion ([`written_expands`]), element by element as `pipe`
        exps: Vec<Vec<bool>>,
        before: &'static str,
        after: &'static str,
        span: Option<Span>,
        meta: bool,
    }
    let fresh =
        |before: &'static str| Item { pipe: vec![Vec::new()], vals: vec![Vec::new()], exps: vec![Vec::new()], before, after: "", span: None, meta: false };
    let chars: Vec<char> = cmd.chars().collect();
    let mut lists: Vec<Item> = vec![fresh("")];
    let (toks, spans) = split_at(cmd, cfg)?;
    let mut spans = spans.into_iter();
    for t in toks {
        match t {
            Tok::Body(..) => return None,
            Tok::Sep(s) if cfg.ro_seps.iter().any(|x| x == s) => {
                lists.last_mut()?.after = s;
                lists.push(fresh(s));
            }
            Tok::Sep("|") => {
                let item = lists.last_mut()?;
                item.pipe.push(Vec::new());
                item.vals.push(Vec::new());
                item.exps.push(Vec::new());
            }
            Tok::Sep(_) => return None,
            Tok::Word(w, _, value, exp) => {
                let (a, b) = spans.next()?;
                let item = lists.last_mut()?;
                item.span = Some(item.span.map_or((a, b), |(a0, _)| (a0, b)));
                // a redirection's own operator is no stray metacharacter when the word starts with it as written
                let raw = chars.get(a..b)?;
                let op = if is_redir(&w) { redir_split(&w).0 } else { "" };
                let skip = if raw.iter().copied().take(op.chars().count()).eq(op.chars()) { op.chars().count() } else { 0 };
                item.meta |= bare_meta(raw, skip);
                item.pipe.last_mut()?.push((w, exp));
                item.vals.last_mut()?.push(value);
                item.exps.last_mut()?.push(written_expands(raw));
            }
        }
    }
    let denied = |k: &str| {
        k == cfg.ro_home
            || cfg.ro_vars.iter().any(|v| v == k)
            || cfg.ro_assign_deny.iter().any(|d| d.strip_suffix('*').map_or(d == k, |pre| k.starts_with(pre)))
    };
    let mut vars: Vec<Var> = Vec::new();
    let mut parts = Vec::new();
    let mut tainted = false;
    for Item { pipe, vals, exps, before, after, span, meta } in lists {
        if pipe.len() == 1 && pipe[0].is_empty() {
            continue;
        }
        let span = span?;
        if pipe.iter().any(Vec::is_empty) {
            return None;
        }
        // lenient: a list that may rebind a name (an assignment of a denied variable, an assigning command, a function definition, as
        // a command word or behind wrapper words such as `then` or `sudo`) masks nothing from there on
        let rebinds = |el: &Vec<(String, Exp)>| {
            for (w, _) in el {
                if w.ends_with("()")
                    || cfg.ro_assigners.iter().any(|a| *a == base(w))
                    || w.split_once('=').is_some_and(|(k, _)| is_assign(w) && denied(k))
                    || assign_ext(w)
                {
                    return true;
                }
                if !is_assign(w) && !cfg.cmd_wrappers.iter().any(|x| *x == base(w)) {
                    return false;
                }
            }
            false
        };
        // #971 review: an unquoted ( ) < > inside a word (a zsh multi-name function `a b () ..`, a glob qualifier `*(e:..:)`, a
        // redirection joined to a word `x>f`) is shell syntax no word list reads: it exempts nothing and masks nothing from there
        // on; nor does an expansion that assigns (`${E::=..}`, `$((E=1))`)
        let assigns = |w: &str| {
            let braced = w.find("${").is_some_and(|at| w[at..].contains('='));
            braced || w.contains("((") || w.contains("$[")
        };
        let assigning = pipe.iter().flatten().any(|(w, e)| *e != Exp::Lit && assigns(w));
        if meta && !lenient {
            return None;
        }
        if lenient && (meta || assigning || pipe.iter().any(rebinds)) {
            tainted = true;
        }
        if lenient && tainted {
            continue;
        }
        let first = &pipe[0];
        // #971 review: only a pipeline of one element is an assignment (`X=1 | git push` runs the rest of its pipe)
        if pipe.len() == 1 && first.iter().all(|(w, _)| is_assign(w)) {
            // an assignment that may not run, or runs in a subshell, leaves its variable unknown
            let sure = !matches!(before, "&&" | "||") && after != "&";
            for (w, exp) in first {
                let (k, v) = w.split_once('=')?;
                if denied(k) {
                    return None;
                }
                let program = ro_expand(v, *exp, &vars, cfg, home, At::Command).filter(|p| cfg.ro_programs.contains(p));
                let value = match program {
                    Some(p) => Some((p, true)),
                    None => ro_expand(v, *exp, &vars, cfg, home, At::Target).map(|v| (v, false)),
                };
                // #971 review: a value the reading can not resolve (a substitution, a backtick, `${x:=..}`) may run something,
                // whether or not the assignment itself runs: it exempts nothing (lenient: masks nothing from here on)
                if value.is_none() && ro_expand(v, *exp, &vars, cfg, home, At::Arg).is_none() {
                    if !lenient {
                        return None;
                    }
                    tainted = true;
                }
                vars.retain(|x| x.name != k);
                if !sure {
                    continue;
                }
                if let Some((value, program)) = value {
                    vars.push(Var { name: k.to_string(), value, program });
                }
            }
            continue;
        }
        // a command that may assign a variable (`printf -v E ..`) leaves every variable assigned before it unknown
        if pipe.iter().any(|el| cfg.ro_assigners.iter().any(|a| *a == base(&el[0].0))) {
            vars.clear();
        }
        // only a bare `cd <dir>` is dropped: one with a redirection or more words is left for the read pattern (and so the rules)
        if pipe.len() == 1 && first.len() <= 2 && !first.iter().any(|(w, _)| is_redir(w)) && cfg.ro_skip.iter().any(|s| *s == first[0].0) {
            let read = first[1..].iter().all(|(w, exp)| ro_expand(w, *exp, &vars, cfg, home, At::Arg).is_some());
            if !read && !lenient {
                return None;
            }
            // #971 review: an unreadable `cd` (`cd ${E::=/bin/sh}`) is not just dropped: it masks nothing from here on
            tainted |= !read;
            continue;
        }
        // lenient: a pipeline every word of which resolves (no `$((E=1))` or `${E:=x}`) and every command of which never assigns
        // (`ro_inert`, an allow list: zsh's `print -v`, `integer` assign too) keeps the variables known; any other pipeline is kept for
        // the rules and leaves every variable unknown
        let inert = || pipe.iter().all(|el| cfg.ro_inert.iter().any(|x| *x == base(&el[0].0)));
        match ro_pipeline(&pipe, &vals, &exps, &vars, cfg, home) {
            Some(Part::Read { .. }) if lenient && inert() => {}
            Some(Part::Read { .. }) if lenient => vars.clear(),
            Some(part) => parts.push((span, part)),
            None if lenient => vars.clear(),
            None => return None,
        }
    }
    Some(parts)
}

/// One pipeline of [`ro_walk`] that is neither an assignment nor a bare `cd`: the engine program with a local verb
/// ([`Part::Local`]: its pipe tail and redirections; the value of a `ro_text_opts` option read as data when nothing in it runs or is
/// split), or any other command as text with its expansions resolved ([`Part::Read`]; a reader spelled by a `ro_bin_dirs` path reads
/// as its name). `None` when a word can not be resolved or the engine verb is not a local one.
fn ro_pipeline(pipe: &[Vec<(String, Exp)>], vals: &[Vec<String>], exps: &[Vec<bool>], vars: &[Var], cfg: &Cfg, home: Option<&std::ffi::OsStr>) -> Option<Part> {
    let bin = |w: String| -> String {
        let short = cfg.ro_bin_dirs.iter().find_map(|d| w.strip_prefix(d.as_str()).filter(|r| !r.is_empty() && !r.contains('/')));
        short.map_or(w.clone(), str::to_string)
    };
    let first = pipe.first()?;
    let (w0, e0) = first.first()?;
    let prog = ro_expand(w0, *e0, vars, cfg, home, At::Command)?;
    if !cfg.ro_programs.contains(&prog) {
        return ro_read(pipe, vals, exps, vars, cfg, home, &bin);
    }
    let mut tail = Vec::new();
    for el in pipe.iter().skip(1) {
        let words = el.iter().map(|(w, exp)| ro_expand(w, *exp, vars, cfg, home, At::Arg)).collect::<Option<Vec<_>>>()?;
        let mut words = words.into_iter();
        let head = bin(words.next()?);
        tail.push(std::iter::once(head).chain(words).collect::<Vec<_>>().join(" "));
    }
    let tail = tail.join(" | ");
    let (mut args, mut redirs) = (Vec::new(), Vec::new());
    let mut k = 1;
    while k < first.len() {
        let (w, exp) = first.get(k)?;
        if is_redir(w) {
            let (op, target) = redir_split(w);
            let target = if target.is_empty() {
                k += 1;
                let (t, texp) = first.get(k)?;
                ro_expand(t, *texp, vars, cfg, home, At::Target)?
            } else {
                ro_expand(target, *exp, vars, cfg, home, At::Target)?
            };
            redirs.push(format!("{op}{target}"));
        } else if let Some(text) = cfg.ro_text_opts.iter().find(|o| *o == w || w.strip_prefix(o.as_str()).is_some_and(|r| r.starts_with('='))) {
            // a free-text value is data when nothing in it runs or is split: read as the placeholder
            let joined = w.len() > text.len();
            // #971 review: a missing value, or a redirection in its place (`--message >f`), exempts nothing
            let (v, e) = if joined { (&w[text.len() + 1..], *exp) } else { first.get(k + 1).map(|(v, e)| (v.as_str(), *e))? };
            if !joined && is_redir(v) {
                return None;
            }
            if e == Exp::Lit || (e == Exp::Quoted && ro_text(v)) {
                args.push(text.clone());
                args.push(cfg.ro_placeholder.clone());
                k += usize::from(!joined);
            } else {
                args.push(ro_expand(w, *exp, vars, cfg, home, At::Arg)?);
            }
        } else {
            args.push(ro_expand(w, *exp, vars, cfg, home, At::Arg)?);
        }
        k += 1;
    }
    ro_verb(&args, &cfg.ro_verbs).then_some(Part::Local(tail, redirs))
}

/// #1305: a pipeline of plain reads ([`Part::Read`]): each element's command word (a reader spelled by a `ro_bin_dirs` path read as
/// its name by `bin`) and its arguments with their expansions resolved; a redirection (`2>/dev/null`, `> f`) is taken out of the
/// words into `redirs` for the caller's redirection pattern; in `texts`, every `ro_data_chars` character of an argument reads as
/// `ro_placeholder` (an argument here holds no live expansion, substitution or unquoted operator: those exempt nothing before
/// this), so a quoted `(` or `|` in a grep pattern is data the read pattern never sees as syntax. `None` when a word can not be
/// resolved or a redirection has no target. `vals` holds each word's value as passed on (nothing blanked), read into `elems`.
fn ro_read(
    pipe: &[Vec<(String, Exp)>],
    vals: &[Vec<String>],
    exps: &[Vec<bool>],
    vars: &[Var],
    cfg: &Cfg,
    home: Option<&std::ffi::OsStr>,
    bin: &dyn Fn(String) -> String,
) -> Option<Part> {
    let mask = |w: &str| -> String { w.chars().map(|c| if cfg.ro_data_chars.contains(c) { cfg.ro_placeholder.clone() } else { c.to_string() }).collect() };
    let (mut texts, mut elems, mut redirs, mut argv) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (n, el) in pipe.iter().enumerate() {
        let (w0, e0) = el.first()?;
        let head = bin(ro_expand(w0, *e0, vars, cfg, home, if n == 0 { At::Command } else { At::Arg })?);
        let no_expand = cfg.ro_no_expand.contains(&head);
        let checked = no_expand
            || cfg.ro_expand_checked.iter().any(|c| match c.split_once(' ') {
                Some((cmd, sub)) => cmd == head && el.iter().skip(1).any(|(w, _)| w == sub),
                None => *c == head,
            });
        let (mut text, mut raw) = (vec![head.clone()], vec![head]);
        let mut k = 1;
        while k < el.len() {
            let (w, exp) = el.get(k)?;
            // #1305 round 5: a word the shell expands before passing it on (brace list, glob, tilde, backslash, `$'..'`) is no plain
            // read: the reading cannot know the argv that results, so it exempts nothing
            if checked && *exps.get(n)?.get(k)? {
                return None;
            }
            // a reader whose program no expansion may reach: any expanding word makes the list unreadable (exempts nothing)
            if no_expand && *exp != Exp::Lit {
                return None;
            }
            if is_redir(w) {
                let (op, target) = redir_split(w);
                let target = if target.is_empty() {
                    k += 1;
                    let (t, texp) = el.get(k)?;
                    ro_expand(t, *texp, vars, cfg, home, At::Target)?
                } else {
                    ro_expand(target, *exp, vars, cfg, home, At::Target)?
                };
                redirs.push(format!("{op}{target}"));
            } else {
                // the read pattern sees the resolved word, masked; the deny patterns the resolved word too, or, when the reading
                // blanked a quoted separator in it, its value as passed on (a quoted `|` kept)
                let word = ro_expand(w, *exp, vars, cfg, home, At::Arg)?;
                let value = vals.get(n)?.get(k)?;
                // a program word that held a quoted separator (blanked to a space in `word`) is read with the separator kept
                // (masked), so a script `1p;e` never reads as the two words `1p e` (every word of such a reader is a literal)
                let shown = if no_expand && value != w { value } else { &word };
                text.push(mask(shown));
                raw.push(if value == w { word } else { value.clone() });
            }
            k += 1;
        }
        texts.push(text.join(" "));
        elems.push(raw.join(" "));
        argv.push(raw);
    }
    Some(Part::Read { texts, elems, redirs, words: argv })
}

/// A command read the shell's way.
pub struct Normalised {
    /// The words joined by one space, the unquoted separators kept as they were, quotes and backslashes gone.
    pub text: String,
    /// True when a gh text value was blanked out of `text`.
    pub stripped: bool,
    /// The first git subcommand that is not in `git_known` (an alias, an external command, a typo), if any.
    pub git_unknown: Option<String>,
    /// First configured class matching a parsed git invocation.
    pub git_hold: Option<String>,
    /// More texts the rules match: each re-reading of the joined words, and the commands a heredoc body substitutes.
    pub extra: Vec<String>,
    /// #920: the first gh subcommand that is not in `gh_known` (a gh alias, an extension), if any.
    pub gh_unknown: Option<String>,
    /// #920: command names that are in no word list of `unknown_known`: what a shell alias or function defined earlier in the session
    /// would be called. The caller drops the ones that resolve to a binary on PATH.
    pub unknown_cmds: Vec<String>,
    /// #920: the scripts the command runs by path (`./x.sh`, `bash x.sh`, `node x.js`), as written.
    pub scripts: Vec<String>,
    /// #920: the directories a `cd_cmds` command changes to, in order, as written.
    pub cds: Vec<String>,
    /// #928: how many wrapper-option values were skipped to find a command (`sudo -u bob cmd`).
    pub opt_skips: usize,
    /// #969: the command words the top level runs (wrappers, assignments and redirections skipped), as written: what is called, never
    /// an argument that only names a program (`pgrep -f 'ah-engine serve'`).
    pub cmds: Vec<String>,
    /// #969: the code a shell named in `ro_shells` runs (`bash -c '..'`, `eval ..`), read again by [`normalise`] for its commands.
    pub shell_code: Vec<String>,
    /// A wrapper parse exceeded its bounds, found no command, or could not read split code.
    pub wrapper_unsure: bool,
    /// Every command reading of a wrapper, each requiring the caller's read-only check.
    pub wrapper_reads: Vec<String>,
    /// Composed split commands awaiting read-only validation, including env's trailing arguments.
    pub wrapper_splits: Vec<String>,
    /// The codes of `wrapper_splits` that came from an ambiguous parse (several candidates): only those make their inner commands
    /// reads the caller must pass; a split with one clean reading takes the verdict of the command it wraps.
    pub wrapper_split_amb: Vec<String>,
    /// Every command leaf of this reading, including unwrapped leaves of split payloads.
    pub command_reads: Vec<String>,
    /// Additional candidate branches explored by actual wrapper parses.
    pub wrapper_forks: usize,
    /// Script references from executed split payloads, which the caller must inspect successfully.
    pub wrapper_scripts: Vec<String>,
    /// Command leaves whose program is a script reference, rather than a plain reader.
    script_reads: Vec<String>,
}

enum Tok {
    /// The word with quoted separators blanked, whether it can run something, its value as the shell passes it on (quotes
    /// removed, nothing blanked: what a nested shell would read), and how it expands ([`Exp`]).
    Word(String, bool, String, Exp),
    Sep(&'static str),
    /// A heredoc body (its delimiter line kept) and whether it can run something (an unquoted delimiter and a substitution).
    Body(String, bool),
}

/// #971: how a word expands, for the parsed read exemption: `Lit` holds no expansion outside single quotes (a `$`, a backtick or
/// `<(` in it is text), `Quoted` only expansions inside double quotes (no word splitting or globbing of their values), `Bare` an
/// unquoted expansion (its value is split and globbed).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Exp {
    /// No expansion outside single quotes.
    Lit,
    /// Expansions inside double quotes only.
    Quoted,
    /// An unquoted expansion.
    Bare,
}

/// A brace list `pre{a,b}post` expanded the way bash does (nested lists too): the first `cap` words, in order; a word with no list is
/// itself. The work is bounded by the word's length times `cap` (T-381: with only the result capped, a script line with some twenty
/// lists held a worker for seconds), and nothing recurses.
fn braces(word: &str, cap: usize) -> Vec<String> {
    let cs: Vec<char> = word.chars().collect();
    // each list by its opening brace: the ends of its alternatives (its own commas, then its closing brace)
    let mut lists: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    let mut unclosed: Vec<(usize, Vec<usize>)> = Vec::new();
    for (k, c) in cs.iter().enumerate() {
        match c {
            '{' => unclosed.push((k, Vec::new())),
            ',' => {
                if let Some((_, commas)) = unclosed.last_mut() {
                    commas.push(k);
                }
            }
            '}' => {
                if let Some((open, mut ends)) = unclosed.pop()
                    && !ends.is_empty()
                {
                    ends.push(k);
                    lists.insert(open, ends);
                }
            }
            _ => {}
        }
    }
    if lists.is_empty() {
        return vec![word.to_string()];
    }
    // a piece of the word still to read (from, to) and the piece that follows it
    let mut pieces: Vec<(usize, usize, Option<usize>)> = vec![(0, cs.len(), None)];
    // the words still to build: how much of `text` they keep, and the piece they go on with
    let mut todo: Vec<(usize, usize)> = vec![(0, 0)];
    let (mut text, mut out) = (String::new(), Vec::new());
    while out.len() < cap {
        let Some((keep, first)) = todo.pop() else { break };
        text.truncate(keep);
        let mut at = Some(first);
        while let Some((from, to, next)) = at.and_then(|p| pieces.get(p).copied()) {
            let Some((&open, ends)) = lists.range(from..to).next() else {
                text.extend(&cs[from..to]);
                at = next;
                continue;
            };
            text.extend(&cs[from..open]);
            let after = ends.last().map_or(to, |close| close + 1);
            pieces.push((after, to, next));
            let rest = Some(pieces.len() - 1);
            let starts = std::iter::once(open + 1).chain(ends.iter().map(|end| end + 1));
            let alternatives: Vec<(usize, usize)> = starts.zip(ends.iter().copied()).collect();
            // the last one first: the next word to build is taken from the end of `todo`
            for &(a, z) in alternatives.iter().rev() {
                pieces.push((a, z, rest));
                todo.push((text.len(), pieces.len() - 1));
            }
            at = todo.pop().map(|(_, p)| p);
        }
        out.push(text.clone());
    }
    out
}

/// A quoted or escaped separator character is data: a space stands in for it, so it can not end or hide a command.
fn lit(out: &mut String, c: char) {
    out.push(if matches!(c, ';' | '&' | '|' | '\n' | '\r') { ' ' } else { c });
}

/// A heredoc opening at `cs[i]` (`<<`, not the here-string `<<<`): its delimiter, `<<-` (leading tabs dropped), and whether the
/// delimiter is quoted (the body then runs nothing).
fn heredoc_at(cs: &[char], i: usize) -> Option<(String, bool, bool)> {
    if cs.get(i) != Some(&'<') || cs.get(i + 1) != Some(&'<') || cs.get(i + 2) == Some(&'<') || (i > 0 && cs[i - 1] == '<') {
        return None;
    }
    let mut j = i + 2;
    let tabs = cs.get(j) == Some(&'-');
    if tabs {
        j += 1;
    }
    while matches!(cs.get(j), Some(' ' | '\t')) {
        j += 1;
    }
    let (mut delim, mut quoted) = (String::new(), false);
    while let Some(&d) = cs.get(j) {
        if d.is_whitespace() || matches!(d, ';' | '|' | '&' | '<' | '>' | '(' | ')') {
            break;
        }
        if matches!(d, '\'' | '"' | '\\') {
            quoted = true;
        } else {
            delim.push(d);
        }
        j += 1;
    }
    (!delim.is_empty()).then_some((delim, tabs, quoted))
}

/// The bodies of the heredocs a line opened, read from `*i` (just past that line's newline) up to each delimiter line: each body
/// (its delimiter line kept) and whether it can run something.
fn heredoc_bodies(cs: &[char], i: &mut usize, opened: Vec<(String, bool, bool)>) -> Vec<(String, bool)> {
    let n = cs.len();
    let mut out = Vec::new();
    for (delim, tabs, quoted) in opened {
        let mut body = String::new();
        while *i < n {
            let end = cs[*i..].iter().position(|d| *d == '\n').map_or(n, |p| *i + p);
            let line: String = cs[*i..end].iter().collect();
            *i = (end + 1).min(n);
            body.push_str(&line);
            if (if tabs { line.trim_start_matches('\t') } else { line.as_str() }) == delim {
                break;
            }
            body.push('\n');
        }
        let runs = !quoted && (body.contains("$(") || body.contains('`') || body.contains("${"));
        out.push((body, runs));
    }
    out
}

/// Where a substitution that opens at `cs[i]` (`$(` or a backtick) ends: the index just past its closing `)` or backtick. Inside it
/// a new quoting context starts, as in the shell (`"$(echo ")")"` is one word): quotes, escapes, nested parentheses, comments,
/// arithmetic and heredoc bodies are skipped. `None` when it does not close.
fn sub_end(cs: &[char], i: usize) -> Option<usize> {
    if cs.get(i) == Some(&'`') {
        let mut j = i + 1;
        loop {
            match *cs.get(j)? {
                '\\' => j += 2,
                '`' => return Some(j + 1),
                _ => j += 1,
            }
        }
    }
    let (mut j, mut depth, mut arith) = (i + 2, 1usize, 0usize);
    let mut pending: Vec<(String, bool, bool)> = Vec::new();
    loop {
        let c = *cs.get(j)?;
        let start = j == i + 2 || matches!(cs[j - 1], ' ' | '\t' | '\n' | ';' | '|' | '&' | '(');
        match c {
            '\\' => j += 2,
            '\'' => {
                j += 1;
                while *cs.get(j)? != '\'' {
                    j += 1;
                }
                j += 1;
            }
            '"' => {
                j += 1;
                loop {
                    match *cs.get(j)? {
                        '\\' => j += 2,
                        '"' => break,
                        '$' if cs.get(j + 1) == Some(&'(') => j = sub_end(cs, j)?,
                        '`' => j = sub_end(cs, j)?,
                        _ => j += 1,
                    }
                }
                j += 1;
            }
            '`' => j = sub_end(cs, j)?,
            '#' if start => {
                while j < cs.len() && cs[j] != '\n' {
                    j += 1;
                }
            }
            '\n' => {
                j += 1;
                heredoc_bodies(cs, &mut j, std::mem::take(&mut pending));
            }
            '(' => {
                if cs.get(j + 1) == Some(&'(') && (start || cs[j - 1] == '$') {
                    arith += 1;
                }
                depth += 1;
                j += 1;
            }
            ')' => {
                if arith > 0 && cs.get(j + 1) == Some(&')') {
                    arith -= 1;
                }
                depth -= 1;
                j += 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            '<' if arith == 0 => {
                if let Some(h) = heredoc_at(cs, j) {
                    pending.push(h);
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
}

/// Splits `cmd` into words and unquoted separators. `None` when a quote or a substitution is left open (the caller holds the call
/// under `unreadable`). A word is "live" when it holds a substitution (`$(..)`, `${..}`, a backtick, `<(..)`, `>(..)`) outside single
/// quotes: it can run something.
fn split(cmd: &str, cfg: &Cfg) -> Option<Vec<Tok>> {
    split_at(cmd, cfg).map(|(toks, _)| toks)
}

/// A word's first and one-past-last char index in the command.
type Span = (usize, usize);

/// [`split`], with the place of each word token in `cmd` (in order, one per `Tok::Word`: its first and one-past-last char index,
/// quotes included), for #971's masking of the engine-local calls.
#[allow(unused_assignments)] // the last flush! resets state nothing reads
fn split_at(cmd: &str, cfg: &Cfg) -> Option<(Vec<Tok>, Vec<Span>)> {
    let cs: Vec<char> = cmd.chars().collect();
    let n = cs.len();
    let mut toks: Vec<Tok> = Vec::new();
    let (mut spans, mut wstart): (Vec<Span>, usize) = (Vec::new(), 0);
    // cur: the word with quoted separators blanked; raw: its value as the shell passes it on
    let (mut cur, mut raw, mut live, mut in_word, mut brace) = (String::new(), String::new(), false, false, false);
    let mut exp = Exp::Lit;
    let mut pending: Vec<(String, bool, bool)> = Vec::new();
    #[derive(PartialEq, Eq)]
    enum CasePhase {
        Head,
        Pattern,
        Body,
    }
    let mut cases = Vec::new();
    let mut command_start = true;
    let mut pattern_parens = 0usize;
    let mut pattern_params = 0usize;
    let mut arith = 0usize;
    let mut i = 0;
    macro_rules! put {
        ($c:expr) => {{
            let c: char = $c;
            lit(&mut cur, c);
            raw.push(c);
        }};
    }
    macro_rules! flush {
        () => {
            if in_word {
                let (w, r) = (std::mem::take(&mut cur), std::mem::take(&mut raw));
                // Reserved words are syntax only when written literally at their command boundary.
                let syntax = cs.get(wstart..i).is_some_and(|written| written.iter().copied().eq(w.chars()));
                let mut case_pattern_start = false;
                if syntax {
                    if command_start && w.trim_start_matches('(') == "case" && cases.last().is_none_or(|phase| *phase == CasePhase::Body) {
                        cases.push(CasePhase::Head);
                    } else if cases.last() == Some(&CasePhase::Head) && w == "in" {
                        if let Some(phase) = cases.last_mut() {
                            *phase = CasePhase::Pattern;
                        }
                        pattern_parens = 0;
                        pattern_params = 0;
                        case_pattern_start = true;
                    } else if command_start && w == "esac" {
                        let _ = cases.pop();
                    }
                }
                // A pattern word cannot open a reserved-word command (including an alternative named esac).
                command_start = case_pattern_start
                    || cases.last() != Some(&CasePhase::Pattern)
                        && syntax
                        && ((command_start && cfg.cmd_keyword_prefixes.contains(&w)) || matches!(w.as_str(), "(" | "{"));
                if brace && cfg.brace_cap > 0 {
                    for (k, w) in braces(&w, cfg.brace_cap).into_iter().enumerate() {
                        toks.push(Tok::Word(w, live, if k == 0 { r.clone() } else { String::new() }, exp));
                        spans.push((wstart, i));
                    }
                } else {
                    toks.push(Tok::Word(w, live, r, exp));
                    spans.push((wstart, i));
                }
                live = false;
                exp = Exp::Lit;
                in_word = false;
                brace = false;
            }
        };
    }
    while i < n {
        let c = cs[i];
        let next = cs.get(i + 1).copied();
        if !in_word {
            wstart = i;
        }
        match c {
            ' ' | '\t' | '\r' => {
                flush!();
                i += 1;
            }
            // a comment: the rest of the line is no command, and a quote in it opens nothing
            '#' if !in_word => {
                while i < n && cs[i] != '\n' {
                    i += 1;
                }
            }
            // Keep process substitution as one word so its closing parenthesis never
            // becomes part of the last argument when its command is read again.
            '<' | '>' if next == Some('(') => {
                let end = sub_end(&cs, i)?;
                // sub_end returns the index just past the closing ')', so the range lies inside `cs`
                let sub = cs.get(i..end)?;
                in_word = true;
                live = true;
                exp = Exp::Bare;
                cur.extend(sub);
                raw.extend(sub);
                i = end;
            }
            // $"..." is a (translated) double-quoted word
            '$' if next == Some('"') => {
                in_word = true;
                i += 1;
            }
            '\\' => {
                match next {
                    Some('\n') => {}
                    Some(d) => {
                        in_word = true;
                        put!(d);
                    }
                    None => {}
                }
                i += 2;
            }
            '\'' => {
                in_word = true;
                i += 1;
                loop {
                    let d = *cs.get(i)?;
                    i += 1;
                    if d == '\'' {
                        break;
                    }
                    put!(d);
                }
            }
            '"' => {
                in_word = true;
                i += 1;
                loop {
                    let d = *cs.get(i)?;
                    match d {
                        '"' => {
                            i += 1;
                            break;
                        }
                        '\\' => {
                            i += 1;
                            match cs.get(i).copied() {
                                Some(e @ ('$' | '`' | '"' | '\\')) => {
                                    put!(e);
                                    i += 1;
                                }
                                Some('\n') => i += 1,
                                _ => put!('\\'),
                            }
                        }
                        // a substitution opens a new quoting context: copied as written, up to its close
                        '`' | '$' if d == '`' || cs.get(i + 1) == Some(&'(') => {
                            live = true;
                            exp = exp.max(Exp::Quoted);
                            let end = sub_end(&cs, i)?;
                            for &e in &cs[i..end] {
                                cur.push(e);
                                raw.push(e);
                            }
                            i = end;
                        }
                        '$' => {
                            if cs.get(i + 1) == Some(&'{') {
                                live = true;
                            }
                            exp = exp.max(Exp::Quoted);
                            put!(d);
                            i += 1;
                        }
                        _ => {
                            put!(d);
                            i += 1;
                        }
                    }
                }
            }
            '$' if next == Some('\'') => {
                // ANSI-C quoting: the escapes a command word is spelled with are decoded
                in_word = true;
                i += 2;
                loop {
                    let d = *cs.get(i)?;
                    i += 1;
                    match d {
                        '\'' => break,
                        '\\' => {
                            let e = *cs.get(i)?;
                            i += 1;
                            match e {
                                'n' => put!('\n'),
                                't' => put!('\t'),
                                'r' => put!('\r'),
                                'u' | 'U' => {
                                    let (mut v, mut k) = (0u32, 0);
                                    while k < if e == 'u' { 4 } else { 8 } {
                                        match cs.get(i).and_then(|h| h.to_digit(16)) {
                                            Some(h) => {
                                                v = v.wrapping_mul(16).wrapping_add(h);
                                                i += 1;
                                                k += 1;
                                            }
                                            None => break,
                                        }
                                    }
                                    put!(char::from_u32(v).unwrap_or(' '));
                                }
                                'x' | '0'..='7' => {
                                    let radix = if e == 'x' { 16 } else { 8 };
                                    let mut v = if e == 'x' { 0 } else { e.to_digit(8).unwrap_or(0) };
                                    let mut k = 0;
                                    while k < 2 {
                                        match cs.get(i).and_then(|h| h.to_digit(radix)) {
                                            Some(h) => {
                                                v = v * radix + h;
                                                i += 1;
                                                k += 1;
                                            }
                                            None => break,
                                        }
                                    }
                                    put!(char::from_u32(v).unwrap_or(' '));
                                }
                                other => put!(other),
                            }
                        }
                        _ => put!(d),
                    }
                }
            }
            ';' | '\n' => {
                flush!();
                toks.push(Tok::Sep(if c == ';' { ";" } else { "\n" }));
                command_start = true;
                if c == ';' && matches!(next, Some(';' | '&')) && cases.last() == Some(&CasePhase::Body) {
                    if let Some(phase) = cases.last_mut() {
                        *phase = CasePhase::Pattern;
                    }
                    pattern_parens = 0;
                    pattern_params = 0;
                }
                i += 1;
                // the bodies of the heredocs this line opened: data up to each delimiter line
                if c == '\n' {
                    for (body, runs) in heredoc_bodies(&cs, &mut i, std::mem::take(&mut pending)) {
                        toks.push(Tok::Body(body, runs));
                        toks.push(Tok::Sep("\n"));
                    }
                }
            }
            '|' => {
                if i > 0 && cs[i - 1] == '>' && in_word {
                    cur.push('|');
                    raw.push('|');
                    i += 1;
                } else {
                    flush!();
                    // A pattern pipe joins alternatives; it does not begin an esac terminator.
                    command_start = cases.last() != Some(&CasePhase::Pattern);
                    match next {
                        Some('|') => {
                            toks.push(Tok::Sep("||"));
                            i += 2;
                        }
                        Some('&') => {
                            toks.push(Tok::Sep("|&"));
                            i += 2;
                        }
                        _ => {
                            toks.push(Tok::Sep("|"));
                            i += 1;
                        }
                    }
                }
            }
            '&' => {
                if next == Some('&') {
                    flush!();
                    toks.push(Tok::Sep("&&"));
                    command_start = true;
                    i += 2;
                } else if (i > 0 && matches!(cs[i - 1], '>' | '<') && in_word) || next == Some('>') {
                    in_word = true;
                    cur.push('&');
                    raw.push('&');
                    i += 1;
                } else {
                    flush!();
                    toks.push(Tok::Sep("&"));
                    command_start = true;
                    i += 1;
                }
            }
            ')' if cases.last() == Some(&CasePhase::Pattern) && pattern_parens == 0 && pattern_params == 0 => {
                flush!();
                toks.push(Tok::Sep(")"));
                if let Some(phase) = cases.last_mut() {
                    *phase = CasePhase::Body;
                }
                command_start = true;
                i += 1;
            }
            _ => {
                if cases.last() == Some(&CasePhase::Pattern) {
                    if c == '{' && (pattern_params > 0 || i > 0 && cs[i - 1] == '$') {
                        pattern_params += 1;
                    } else if c == '}' {
                        pattern_params = pattern_params.saturating_sub(1);
                    }
                    if c == '(' && pattern_params == 0 && in_word {
                        pattern_parens += 1;
                    } else if c == ')' && pattern_params == 0 {
                        pattern_parens = pattern_parens.saturating_sub(1);
                    }
                }
                // arithmetic ($(( )) or (( ))): its << is a shift, not a heredoc
                if c == '(' && next == Some('(') && (!in_word || cur.ends_with('$')) {
                    arith += 1;
                } else if c == ')' && next == Some(')') && arith > 0 {
                    arith -= 1;
                }
                in_word = true;
                if c == '`' || (matches!(c, '$' | '<' | '>') && matches!(next, Some('(' | '{')) && (c == '$' || next == Some('('))) {
                    live = true;
                }
                if c == '`' || c == '$' || (matches!(c, '<' | '>') && next == Some('(')) {
                    exp = Exp::Bare;
                }
                if c == '{' && (i == 0 || cs[i - 1] != '$') {
                    brace = true;
                }
                if arith == 0
                    && let Some(h) = heredoc_at(&cs, i)
                {
                    pending.push(h);
                }
                cur.push(c);
                raw.push(c);
                i += 1;
            }
        }
    }
    flush!();
    Some((toks, spans))
}

fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// A duration word of `timeout`: digits with an optional fraction (`1.5`, `.5`, `1.`) and an optional s, m, h or d. A bare `.` is
/// no number. Accepted by GNU timeout but rejected here, so held as unparsable: an exponent (`1e3`), `inf`, `nan`.
fn is_duration(word: &str) -> bool {
    let num = word.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(word);
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    match num.split_once('.') {
        Some((whole, frac)) => digits(whole) && digits(frac) && !(whole.is_empty() && frac.is_empty()),
        None => !num.is_empty() && digits(num),
    }
}

fn is_assign(word: &str) -> bool {
    word.split_once('=')
        .is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !k.starts_with(|c: char| c.is_ascii_digit()))
}

/// The word a command starts at, with what opens it dropped: a grouping or a substitution (`(` `{` `!` `$(` a backtick `<(`) and
/// the name of an assignment whose value is one (`x=$(git ..`). `None` for a plain assignment (`x=git` runs nothing).
fn opener(word: &str) -> Option<(&str, bool)> {
    let v = if is_assign(word) { word.split_once('=').map_or("", |x| x.1) } else { word };
    let w = v.trim_start_matches(['(', '{', '!', '$', '`', '<', '>']);
    let opened = w.len() != v.len();
    (opened || !is_assign(word)).then_some((w, opened))
}

/// The body of a word that is one whole substitution (`$(..)`, `<(..)`, `>(..)` or a backtick pair), else the word itself.
fn unwrap_sub(w: &str) -> &str {
    let mut cs = w.chars();
    let inner = match (cs.next(), cs.next()) {
        (Some('`'), _) => w[1..].strip_suffix('`'),
        (Some('$' | '<' | '>'), Some('(')) => w[2..].strip_suffix(')'),
        _ => None,
    };
    inner.unwrap_or(w)
}

/// Appends the items of `more` that `into` does not hold yet.
fn merge(into: &mut Vec<String>, more: Vec<String>) {
    for m in more {
        if !into.contains(&m) {
            into.push(m);
        }
    }
}

type ShellArg = (String, bool, String);

/// Skip global options on word boundaries, consuming an entire argv element for each operand.
fn sub_argv<'a>(argv: &'a [ShellArg], opts: &[String]) -> Option<(&'a str, &'a [ShellArg])> {
    let mut args = argv.iter();
    while let Some((word, ..)) = args.next() {
        if opts.contains(word) {
            args.next();
        } else if !word.is_empty() && !word.starts_with('-') {
            return Some((word.trim_end_matches([')', '`', '}']), args.as_slice()));
        }
    }
    None
}

/// Read the Git configuration supplied with this invocation. Return false when an explicit
/// environment reference is unavailable here (the daemon's own environment is unrelated).
fn git_config_commands(
    argv: &[ShellArg],
    prefix: &[ShellArg],
    offset: usize,
    cfg: &Cfg,
    operands: &mut Vec<usize>,
    nested: &mut Vec<String>,
    hold: &mut Option<String>,
) -> bool {
    let mut readable = true;
    let (sub, action) = sub_argv(argv, &cfg.git_opts_with_arg).map_or(("", ""), |(sub, rest)| (sub, sub_argv(rest, &[]).map_or("", |(a, _)| a)));
    let rest: &[ShellArg] = sub_argv(argv, &cfg.git_opts_with_arg).map_or(&[], |(_, rest)| rest);
    // every setting of this invocation is collected first: a hold may need another one beside it (`fetch.prune` with a refspec setting)
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut command = |key: &str, value: &str| {
        nested.push(value.strip_prefix('!').unwrap_or(value).to_owned());
        pairs.push((key.to_owned(), value.to_owned()));
    };
    let assignments = || prefix.iter().filter_map(|(_, _, raw)| raw.split_once('='));
    for (key, value) in assignments() {
        if key.strip_prefix("GIT_CONFIG_VALUE_").is_some_and(|index| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit())) {
            let index = key.strip_prefix("GIT_CONFIG_VALUE_").unwrap_or_default();
            let name = format!("GIT_CONFIG_KEY_{index}");
            let config_key = assignments().rfind(|(key, _)| *key == name).map_or("", |(_, value)| value);
            command(config_key, value);
        } else if key == "GIT_CONFIG_PARAMETERS" {
            // Git quotes its inherited key=value pairs as shell words.
            if let Some(parameters) = split(value, cfg) {
                for parameter in parameters {
                    if let Tok::Word(_, _, pair, _) = parameter {
                        let (key, value) = pair.split_once('=').unwrap_or((&pair, ""));
                        command(key, value);
                    }
                }
            } else {
                readable = false;
            }
        }
    }
    let mut globals = argv.iter().enumerate();
    while let Some((_, (option, _, raw))) = globals.next() {
        if !option.starts_with('-') {
            break;
        }
        let operand = if cfg.git_opts_with_arg.contains(option) {
            globals.next().map(|(i, (_, _, raw))| {
                operands.push(offset + i);
                (option.as_str(), raw.as_str())
            })
        } else if let Some(pair) = raw.strip_prefix("-c").filter(|p| !p.is_empty()) {
            Some(("-c", pair))
        } else {
            raw.split_once('=')
        };
        if let Some((option, pair)) = operand {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            match option {
                "-c" => command(key, value),
                "--config-env" => {
                    if prefix.iter().all(|(word, ..)| is_assign(word))
                        && let Some((_, v)) = assignments().rfind(|(key, _)| *key == value)
                        && !v.contains(['$', '`'])
                    {
                        command(key, v);
                    } else if !cfg.git_config_env_safe.iter().any(|safe| key.eq_ignore_ascii_case(safe)) {
                        readable = false;
                    }
                }
                _ => {}
            }
        }
    }
    for (key, value) in &pairs {
        if let Some(row) = cfg.git_config_holds.iter().find(|row| row.matches(sub, action, key, value, rest, &pairs)) {
            hold.get_or_insert_with(|| row.rule.clone());
        }
    }
    for (_, _, raw) in argv {
        if let Some((name, value)) = raw.split_once('=')
            // git accepts any unambiguous prefix of a long option, so `--upl=cmd` runs `cmd` like `--upload-pack=cmd`
            && cfg.git_shell_values.iter().any(|k| name == k || name.strip_prefix("--").is_some_and(|n| !n.is_empty() && k.starts_with(name)))
        {
            nested.push(value.to_owned());
        }
    }
    readable
}

/// The first subcommand of command `cmd` (git, gh) that is not in `known`: `cmd` must be at the start of a command (opened, after
/// assignments only, or behind a wrapper), its options in `opts` take the next word, any other option is skipped.
fn unknown_sub(group: &[(String, bool, String)], cmd: &str, known: &[String], opts: &[String], wrappers: &[String]) -> Option<String> {
    let wrapper = |w: &str| wrappers.iter().any(|x| x.eq_ignore_ascii_case(base(w)));
    for j in 0..group.len() {
        // the command spelled in any case runs it on a case-insensitive file system
        let Some((w, opened)) = opener(&group[j].0) else { continue };
        if !base(w).eq_ignore_ascii_case(cmd) {
            continue;
        }
        let at_command = opened || group[..j].iter().all(|(w, ..)| is_assign(w)) || group[..j].iter().any(|(w, ..)| wrapper(w));
        if !at_command {
            continue;
        }
        if let Some((sub, _)) = group.get(j + 1..).and_then(|rest| sub_argv(rest, opts))
            && !known.iter().any(|s| s == sub)
        {
            return Some(sub.to_owned());
        }
    }
    None
}

/// A redirection word (`>out`, `2>&1`, `<in`, `&>out`), not a process substitution (`<(..)`).
/// #1305: whether `cmd` is a program spelled with a system directory of `ro_bin_dirs` (`/usr/bin/grep`, `/bin/ls`): the system's own
/// binary, run as its bare name is, never a script the session wrote (only a path outside those directories is read as one).
fn in_bin_dir(cmd: &str, cfg: &Cfg) -> bool {
    cfg.ro_bin_dirs.iter().any(|d| cmd.strip_prefix(d.as_str()).is_some_and(|b| !b.is_empty() && !b.contains('/')))
}

fn is_redir(word: &str) -> bool {
    let w = word.trim_start_matches(|c: char| c.is_ascii_digit());
    let w = w.strip_prefix('&').filter(|r| r.starts_with('>')).unwrap_or(w);
    (w.starts_with('<') || w.starts_with('>')) && !w[1..].starts_with('(')
}

/// #971: the operator of a redirection word (`2>`, `>>`, `&>`, `>|`, `2>&`) and its target written in the same word (`/dev/null`,
/// `1`), the target empty when it is the next word (`> /dev/null`).
fn redir_split(word: &str) -> (&str, &str) {
    let digits = word.len() - word.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let mut at = digits + usize::from(word[digits..].starts_with("&>"));
    at += word[at..].len() - word[at..].trim_start_matches(['<', '>']).len();
    if word[at..].starts_with(['&', '|']) {
        at += 1;
    }
    word.split_at(at)
}

/// The class of one option of a wrapper (`shell.wrapper_grammar`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OptClass {
    Flag,
    Req,
    Opt,
    Split,
    Amb,
}

/// One row of `shell.wrapper_grammar`: the option grammar of one command that runs another command.
#[derive(Default, Clone, Debug)]
pub struct WrapperRow {
    /// Whether this wrapper changes the inner command's privilege.
    pub privileged: bool,
    /// Letters of the short options without a value.
    pub short_flag: String,
    /// Letters of the short options that take the attached rest or else the next word.
    pub short_req: String,
    /// Letters of the short options that take an attached value only.
    pub short_opt: String,
    /// Letters of the short options whose value is a command line.
    pub short_split: String,
    /// Letters of the short options the grammar is unsure about.
    pub short_amb: String,
    /// Names of the long options without a value.
    pub long_flag: Vec<String>,
    /// Names of the long options that take a value.
    pub long_req: Vec<String>,
    /// Names of the long options that take an attached value only.
    pub long_opt: Vec<String>,
    /// Names of the long options whose value is a command line.
    pub long_split: Vec<String>,
    /// Names of the long options the grammar is unsure about.
    pub long_amb: Vec<String>,
    /// How many plain words come before the command.
    pub positional: usize,
    /// Whether NAME=VAL words may come before the command.
    pub assign: bool,
    /// Whether `-NUM` is one option.
    pub num_opt: bool,
    /// Whether a unique prefix of a long option names it.
    pub abbrev: bool,
    /// The shortest prefix `abbrev` accepts.
    pub abbrev_min: usize,
    /// Split options still read after the operands (one letter = short, any other = long).
    pub post_split: Vec<String>,
    /// Options whose value is a replacement string.
    pub repl: Vec<String>,
    /// Short replacement options for which deny guards retain both the no-value and next-word readings.
    pub repl_optional: String,
    /// The replacement string an option of `repl` declares when its value is empty or missing (xargs: `{}`).
    pub repl_default: String,
    /// What a bare `-` is: empty = no option, `flag` = a flag, `amb` = unsure.
    pub dash_alone: String,
    /// What the plain words before the command must be: empty = anything, `duration` = a number with an optional s, m, h or d
    /// (`timeout 30s`). A word that is not one makes the wrapper unparsable.
    pub operand: String,
}

/// The whole `shell.wrapper_grammar` table plus `shell.wrapper_grammar_max_cands`: built once per config generation by the caller.
#[derive(Default, Clone, Debug)]
pub struct Grammar {
    /// The rows by lower-case wrapper name.
    pub rows: std::collections::BTreeMap<String, WrapperRow>,
    /// The most candidates one parse returns; the next fork past it reports overflow.
    pub max_cands: usize,
    /// The most wrappers one chain may walk through (`sudo env nice ..`); a deeper chain reports overflow.
    pub max_depth: usize,
}

/// One word of the caller's array: its dequoted text and its raw form.
#[derive(Clone, Copy, Debug)]
pub struct Word<'a> {
    /// The word as the program sees it.
    pub text: &'a str,
    /// The word as written.
    pub raw: &'a str,
}

/// One option a candidate read.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WOpt {
    /// `-x` for a short option, `--name` (the full name) for a long one, the word itself for `-NUM`.
    pub name: String,
    /// The index of the word that holds its value, when the value is a separate word.
    pub val_idx: Option<usize>,
    /// Its value when attached to the option word.
    pub attached: Option<String>,
}

/// One reading of a wrapper's words. Every index points into the caller's original word array; `idx` = its length means no command.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Cand {
    /// The index of the wrapped command word.
    pub idx: usize,
    /// The outermost wrapper's name (lower case, basename).
    pub wrapper: String,
    /// Every wrapper walked through, outermost first.
    pub chain: Vec<String>,
    /// The options read.
    pub opts: Vec<WOpt>,
    /// The indexes of the NAME=VAL words.
    pub assigns: Vec<usize>,
    /// The indexes of the plain words before the command.
    pub pos: Vec<usize>,
    /// The values that are command lines.
    pub splits: Vec<String>,
    /// The replacement strings declared.
    pub repls: Vec<String>,
}

/// What [`wrapper_option_end`] found: up to `max_cands` readings, and whether more forks were cut off.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Parsed {
    /// The readings, in fork order (the option read as a flag first, then as one that takes a word).
    pub cands: Vec<Cand>,
    /// Whether a further fork was cut at the cap.
    pub overflow: bool,
}

/// The words being walked (an unsized slice, named so the field reads `&Words`).
type Words<'a> = [Word<'a>];

struct Walk<'a> {
    g: &'a Grammar,
    wrappers: Option<&'a [String]>,
    stop_at_split: bool,
    deny_optional: bool,
    split_append: &'a [String],
    ws: &'a Words<'a>,
    out: Vec<Cand>,
    overflow: bool,
    /// Forks being explored: each is a suspended parent that still has its second reading to run.
    pending: usize,
}

#[derive(Clone)]
struct St {
    i: usize,
    opts_done: bool,
    pos_left: usize,
    name: String,
    acc: Cand,
}

enum Step {
    Done,
    NotOpt,
    Unsure(String),
}

/// What a long-option lookup found.
enum Look<'r> {
    /// The option, by its full name.
    Found(OptClass, &'r str),
    /// Two or more options share the prefix.
    Ambiguous,
    /// No option has that name or prefix.
    Absent,
}

/// Whether the walk goes on in a nested wrapper's state, or the parse stops.
enum Nest {
    Entered,
    Stop,
    No,
}

/// ASCII-only lower case: the script folds the same way (a locale-aware fold would read U+212A as `k`).
fn fold(s: &str) -> String {
    s.to_ascii_lowercase()
}

fn class_of_letter(r: &WrapperRow, c: char) -> Option<OptClass> {
    [
        (&r.short_flag, OptClass::Flag),
        (&r.short_req, OptClass::Req),
        (&r.short_opt, OptClass::Opt),
        (&r.short_split, OptClass::Split),
        (&r.short_amb, OptClass::Amb),
    ]
    .iter()
    .find(|(s, _)| s.contains(c))
    .map(|(_, k)| *k)
}

fn long_names(r: &WrapperRow) -> [(&Vec<String>, OptClass); 5] {
    [(&r.long_flag, OptClass::Flag), (&r.long_req, OptClass::Req), (&r.long_opt, OptClass::Opt), (&r.long_split, OptClass::Split), (&r.long_amb, OptClass::Amb)]
}

/// A long option name: an exact name first, then a unique prefix (`abbrev`, at least `abbrev_min` letters) among `names`.
fn long_lookup<'r>(r: &WrapperRow, names: &[(&'r Vec<String>, OptClass)], name: &str) -> Look<'r> {
    if name.is_empty() {
        return Look::Absent;
    }
    if let Some((n, k)) = names.iter().find_map(|(v, k)| v.iter().find(|x| x.as_str() == name).map(|x| (x.as_str(), *k))) {
        return Look::Found(k, n);
    }
    if !r.abbrev || name.chars().count() < r.abbrev_min {
        return Look::Absent;
    }
    let mut hits: Vec<(OptClass, &str)> = Vec::new();
    for (v, k) in names {
        for x in v.iter().filter(|x| x.starts_with(name)) {
            if !hits.iter().any(|(_, h)| h == &x.as_str()) {
                hits.push((*k, x.as_str()));
            }
        }
    }
    match hits.as_slice() {
        [] => Look::Absent,
        [(k, n)] => Look::Found(*k, n),
        _ => Look::Ambiguous,
    }
}

/// The index of the next word that is not a redirection, from `i` (a bare operator takes the next word with it). A word is a
/// redirection by its raw form: a quoted or escaped `>` is a plain word.
fn skip_redirs(ws: &[Word], mut i: usize) -> usize {
    while let Some(w) = ws.get(i).filter(|w| is_redir(w.raw)) {
        // a bare operator (`> /tmp/x`) takes the next word as its target
        let bare = redir_split(w.raw).1.is_empty();
        i += 1 + usize::from(bare);
    }
    i
}

impl Walk<'_> {
    fn emit(&mut self, st: &St, idx: usize) {
        if self.out.len() >= self.g.max_cands {
            self.overflow = true;
            return;
        }
        let mut c = st.acc.clone();
        c.idx = idx;
        self.out.push(c);
    }

    /// The command word is at `idx`: a wrapper with a row is walked through too, in place (no recursion), up to `max_depth`
    /// wrappers; a deeper chain stops the parse with overflow.
    fn nest(&mut self, st: &mut St, idx: usize) -> Nest {
        if self.stop_at_split && !st.acc.splits.is_empty() {
            return Nest::No;
        }
        let Some(n) = self.ws.get(idx).map(|w| fold(base(w.text))).filter(|n| {
            idx + 1 < self.ws.len() && self.wrappers.map_or_else(|| self.g.rows.contains_key(n), |names| names.iter().any(|name| name.eq_ignore_ascii_case(n)))
        }) else {
            return Nest::No;
        };
        if st.acc.chain.len() >= self.g.max_depth {
            self.overflow = true;
            return Nest::Stop;
        }
        st.acc.chain.push(n.clone());
        st.pos_left = self.g.rows.get(&n).map_or(0, |r| r.positional);
        st.name = n;
        st.i = idx + 1;
        st.opts_done = false;
        Nest::Entered
    }

    /// The value of the option `name` of class `k` ended at word `i` (the rest `rest` of the word attached, else the next word that
    /// is not a redirection); an option the row lists in `repl` also declares its value as a replacement string.
    fn take(&mut self, st: &mut St, row: &WrapperRow, name: String, k: OptClass, rest: Option<&str>, i: usize) {
        let ws = self.ws;
        let key = name.trim_start_matches('-').to_string();
        let rest = rest.filter(|r| !r.is_empty());
        let (mut val_idx, mut attached) = (None, None);
        let mut next = i + 1;
        let mut value: Option<String> = None;
        match (k, rest) {
            (OptClass::Flag, Some(r)) | (OptClass::Opt, Some(r)) | (OptClass::Amb, Some(r)) => {
                attached = Some(r.to_string());
                value = attached.clone();
            }
            (OptClass::Req | OptClass::Split, Some(r)) => {
                attached = Some(r.to_string());
                value = attached.clone();
                if k == OptClass::Split {
                    st.acc.splits.push(r.to_string());
                }
            }
            (OptClass::Req | OptClass::Split, None) => {
                let vi = skip_redirs(ws, i + 1);
                if let Some(w) = ws.get(vi) {
                    val_idx = Some(vi);
                    value = Some(w.text.to_string());
                    if k == OptClass::Split {
                        st.acc.splits.push(w.raw.to_string());
                    }
                    next = vi + 1;
                } else {
                    // a missing value ends the words: no command
                    next = vi.max(i + 2);
                }
            }
            _ => {}
        }
        if row.repl.contains(&key) {
            st.acc.repls.push(value.filter(|v| !v.is_empty()).unwrap_or_else(|| row.repl_default.clone()));
        }
        st.acc.opts.push(WOpt { name, val_idx, attached });
        st.i = next;
    }

    /// Read the option at `st.i`: `Done` (state advanced), `NotOpt`, or `Unsure` (letters before the unsure one are already recorded).
    fn option(&mut self, st: &mut St, row: &WrapperRow) -> Step {
        let ws = self.ws;
        let Some(w) = ws.get(st.i).map(|w| w.text) else { return Step::NotOpt };
        if w == "-" {
            return match row.dash_alone.as_str() {
                "flag" => {
                    st.acc.opts.push(WOpt { name: "-".to_string(), val_idx: None, attached: None });
                    st.i += 1;
                    Step::Done
                }
                "amb" => Step::Unsure("-".to_string()),
                _ => Step::NotOpt,
            };
        }
        if !w.starts_with('-') {
            return Step::NotOpt;
        }
        if let Some(body) = w.strip_prefix("--") {
            let (name, eq) = match body.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (body, None),
            };
            let Look::Found(k, full) = long_lookup(row, &long_names(row), name) else { return Step::Unsure(format!("--{name}")) };
            let opt = format!("--{full}");
            if eq.is_none() && k == OptClass::Amb {
                return Step::Unsure(opt);
            }
            let i = st.i;
            // `--name=v` always attaches the value (an empty one too)
            match eq {
                Some(v) => {
                    st.acc.splits.extend((k == OptClass::Split).then(|| v.to_string()));
                    if row.repl.iter().any(|x| x == full) {
                        st.acc.repls.push(if v.is_empty() { row.repl_default.clone() } else { v.to_string() });
                    }
                    st.acc.opts.push(WOpt { name: opt, val_idx: None, attached: Some(v.to_string()) });
                    st.i = i + 1;
                }
                None => self.take(st, row, opt, k, None, i),
            }
            return Step::Done;
        }
        if row.num_opt && w.len() > 1 && w.get(1..).is_some_and(|d| d.chars().all(|c| c.is_ascii_digit())) {
            st.acc.opts.push(WOpt { name: w.to_string(), val_idx: None, attached: None });
            st.i += 1;
            return Step::Done;
        }
        for (at, c) in w.char_indices().skip(1) {
            let rest = w.get(at + c.len_utf8()..).unwrap_or_default();
            let opt = format!("-{c}");
            let Some(k) = class_of_letter(row, c) else { return Step::Unsure(opt) };
            match k {
                OptClass::Flag => st.acc.opts.push(WOpt { name: opt, val_idx: None, attached: None }),
                OptClass::Amb if rest.is_empty() => return Step::Unsure(opt),
                OptClass::Req | OptClass::Opt if self.deny_optional && row.repl_optional.contains(c) && rest.is_empty() => return Step::Unsure(opt),
                _ => {
                    let i = st.i;
                    self.take(st, row, opt, k, Some(rest), i);
                    return Step::Done;
                }
            }
        }
        st.i += 1;
        Step::Done
    }

    /// The split options still read after an operand (`flock /tmp/l -c cmd`, `--command=cmd`, `--comm cmd`). `true` when the parse
    /// must stop: a long word is an ambiguous prefix of two split options, which is neither absent (the word is the command) nor
    /// one option, so it reports overflow.
    fn post_split(&mut self, st: &mut St, row: &WrapperRow) -> bool {
        let ws = self.ws;
        loop {
            st.i = skip_redirs(ws, st.i);
            let Some(word) = ws.get(st.i) else { return false };
            let w = word.text;
            let one = |s: &&String| s.chars().count() == 1;
            if let Some(body) = w.strip_prefix("--") {
                let (name, eq) = body.split_once('=').map_or((body, None), |(n, v)| (n, Some(v)));
                let longs = row.post_split.iter().filter(|s| !one(s)).cloned().collect::<Vec<_>>();
                let full = match long_lookup(row, &[(&longs, OptClass::Split)], name) {
                    Look::Found(_, full) => full,
                    Look::Absent => return false,
                    Look::Ambiguous => {
                        self.overflow = true;
                        return true;
                    }
                };
                let (opt, i) = (format!("--{full}"), st.i);
                match eq {
                    Some(v) => {
                        st.acc.splits.push(v.to_string());
                        st.acc.opts.push(WOpt { name: opt, val_idx: None, attached: Some(v.to_string()) });
                        st.i += 1;
                    }
                    None => self.take(st, row, opt, OptClass::Split, None, i),
                }
                continue;
            }
            if !w.starts_with('-') || w.len() < 2 {
                return false;
            }
            let shorts: String = row.post_split.iter().filter(one).flat_map(|s| s.chars()).collect();
            let mut found = None;
            for (at, c) in w.char_indices().skip(1) {
                if shorts.contains(c) {
                    found = Some((at, c));
                    break;
                }
                if !row.short_flag.contains(c) {
                    return false;
                }
            }
            let Some((at, c)) = found else { return false };
            let i = st.i;
            for f in w.get(1..at).unwrap_or_default().chars() {
                st.acc.opts.push(WOpt { name: format!("-{f}"), val_idx: None, attached: None });
            }
            self.take(st, row, format!("-{c}"), OptClass::Split, Some(w.get(at + c.len_utf8()..).unwrap_or_default()), i);
        }
    }

    fn walk(&mut self, mut st: St) {
        let g = self.g;
        loop {
            if self.overflow {
                return;
            }
            let row = g.rows.get(&st.name);
            st.i = skip_redirs(self.ws, st.i);
            if self.stop_at_split && !st.acc.splits.is_empty() && self.split_append.iter().any(|name| name.eq_ignore_ascii_case(&st.name)) {
                let at = st.i;
                return self.emit(&st, at);
            }
            if st.i >= self.ws.len() {
                let n = self.ws.len();
                match self.nest(&mut st, n) {
                    Nest::Entered => continue,
                    Nest::Stop => return,
                    Nest::No => return self.emit(&st, n),
                }
            }
            let Some(w) = self.ws.get(st.i).map(|w| w.text) else { return };
            if !st.opts_done {
                if w == "--" {
                    st.opts_done = true;
                    st.i += 1;
                    continue;
                }
                let Some(row) = row else {
                    // a wrapper with no row: a dash word is skipped and takes no value
                    if w.starts_with('-') && w.len() > 1 {
                        st.i += 1;
                        continue;
                    }
                    let at = st.i;
                    match self.nest(&mut st, at) {
                        Nest::Entered => continue,
                        Nest::Stop => return,
                        Nest::No => return self.emit(&st, at),
                    }
                };
                match self.option(&mut st, row) {
                    Step::Done => continue,
                    Step::Unsure(name) => {
                        let i = st.i;
                        // the pending forks are bounded before this one descends: the readings already out plus the suspended
                        // parents plus this one must fit the cap, else the parse reports overflow
                        if self.out.len() + self.pending + 1 > g.max_cands {
                            self.overflow = true;
                            return;
                        }
                        // (A) a flag: parse on from the next word; (B) it takes one word (the next that is not a redirection): parse on after it
                        let mut a = st.clone();
                        if self.wrappers.is_some() {
                            self.take(&mut a, row, name.clone(), OptClass::Flag, None, i);
                        } else {
                            // Preserve the original generic interface's unsure-option metadata.
                            a.acc.opts.push(WOpt { name: name.clone(), val_idx: None, attached: None });
                            a.i = i + 1;
                        }
                        let vi = skip_redirs(self.ws, i + 1);
                        self.pending += 1;
                        self.walk(a);
                        self.pending -= 1;
                        if vi < self.ws.len() {
                            if self.wrappers.is_some() {
                                self.take(&mut st, row, name, OptClass::Req, None, i);
                            } else {
                                st.acc.opts.push(WOpt { name, val_idx: Some(vi), attached: None });
                                st.i = vi + 1;
                            }
                            continue;
                        }
                        return;
                    }
                    Step::NotOpt => {}
                }
            }
            let Some(row) = row else {
                let at = st.i;
                match self.nest(&mut st, at) {
                    Nest::Entered => continue,
                    Nest::Stop => return,
                    Nest::No => return self.emit(&st, at),
                }
            };
            st.opts_done = true;
            if row.assign && is_assign(w) {
                st.acc.assigns.push(st.i);
                st.i += 1;
                if self.post_split(&mut st, row) {
                    return;
                }
                continue;
            }
            if st.pos_left > 0 {
                st.pos_left -= 1;
                st.acc.pos.push(st.i);
                st.i += 1;
                if self.post_split(&mut st, row) {
                    return;
                }
                continue;
            }
            let at = st.i;
            match self.nest(&mut st, at) {
                Nest::Entered => continue,
                Nest::Stop => return,
                Nest::No => return self.emit(&st, at),
            }
        }
    }
}

/// The wrapper-option parser (`shell.wrapper_grammar`): `i` is the index of a wrapper word in `ws`; the options, NAME=VAL words and
/// plain words after it are read by its row and the command word is found, through nested wrappers that have a row (up to
/// `max_depth`; deeper reports overflow). An option the
/// grammar is unsure about (an `amb` option with nothing attached, an unlisted letter, an ambiguous prefix) forks the parse: it is
/// read as a flag, then as an option that takes the next word; at most `max_cands` readings come back, a fork that cannot fit the cap
/// is not explored, and a further fork sets `overflow`. A wrapper with no row yields one reading that skips dash words. No wrapper
/// words after `i` yields no reading. Redirections (by their raw form) are skipped (a bare operator takes the next word with it).
/// Indexes point into `ws`.
pub fn wrapper_option_end(ws: &[Word], i: usize, g: &Grammar) -> Parsed {
    wrapper_option_end_in(ws, i, g, None, false, &[])
}

/// The shared parser restricted to the caller's wrapper names, including wrappers with no grammar row.
/// None uses the grammar's row names, as [`wrapper_option_end`] does. With `stop_at_split`, a split leaves its trailing argv
/// unread; wrappers in `split_append` stop immediately after their split option, before any further option or operand.
pub fn wrapper_option_end_in(ws: &[Word], i: usize, g: &Grammar, wrappers: Option<&[String]>, stop_at_split: bool, split_append: &[String]) -> Parsed {
    wrapper_option_end_with(ws, i, g, wrappers, stop_at_split, split_append, false)
}

/// Deny scanners may request both readings of a configured bare replacement option.
pub fn wrapper_option_end_with(
    ws: &[Word],
    i: usize,
    g: &Grammar,
    wrappers: Option<&[String]>,
    stop_at_split: bool,
    split_append: &[String],
    deny_optional: bool,
) -> Parsed {
    let Some(first) = ws.get(i) else { return Parsed::default() };
    if i + 1 >= ws.len() {
        return Parsed::default();
    }
    let name = fold(base(first.text));
    let pos_left = g.rows.get(&name).map_or(0, |r| r.positional);
    let acc = Cand { wrapper: name.clone(), chain: vec![name.clone()], ..Cand::default() };
    let mut w = Walk { g, wrappers, stop_at_split, deny_optional, split_append, ws, out: Vec::new(), overflow: false, pending: 0 };
    w.walk(St { i: i + 1, opts_done: false, pos_left, name, acc });
    Parsed { cands: w.out, overflow: w.overflow }
}

/// The word a simple command runs (assignments, redirections, wrappers and their options skipped), with the words after it.
/// `None` when it is dynamic (`$x`, which the dynamic-command rule holds) or the group runs nothing. A wrapper's option that takes
/// a value (`sudo -u bob`, `env -u X`, `timeout -s KILL`; `opts`) skips that value too, counted in `skips` (#928).
fn legacy_command_at<'a>(
    group: &'a [(String, bool, String)],
    wrappers: &[String],
    opts: &[(String, Vec<String>)],
    split_opts: &[(String, Vec<String>)],
    skips: &mut usize,
    splits: &mut Vec<String>,
) -> Option<(&'a str, usize)> {
    let wrapper = |w: &str| wrappers.iter().any(|x| x.eq_ignore_ascii_case(base(w)));
    let mut wrapped = false;
    let (mut cur, mut skip_value, mut split_value) = (String::new(), false, false);
    let is_split = |cur: &str, o: &str| split_opts.iter().any(|(k, os)| k == cur && os.iter().any(|x| x == o));
    for (i, (word, _, raw)) in group.iter().enumerate() {
        if skip_value {
            skip_value = false;
            *skips += 1;
            // the value of a split option is a command line: read it again as one
            if std::mem::take(&mut split_value) {
                splits.push(raw.clone());
            }
            continue;
        }
        if word.starts_with('$') && !word.starts_with("$(") {
            return None;
        }
        if is_redir(word) {
            continue;
        }
        let Some((w, _)) = opener(word) else { continue };
        let w = w.trim_end_matches([')', '`', '}']);
        if w.is_empty() {
            continue;
        }
        if wrapper(w) {
            wrapped = true;
            cur = base(w).to_ascii_lowercase();
            continue;
        }
        // an option that takes its value as the next word (`sudo -u bob`): that word is no command
        if wrapped && opts.iter().any(|(k, os)| *k == cur && os.iter().any(|o| o == w)) {
            skip_value = true;
            split_value = is_split(&cur, w);
            continue;
        }
        // the same option with its value attached (`--split-string=./x.sh`, `-S./x.sh`)
        if wrapped && w.starts_with('-') {
            let attached = split_opts.iter().filter(|(k, _)| *k == cur).flat_map(|(_, os)| os.iter()).find_map(|o| {
                let long = o.starts_with("--");
                let rest = if long { w.strip_prefix(o.as_str()).and_then(|r| r.strip_prefix('=')) } else { w.strip_prefix(o.as_str()) };
                rest.filter(|r| !r.is_empty())
            });
            if let Some(v) = attached {
                splits.push(v.to_string());
                continue;
            }
        }
        // a wrapper's option and its value (`timeout 30s`, `nice -n 10`), an assignment (`env A=1`)
        if wrapped && (w.starts_with('-') || w.starts_with(|c: char| c.is_ascii_digit()) || is_assign(w)) {
            continue;
        }
        return Some((w, i));
    }
    None
}

/// Commands behind the site's wrapper names. Shared rows are restricted to that site's names.
fn command_at<'a>(group: &'a [(String, bool, String)], cfg: &Cfg, more: &mut Found) -> Vec<(&'a str, usize)> {
    let Some(grammar) = &cfg.wrapper_grammar else {
        let mut splits = Vec::new();
        let command = legacy_command_at(group, &cfg.cmd_wrappers, &cfg.wrapper_opts, &cfg.wrapper_split_opts, &mut more.opt_skips, &mut splits);
        more.wrapper_splits.extend(splits.iter().cloned());
        more.shell_code.extend(splits);
        return command.into_iter().collect();
    };
    let mut skip_target = false;
    let first = group.iter().enumerate().find_map(|(i, (word, _, _))| {
        if std::mem::take(&mut skip_target) {
            return None;
        }
        if is_redir(word) {
            skip_target = redir_split(word).1.is_empty();
            return None;
        }
        let (word, _) = opener(word)?;
        let word = word.trim_end_matches([')', '`', '}']);
        (!word.is_empty() && !is_assign(word) && !cfg.cmd_keyword_prefixes.iter().any(|keyword| keyword == word)).then_some((word, i))
    });
    let Some((word, i)) = first else { return Vec::new() };
    if !cfg.cmd_wrappers.iter().any(|w| w.eq_ignore_ascii_case(base(word))) {
        more.command_reads.push(group.iter().skip(i).map(|(w, ..)| w.as_str()).collect::<Vec<_>>().join(" "));
        return (!word.starts_with('$') || word.starts_with("$(")).then_some((word, i)).into_iter().collect();
    }
    let words: Vec<Word> = group.iter().map(|(word, _, raw)| Word { text: word, raw }).collect();
    let parsed = wrapper_option_end_with(&words, i, grammar, Some(&cfg.cmd_wrappers), true, &cfg.wrapper_split_append, true);
    more.wrapper_unsure |= parsed.overflow || parsed.cands.is_empty();
    more.wrapper_forks += parsed.cands.len().saturating_sub(1);
    let multi = parsed.cands.len() > 1;
    let mut commands = Vec::new();
    for cand in parsed.cands {
        let privileged = cand.chain.iter().any(|name| grammar.rows.get(name).is_some_and(|row| row.privileged));
        more.opt_skips += cand.opts.iter().filter(|o| o.val_idx.is_some()).count();
        // #969: a plain word the row types (`timeout banana ..`) that is not of that type is no well-formed wrapper
        let mut taken = 0;
        for name in &cand.chain {
            let Some(row) = grammar.rows.get(name) else { continue };
            for at in cand.pos.iter().skip(taken).take(row.positional) {
                // a `$`-word (`timeout "$T" ..`) is a value only the shell knows: unknown type, not unsure (0.3.31 dropped the dynamic-command hold)
                if row.operand == "duration" && !group.get(*at).is_some_and(|(w, ..)| is_duration(w) || w.starts_with('$')) {
                    more.wrapper_unsure = true;
                }
            }
            taken += row.positional;
        }
        if cand.idx >= group.len() && cand.splits.is_empty() {
            more.wrapper_unsure = true;
        }
        if !cand.splits.is_empty() {
            let tail = if cand.chain.last().is_some_and(|name| cfg.wrapper_split_append.iter().any(|append| append.eq_ignore_ascii_case(name))) {
                group.iter().skip(cand.idx).map(|(_, _, raw)| format!("'{}'", raw.replace('\'', "'\\''"))).collect::<Vec<_>>().join(" ")
            } else {
                String::new()
            };
            let codes = cand.splits.into_iter().map(|code| if tail.is_empty() { code } else { format!("{code} {tail}") }).collect::<Vec<_>>();
            // Joining trailing argv does not create another reading; inner privilege checks survive normalisation below.
            if privileged || multi {
                more.wrapper_split_amb.extend(codes.iter().cloned());
            }
            more.wrapper_splits.extend(codes);
            continue;
        }
        let Some((word, _, _)) = group.get(cand.idx) else { continue };
        if word.starts_with('$') && !word.starts_with("$(") {
            more.wrapper_unsure = true;
            continue;
        }
        let Some((word, _)) = opener(word) else { continue };
        let word = word.trim_end_matches([')', '`', '}']);
        let read = group.iter().skip(cand.idx).map(|(w, ..)| w.as_str()).collect::<Vec<_>>().join(" ");
        more.command_reads.push(read.clone());
        // #969: a wrapper that parses to ONE candidate runs exactly that command, which takes the verdict it would get on its own;
        // privileged wrappers and real ambiguity require each reading to pass as a plain read
        if privileged || multi {
            more.wrapper_reads.push(read);
        }
        if !commands.contains(&(word, cand.idx)) {
            commands.push((word, cand.idx));
        }
    }
    commands
}

/// A plain command name: what an alias or a function is called (no path, no expansion, no punctuation a shell reads).
fn plain_name(w: &str) -> bool {
    w.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && w.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-'))
        && !w.chars().all(|c| c.is_ascii_digit())
}

/// Whether `name` resolves to an executable file in a directory of `path` (a PATH value): a real binary is no alias or function.
pub fn on_path(name: &str, path: Option<&std::ffi::OsStr>) -> bool {
    let Some(path) = path else { return false };
    std::env::split_paths(path).any(|dir| {
        let p = dir.join(name);
        std::fs::metadata(&p).is_ok_and(|m| {
            #[cfg(unix)]
            let exec = std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0;
            #[cfg(not(unix))]
            let exec = true;
            m.is_file() && exec
        })
    })
}

/// #928: whether `name` is an executable in a project-local tool directory (`local_dirs`: `.venv/bin`, `node_modules/.bin`,
/// `target/debug`) of one of `dirs` (the cwd and each directory the command changes to) or of their parents up to the repo root (the
/// nearest parent that holds `marker`), with the real path inside that root: a symlink that leaves the repo, or a directory outside
/// any repo, is no known tool. Its real path, so the caller reads it as a script run by path is (#929 review: a planted tool is read).
pub fn local_tool(name: &str, dirs: &[std::path::PathBuf], local_dirs: &[String], marker: &str) -> Option<std::path::PathBuf> {
    if local_dirs.is_empty() || marker.is_empty() || !plain_name(name) {
        return None;
    }
    dirs.iter().filter_map(|d| std::fs::canonicalize(d).ok()).find_map(|d| {
        let root = d.ancestors().find(|a| a.join(marker).exists()).map(std::path::Path::to_path_buf)?;
        d.ancestors().take_while(|a| a.starts_with(&root)).find_map(|a| {
            local_dirs.iter().find_map(|l| {
                std::fs::canonicalize(a.join(l).join(name)).ok().filter(|p| {
                    p.starts_with(&root)
                        && std::fs::metadata(p).is_ok_and(|m| {
                            #[cfg(unix)]
                            let exec = std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0;
                            #[cfg(not(unix))]
                            let exec = true;
                            m.is_file() && exec
                        })
                })
            })
        })
    })
}

/// What reading a script a command runs by path gave.
#[derive(Debug, PartialEq)]
pub enum Script {
    /// Its text (at most the read cap, no NUL byte).
    Text(String),
    /// The text of a script over the read cap but within the scan cap (no NUL byte): matched as written, not read the shell's way.
    Large(String),
    /// There is a file but it was not read: larger than the scan cap, binary, or unreadable.
    Unread,
    /// Nothing to read: reading is off (`cap` 0), the path is no file.
    Skip,
}

/// `path` with a leading `~` (alone or before a `/`) spelled as `home`, the way the shell expands it.
fn tilde(path: &str, home: Option<&std::ffi::OsStr>) -> std::path::PathBuf {
    match (path.strip_prefix('~'), home) {
        (Some(rest), Some(h)) if rest.is_empty() || rest.starts_with('/') => std::path::Path::new(h).join(rest.trim_start_matches('/')),
        _ => std::path::PathBuf::from(path),
    }
}

/// The directories a relative script path is read from: `cwd` (the process's own when `None`), then each directory the command
/// changes to (`cds`, in order, each from the one before; a leading `~` is `home`).
pub fn dirs(cwd: Option<&str>, cds: &[String], home: Option<&std::ffi::OsStr>) -> Vec<std::path::PathBuf> {
    let mut at = cwd.map(std::path::PathBuf::from).unwrap_or_default();
    let mut out = vec![at.clone()];
    for d in cds {
        at = at.join(tilde(d, home)); // an absolute directory replaces the one before
        out.push(at.clone());
    }
    out
}

/// The file a script path names: a leading `~` is `home`; a relative path is found from the last of `dirs` that holds it (the directory the
/// command changed to last before the one it started in). `None` when it is no regular file.
pub fn script_file(path: &str, dirs: &[std::path::PathBuf], home: Option<&std::ffi::OsStr>) -> Option<(std::path::PathBuf, std::fs::Metadata)> {
    let p = tilde(path, home);
    let found = if p.is_absolute() || dirs.is_empty() {
        std::fs::metadata(&p).ok().map(|m| (p.clone(), m))
    } else {
        dirs.iter().rev().map(|d| d.join(&p)).find_map(|f| std::fs::metadata(&f).ok().filter(|m| m.is_file()).map(|m| (f, m)))
    };
    found.filter(|(_, m)| m.is_file())
}

/// T-1207: whether the script `path` names is one nobody could look at: a relative path that was not found (`found` `None`) or was found
/// only below a relative directory, which is this process's own and not the call's. A word that is no file name (`python3 -m pytest`: no
/// `/` and no `.`), one the shell expands first, and an absolute path are none.
pub fn unresolved(path: &str, found: Option<&std::path::Path>, home: Option<&std::ffi::OsStr>) -> bool {
    path.contains(['/', '.']) && !path.contains(['$', '`']) && !found.map_or_else(|| tilde(path, home), std::path::Path::to_path_buf).is_absolute()
}

/// Reads the script at `path` (see [`script_file`]) when it is at most
/// `cap` bytes (0 = never read), or as written when it is at most `scan` bytes.
pub fn read_script(path: &str, dirs: &[std::path::PathBuf], home: Option<&std::ffi::OsStr>, cap: usize, scan: usize) -> Script {
    use std::io::Read;
    if cap == 0 {
        return Script::Skip;
    }
    let Some((full, meta)) = script_file(path, dirs, home) else { return Script::Skip };
    let limit = cap.max(scan);
    if usize::try_from(meta.len()).map_or(true, |n| n > limit) {
        return Script::Unread;
    }
    let mut bytes = Vec::new();
    match std::fs::File::open(&full).and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes)) {
        Ok(n) if n <= cap && !bytes.contains(&0) => Script::Text(String::from_utf8_lossy(&bytes).into_owned()),
        Ok(n) if n <= limit && !bytes.contains(&0) => Script::Large(String::from_utf8_lossy(&bytes).into_owned()),
        _ => Script::Unread,
    }
}

/// #928: the bytes of the script `path` names (see [`script_file`]) when it is at most `max` bytes, with its repo-relative path
/// (the real path below the nearest parent that holds `marker`, `/`-separated): what the trusted-scripts list is matched against.
/// `None` for a file that is no regular file, too big, unreadable, outside any repo or whose real path is not valid UTF-8.
pub fn script_identity(path: &str, dirs: &[std::path::PathBuf], home: Option<&std::ffi::OsStr>, max: usize, marker: &str) -> Option<(String, Vec<u8>)> {
    use std::io::Read;
    if max == 0 || marker.is_empty() {
        return None;
    }
    let (full, meta) = script_file(path, dirs, home)?;
    if usize::try_from(meta.len()).map_or(true, |n| n > max) {
        return None;
    }
    let real = std::fs::canonicalize(full).ok()?;
    let root = real.ancestors().skip(1).find(|a| a.join(marker).exists())?;
    let rel = real.strip_prefix(root).ok()?.to_str()?.replace(std::path::MAIN_SEPARATOR, "/");
    let mut bytes = Vec::new();
    std::fs::File::open(&real).and_then(|f| f.take(max as u64 + 1).read_to_end(&mut bytes)).ok()?;
    (bytes.len() <= max).then_some((rel, bytes))
}

/// #928: whether `text` matches the path glob `pat`: `*` is any run of characters but `/`, `**` any run (slashes too), `?` one
/// character but `/`; everything else is itself.
pub fn glob_match(pat: &str, text: &str) -> bool {
    fn go(p: &[u8], t: &[u8]) -> bool {
        match p.split_first() {
            None => t.is_empty(),
            Some((b'*', rest)) if rest.first() == Some(&b'*') => {
                let rest = &rest[1..];
                (0..=t.len()).any(|i| go(rest, &t[i..]))
            }
            Some((b'*', rest)) => (0..=t.len()).take_while(|&i| i == 0 || t[i - 1] != b'/').any(|i| go(rest, &t[i..])),
            Some((b'?', rest)) => t.first().is_some_and(|&c| c != b'/') && go(rest, &t[1..]),
            Some((c, rest)) => t.first() == Some(c) && go(rest, &t[1..]),
        }
    }
    go(pat.as_bytes(), text.as_bytes())
}

/// Reads `cmd` the way the shell does. `None` when a quote is left open: the caller then matches the raw text only.
pub fn normalise(cmd: &str, cfg: &Cfg) -> Option<Normalised> {
    let (mut n, mut nested) = once(cmd, cfg, 0)?;
    if cfg.wrapper_grammar.as_ref().is_some_and(|g| n.wrapper_forks > 0 && n.wrapper_forks >= g.max_cands) {
        n.wrapper_unsure = true;
        return Some(n);
    }
    // a word with a space in it can be a string a nested shell runs (sh -c '..', eval "...", env -S '..', git -c core.pager='..',
    // "$(..)"): it is read as a command too, `passes` levels deep
    for _ in 0..cfg.passes {
        let mut next = Vec::new();
        for w in nested.drain(..) {
            // a substitution's body is the command (`"$(git pf)"`)
            let body = unwrap_sub(&w);
            let Some((m, more)) = once(body, cfg, 1) else { continue };
            n.git_hold = n.git_hold.or(m.git_hold);
            if n.git_unknown.is_none() {
                n.git_unknown = m.git_unknown;
            }
            if n.gh_unknown.is_none() {
                n.gh_unknown = m.gh_unknown;
            }
            n.cds.extend(m.cds);
            n.opt_skips += m.opt_skips;
            merge(&mut n.scripts, m.scripts); // unknown_cmds: the top level only (a quoted word that holds a space is text more often than a command)
            n.extra.push(m.text);
            n.extra.extend(m.extra);
            next.extend(more);
        }
        if next.is_empty() {
            break;
        }
        nested = next;
    }
    // #969: the commands of a shell's code (`bash -c '..'`, `eval ..`) are the call's own, `passes` levels deep
    let mut codes = std::mem::take(&mut n.shell_code);
    for _ in 0..cfg.passes {
        let mut next = Vec::new();
        for c in codes.drain(..) {
            if let Some((m, _)) = once(unwrap_sub(&c), cfg, 1) {
                n.git_hold = n.git_hold.or(m.git_hold);
                n.wrapper_unsure |= m.wrapper_unsure;
                n.wrapper_reads.extend(m.wrapper_reads);
                n.wrapper_splits.extend(m.wrapper_splits);
                n.wrapper_split_amb.extend(m.wrapper_split_amb);
                n.wrapper_forks += m.wrapper_forks;
                if cfg.wrapper_grammar.as_ref().is_some_and(|g| n.wrapper_forks > 0 && n.wrapper_forks >= g.max_cands) {
                    n.wrapper_unsure = true;
                    return Some(n);
                }
                merge(&mut n.cmds, m.cmds);
                next.extend(m.shell_code);
            }
        }
        if next.is_empty() {
            break;
        }
        codes = next;
    }
    let mut codes = std::mem::take(&mut n.wrapper_splits);
    let depth = cfg.wrapper_grammar.as_ref().map_or(cfg.passes, |g| g.max_depth);
    for _ in 0..depth {
        let mut next = Vec::new();
        for code in codes.drain(..) {
            match once(&code, cfg, 1) {
                Some((m, _)) => {
                    n.git_hold = n.git_hold.or(m.git_hold);
                    n.wrapper_unsure |= m.wrapper_unsure;
                    n.wrapper_reads.extend(m.wrapper_reads);
                    n.wrapper_forks += m.wrapper_forks;
                    // #969: only a split that is ambiguous (its own parse forked, or the wrapper that made it) or runs several commands
                    // (`env -S 'x.sh; touch y'`) must pass its commands as plain reads; one clean reading takes the verdict of the command it wraps, as the bare form does
                    let ambiguous = n.wrapper_split_amb.contains(&code) || m.wrapper_forks > 0 || m.command_reads.len() > 1;
                    if m.command_reads.is_empty() && m.wrapper_splits.is_empty() {
                        n.wrapper_reads.push(m.text);
                    } else if ambiguous {
                        n.wrapper_reads.extend(m.command_reads.into_iter().filter(|command| !m.script_reads.contains(command)));
                    }
                    if ambiguous {
                        n.wrapper_split_amb.extend(m.wrapper_splits.iter().cloned());
                    } else {
                        n.wrapper_split_amb.extend(m.wrapper_split_amb);
                    }
                    merge(&mut n.wrapper_scripts, m.scripts.clone());
                    merge(&mut n.scripts, m.scripts);
                    if cfg.wrapper_grammar.as_ref().is_some_and(|g| n.wrapper_forks > 0 && n.wrapper_forks >= g.max_cands) {
                        n.wrapper_unsure = true;
                        return Some(n);
                    }
                    merge(&mut n.cmds, m.cmds);
                    next.extend(m.wrapper_splits);
                }
                None => n.wrapper_unsure = true,
            }
        }
        codes = next;
        if codes.is_empty() {
            break;
        }
    }
    n.wrapper_unsure |= !codes.is_empty() || cfg.wrapper_grammar.as_ref().is_some_and(|g| n.wrapper_forks > 0 && n.wrapper_forks >= g.max_cands);
    Some(n)
}

/// What one reading of a command found besides its text (see the fields of [`Normalised`]).
#[derive(Default)]
struct Found {
    shell_heredoc: bool,
    git_hold: Option<String>,
    cmds: Vec<String>,
    shell_code: Vec<String>,
    gh_unknown: Option<String>,
    unknown_cmds: Vec<String>,
    scripts: Vec<String>,
    cds: Vec<String>,
    opt_skips: usize,
    wrapper_unsure: bool,
    wrapper_reads: Vec<String>,
    wrapper_splits: Vec<String>,
    wrapper_split_amb: Vec<String>,
    command_reads: Vec<String>,
    wrapper_forks: usize,
    script_reads: Vec<String>,
}

/// One reading of `cmd`, and its words that hold a space (read again by [`normalise`]).
fn once(cmd: &str, cfg: &Cfg, depth: usize) -> Option<(Normalised, Vec<String>)> {
    let toks = split(cmd, cfg)?;
    let (mut text, mut stripped, mut git_unknown, mut extra) = (String::new(), false, None, Vec::new());
    let mut found = Found::default();
    let mut nested: Vec<String> = Vec::new();
    let mut group: Vec<(String, bool, String)> = Vec::new();
    let emit = |group: &mut Vec<(String, bool, String)>,
                text: &mut String,
                stripped: &mut bool,
                git_unknown: &mut Option<String>,
                nested: &mut Vec<String>,
                more: &mut Found| {
        if group.is_empty() {
            return;
        }
        more.shell_heredoc = false;
        let mut git_global_operands = Vec::new();
        // gh <pr|issue|release> ...: the value words of the text options are data
        if !cfg.text_verb.is_empty()
            && let Some(v) = group.iter().position(|(w, ..)| base(w) == cfg.text_verb)
        {
            let sub = group[v + 1..].iter().map(|(w, ..)| w.as_str()).find(|w| cfg.text_subs.iter().any(|s| s == w) || *w == "api");
            if sub.is_some_and(|s| s != "api") {
                let mut k = v + 1;
                while k < group.len() {
                    let w = group[k].0.clone();
                    if cfg.text_opts.contains(&w) {
                        if let Some(val) = group.get_mut(k + 1)
                            && !val.1
                            && !val.0.is_empty()
                        {
                            val.0.clear();
                            *stripped = true;
                        }
                        k += 2;
                        continue;
                    }
                    if let Some(o) = cfg.text_opts.iter().find(|o| o.starts_with("--") && w.starts_with(&format!("{o}=")))
                        && !group[k].1
                        && w.len() > o.len() + 1
                    {
                        group[k].0 = format!("{o}=");
                        *stripped = true;
                    }
                    k += 1;
                }
            }
        }
        if git_unknown.is_none() && !cfg.git_rule.is_empty() {
            *git_unknown = unknown_sub(group, "git", &cfg.git_known, &cfg.git_opts_with_arg, &cfg.git_wrappers);
        }
        if more.gh_unknown.is_none() && !cfg.gh_rule.is_empty() {
            more.gh_unknown = unknown_sub(group, "gh", &cfg.gh_known, &cfg.gh_opts_with_arg, &cfg.git_wrappers);
        }
        // the commands of the group: the first, and one after each marker word (`find . -exec cmd {} ;`)
        let starts = std::iter::once(0).chain(group.iter().enumerate().filter(|(_, (w, ..))| cfg.cmd_markers.iter().any(|m| m == w)).map(|(i, _)| i + 1));
        for seg in starts.map(|s| &group[s..]) {
            let commands = command_at(seg, cfg, more);
            for (cmd, at) in commands {
                let (_, rest) = seg.split_at(at + 1);
                let git_at = if base(cmd).eq_ignore_ascii_case("git") {
                    Some(at)
                } else if cfg.git_remote_shells.iter().any(|name| name == base(cmd)) {
                    rest.iter().position(|(w, ..)| base(w).eq_ignore_ascii_case("git")).map(|i| at + 1 + i)
                } else {
                    None
                };
                // `git_at` indexes a word of `seg` (the command or a word after it), so the split succeeds and `upto_git`
                // ends on that word: `prefix` is everything before git, `argv` everything after it
                if let Some(git_at) = git_at
                    && let Some((upto_git, argv)) = seg.split_at_checked(git_at + 1)
                    && let Some((_, prefix)) = upto_git.split_last()
                {
                    if more.git_hold.is_none()
                        && let Some((sub, args)) = sub_argv(argv, &cfg.git_opts_with_arg)
                    {
                        more.git_hold = cfg.git_holds.iter().find(|row| row.sub == sub && row.matches(args)).map(|row| row.rule.clone());
                    }
                    let readable = git_config_commands(argv, prefix, group.len() - argv.len(), cfg, &mut git_global_operands, nested, &mut more.git_hold);
                    if !readable && !cfg.git_unreadable.is_empty() {
                        more.git_hold.get_or_insert_with(|| cfg.git_unreadable.clone());
                    }
                }
                more.shell_heredoc |= cfg.ro_shells.iter().any(|s| s == base(cmd)) && rest.iter().any(|(w, ..)| w.starts_with("<<"));
                merge(&mut more.cmds, vec![cmd.to_string()]);
                // a command name no list knows: what a shell alias or function defined earlier in the session is called
                if !cfg.unknown_known.is_empty() && plain_name(cmd) && !cfg.unknown_known.iter().any(|k| k == cmd) {
                    merge(&mut more.unknown_cmds, vec![cmd.to_string()]);
                }
                // the directory the later commands run in
                if cfg.cd_cmds.iter().any(|c| c == cmd) {
                    let to = rest.iter().map(|(w, ..)| w.as_str()).find(|w| !w.is_empty() && !w.starts_with('-') && !is_redir(w));
                    if let Some(d) = to.filter(|d| !d.contains(['$', '`'])) {
                        more.cds.push(d.to_string());
                    }
                }
                // a script run by path: the first non-option word after an interpreter (one named by its path too: /bin/sh x), or the
                // command word itself
                // #969: the code a shell runs is a command line of the call's own (its commands count for engine-unlisted)
                if cfg.ro_shells.iter().any(|sh| sh == base(cmd)) {
                    let code = if cfg.script_inline_flags.is_empty() || base(cmd) == "eval" {
                        Some(rest.iter().map(|(_, _, r)| r.as_str()).collect::<Vec<_>>().join(" "))
                    } else {
                        rest.iter().position(|(w, ..)| cfg.script_inline_flags.iter().any(|f| f == w)).and_then(|f| rest.get(f + 1)).map(|(_, _, r)| r.clone())
                    };
                    if let Some(c) = code.filter(|c| !c.trim().is_empty()) {
                        more.shell_code.push(c);
                    }
                }
                // `eval` read as a wrapper (its next word taken for the command): its words are the code it runs
                if let Some(k) = seg.iter().take(at).position(|(w, ..)| base(w) == "eval" && cfg.ro_shells.iter().any(|sh| sh == "eval")) {
                    let c = seg.iter().skip(k + 1).map(|(_, _, r)| r.as_str()).collect::<Vec<_>>().join(" ");
                    if !c.trim().is_empty() {
                        more.shell_code.push(c);
                    }
                }
                if cfg.script_interps.iter().any(|i| i == base(cmd)) {
                    let flag = rest.iter().position(|(w, ..)| cfg.script_inline_flags.iter().any(|f| f == w));
                    let inline = flag.is_some();
                    // the code of a one-liner is read as a command too (a word with no space is not re-read otherwise: `sh -c ./d.sh`)
                    if let Some((_, _, code)) = flag.and_then(|f| rest.get(f + 1)) {
                        // one that holds a space or a separator is re-read below with every such word already
                        if !code.is_empty() && !code.contains(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|')) {
                            nested.push(code.clone());
                        }
                    }
                    let script = rest.iter().map(|(w, ..)| w.as_str()).find(|w| !w.is_empty() && !w.starts_with('-') && !is_assign(w) && !is_redir(w));
                    if let (false, Some(sc)) = (inline, script) {
                        merge(&mut more.scripts, vec![sc.to_string()]);
                        more.script_reads.push(seg.iter().skip(at).map(|(w, ..)| w.as_str()).collect::<Vec<_>>().join(" "));
                    }
                } else if cmd.contains('/') && !cmd.ends_with('/') && !in_bin_dir(cmd, cfg) {
                    merge(&mut more.scripts, vec![cmd.to_string()]);
                    more.script_reads.push(seg.iter().skip(at).map(|(w, ..)| w.as_str()).collect::<Vec<_>>().join(" "));
                }
            }
        }
        for (i, (w, live, r)) in group.iter().enumerate() {
            if w.is_empty() {
                continue;
            }
            // Only a live whole substitution is executed code. A single-quoted mention remains data.
            let body = unwrap_sub(r);
            if *live && body != r {
                more.shell_code.push(body.to_string());
            }
            // A substitution can also be embedded inside a parameter expansion or array subscript.
            if r.contains("$(") && body == r {
                let chars: Vec<char> = r.chars().collect();
                let mut at = 0;
                while at + 1 < chars.len() {
                    if chars.get(at..).is_some_and(|rest| rest.starts_with(&['$', '(']))
                        && let Some(end) = sub_end(&chars, at)
                    {
                        // sub_end returns the index just past the closing ')': the body sits between "$(" and ')'
                        if let Some(body) = chars.get(at + 2..end - 1) {
                            nested.push(body.iter().collect());
                        }
                        at = end;
                    } else {
                        at += 1;
                    }
                }
            }
            // what a nested shell would read: the value as passed on, its quoted newlines and separators intact
            if (*live || !git_global_operands.contains(&i)) && r.contains(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|')) {
                nested.push(r.clone());
            }
            if !text.is_empty() && !text.ends_with(['\n', ' ']) {
                text.push(' ');
            }
            text.push_str(w);
        }
        group.clear();
    };
    for t in toks {
        match t {
            Tok::Word(w, live, r, _) => group.push((w, live, r)),
            Tok::Body(b, runs) => {
                emit(&mut group, &mut text, &mut stripped, &mut git_unknown, &mut nested, &mut found);
                // A shell reads even a quoted heredoc as a script. Other recipients receive data.
                if found.shell_heredoc {
                    nested.push(b.clone());
                }
                // the body is data (matched as written); what it substitutes runs, so that is read as a command, once as written
                // and once with its quotes and comment marks blanked (they are literal in a body, so they hide nothing there)
                if runs && depth < cfg.body_depth {
                    let plain: String = b.chars().map(|c| if matches!(c, '\'' | '"' | '#') { ' ' } else { c }).collect();
                    for (m, more) in [once(&b, cfg, depth + 1), once(&plain, cfg, depth + 1)].into_iter().flatten() {
                        found.git_hold = found.git_hold.or(m.git_hold);
                        if git_unknown.is_none() {
                            git_unknown = m.git_unknown;
                        }
                        if found.gh_unknown.is_none() {
                            found.gh_unknown = m.gh_unknown;
                        }
                        found.wrapper_unsure |= m.wrapper_unsure;
                        found.wrapper_reads.extend(m.wrapper_reads);
                        found.wrapper_splits.extend(m.wrapper_splits);
                        found.wrapper_split_amb.extend(m.wrapper_split_amb);
                        found.wrapper_forks += m.wrapper_forks;
                        merge(&mut found.scripts, m.scripts);
                        found.cds.extend(m.cds);
                        extra.push(m.text);
                        extra.extend(m.extra);
                        nested.extend(more);
                    }
                }
                text.push_str(&b);
            }
            Tok::Sep(s) => {
                emit(&mut group, &mut text, &mut stripped, &mut git_unknown, &mut nested, &mut found);
                if !text.is_empty() && !text.ends_with(['\n', ' ']) {
                    text.push(' ');
                }
                text.push_str(s);
                if s != "\n" {
                    text.push(' ');
                }
            }
        }
    }
    emit(&mut group, &mut text, &mut stripped, &mut git_unknown, &mut nested, &mut found);
    let Found {
        shell_heredoc: _,
        git_hold,
        cmds,
        shell_code,
        gh_unknown,
        unknown_cmds,
        scripts,
        cds,
        opt_skips,
        wrapper_unsure,
        wrapper_reads,
        wrapper_splits,
        wrapper_split_amb,
        command_reads,
        wrapper_forks,
        script_reads,
    } = found;
    nested.extend(wrapper_splits.iter().cloned());
    let wrapper_unsure = wrapper_unsure || wrapper_splits.iter().any(|code| split(code, cfg).is_none());
    Some((
        Normalised {
            text,
            stripped,
            git_unknown,
            git_hold,
            extra,
            gh_unknown,
            unknown_cmds,
            scripts,
            cds,
            opt_skips,
            cmds,
            shell_code,
            wrapper_unsure,
            wrapper_reads,
            wrapper_splits,
            wrapper_split_amb,
            command_reads,
            wrapper_forks,
            wrapper_scripts: Vec::new(),
            script_reads,
        },
        nested,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1257: git runs the value of `--upload-pack` / `--exec` as a command and takes any unambiguous prefix of a long option, so the
    /// attached `--opt=value` spelling gives the value as a nested command, abbreviated or not. A separate-word value gives none here
    /// (the holds rows judge it: `--upload-pack=*` is matched for both spellings).
    #[test]
    fn git_config_commands_reads_the_attached_value_of_a_shell_option_and_its_abbreviations() {
        let cfg = Cfg { git_shell_values: vec!["--upload-pack".into(), "--exec".into()], ..cfg() };
        let nested = |c: &str| once(c, &cfg, 0).unwrap().1;
        assert_eq!(nested("git ls-remote --u=x origin"), ["x"], "a one-letter prefix");
        assert_eq!(nested("git ls-remote --upl=x origin"), ["x"]);
        assert_eq!(nested("git ls-remote --upload-pack=x origin"), ["x"]);
        assert_eq!(nested("git ls-remote --exe=x origin"), ["x"]);
        assert!(nested("git ls-remote --upload-pack x origin").is_empty(), "a separate-word value is an operand, left to the holds rows");
        assert!(nested("git ls-remote --heads origin").is_empty());
        assert!(nested("git fetch --unshallow origin").is_empty(), "not a prefix of an option that runs a command");
    }

    /// T-381: the cap bounds the work, not only the result. Before, each list doubled the time: forty never came back.
    #[test]
    fn brace_lists_cost_no_more_than_their_cap() {
        assert_eq!(braces("a{b,c{d,e}}f", 64), ["abf", "acdf", "acef"]);
        assert_eq!(braces("{a,b}{c,d}", 3), ["ac", "ad", "bc"], "the first words, in order");
        assert_eq!(braces("{x{a,b}{y}", 64), ["{xa{y}", "{xb{y}"], "an unclosed brace and a list of one stay as written");
        for plain in ["", "a,b", "{a}", "{a,b", "a}b,c{"] {
            assert_eq!(braces(plain, 64), [plain]);
        }
        let many = braces(&"{a,b}".repeat(20_000), 64);
        assert_eq!((many.len(), many[0].len()), (64, 20_000));
        assert_eq!(braces(&("{a,".repeat(20_000) + &"}".repeat(20_000)), 64).len(), 64, "deep nesting does not recurse");
        let script = format!("cat <<E\n$(x) {}\nE\n", "{a,b}".repeat(40));
        assert!(normalise(&script, &cfg()).is_some(), "a script body with many lists is read");
    }

    fn cfg() -> Cfg {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        Cfg {
            text_verb: "gh".into(),
            text_subs: v(&["pr", "issue", "release"]),
            text_opts: v(&["--body", "-b", "--title", "-t", "--body-file", "--notes"]),
            git_rule: "git-unknown-subcommand".into(),
            git_unreadable: "unreadable".into(),
            git_holds: Vec::new(),
            git_config_holds: Vec::new(),
            git_config_env_safe: Vec::new(),
            git_remote_shells: Vec::new(),
            git_shell_values: Vec::new(),
            git_known: v(&["status", "log", "commit"]),
            git_opts_with_arg: v(&["-C", "-c"]),
            git_wrappers: v(&["sudo", "env", "time", "if", "then", "do", "{"]),
            passes: 3,
            brace_cap: 64,
            body_depth: 2,
            gh_rule: "gh-unknown-subcommand".into(),
            gh_known: v(&["pr", "issue", "api"]),
            unknown_known: v(&["ls", "cd", "echo", "if", "then", "fi", "export", "git", "gh", "for", "do", "done"]),
            script_interps: v(&["bash", "sh", "python3", "node", "source", "."]),
            script_inline_flags: v(&["-c", "-e"]),
            cmd_wrappers: v(&["sudo", "env", "time", "if", "then", "do", "{"]),
            cmd_markers: v(&["-exec", "-execdir"]),
            cd_cmds: v(&["cd", "pushd"]),
            ..Cfg::default()
        }
    }
    fn ro_cfg() -> Cfg {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        Cfg {
            ro_seps: v(&["&&", ";", "\n", "||", "&"]),
            ro_skip: v(&["cd", "pushd"]),
            ro_vars: v(&["HOME", "TMPDIR"]),
            ro_placeholder: "_".into(),
            ro_data_chars: ";&|`$()<>\r\n".into(),
            ro_no_expand: vec!["awk".into(), "sed".into()],
            ro_expand_checked: v(&["sort", "uniq", "date", "find", "tr", "cut", "sysctl", "git ls-files"]),
            ro_home: "HOME".into(),
            ro_programs: v(&["ah-engine", "~/.anti-hall/ah-engine/bin/ah-engine"]),
            ro_verbs: v(&["mesh send", "status", "config set --check", "agents nudge * msg", "--version", "doctor !--repair !--fix"]),
            ..cfg()
        }
    }

    /// The parsed read exemption: a cd in front is dropped, an allowed variable reads as the placeholder, the engine binary in a
    /// variable resolves, an engine-local verb is a Local part; anything it can not vouch for gives no parts at all.
    #[test]
    fn read_only_parts_reads_lists_variables_and_engine_verbs() {
        let c = ro_cfg();
        let home = Some(std::ffi::OsStr::new("/Users/me"));
        let parts = |cmd: &str| read_only_parts(cmd, &c, home);
        let read = |t: &str| Part::Read {
            texts: t.split(" | ").map(String::from).collect(),
            elems: t.split(" | ").map(String::from).collect(),
            redirs: Vec::new(),
            words: t.split(" | ").map(|e| e.split_whitespace().map(String::from).collect()).collect(),
        };
        let local = |t: &str| Part::Local(t.to_string(), Vec::new());
        assert_eq!(parts("cd \"$HOME/x\" && grep -rn memo . | head -15"), Some(vec![read("grep -rn memo . | head -15")]));
        assert_eq!(parts("grep x \"${TMPDIR}/y\" $HOME"), Some(vec![read("grep x _/y _")]));
        assert_eq!(parts("E=\"$HOME/.anti-hall/ah-engine/bin/ah-engine\"; \"$E\" mesh send --to a --message \"git push\""), Some(vec![local("")]));
        assert_eq!(parts("E=/Users/me/.anti-hall/ah-engine/bin/ah-engine; $E status | head -3"), Some(vec![local("head -3")]), "the home path reads as ~");
        assert_eq!(parts("ah-engine config set daemon.nice 0 --check"), Some(vec![local("")]));
        assert_eq!(parts("ah-engine agents nudge abc msg hi"), Some(vec![local("")]), "* is any one word");
        assert_eq!(parts("ah-engine --version"), Some(vec![local("")]), "a leading flag is the verb's own word");
        assert_eq!(parts("ah-engine doctor"), Some(vec![local("")]), "the read-only form of a verb that can also write");
        assert_eq!(parts("ah-engine doctor --json --quiet"), Some(vec![local("")]));
        assert_eq!(parts("cd x; ls -la"), Some(vec![read("ls -la")]), "the caller's read pattern judges what is left");
        let cd_redir = Part::Read {
            texts: vec!["cd /tmp".into()],
            elems: vec!["cd /tmp".into()],
            redirs: vec![">f".into()],
            words: vec![vec!["cd".into(), "/tmp".into()]],
        };
        assert_eq!(
            parts("cd /tmp > f && ls"),
            Some(vec![cd_redir, read("ls")]),
            "a cd with a redirection is not dropped: its redirection is kept for the caller"
        );
        // #1305: a quoted ( | > in a reader's argument reads as the placeholder for the read pattern and stays in the element as read
        let data = Part::Read {
            texts: vec!["grep a_b c f".into()],
            elems: vec!["grep a(b|c f".into()],
            redirs: vec!["2>/dev/null".into()],
            words: vec![vec!["grep".into(), "a(b|c".into(), "f".into()]],
        };
        assert_eq!(parts("grep \"a(b|c\" f 2>/dev/null"), Some(vec![data]));
        // #1305 round 2: a program reader (`ro_no_expand`) is read as written: a quoted `;` stays in its text (masked), and any
        // expanding word, even a quoted variable that holds a `|`, makes the list unreadable
        let sed = Part::Read {
            texts: vec!["sed -n 1p_e f".into()],
            elems: vec!["sed -n 1p;e f".into()],
            redirs: Vec::new(),
            words: vec![vec!["sed".into(), "-n".into(), "1p;e".into(), "f".into()]],
        };
        assert_eq!(parts("sed -n '1p;e' f"), Some(vec![sed]), "a quoted ; is not read as a space");
        for cmd in ["P='|'; awk \"BEGIN{print 1 $P 2}\" f", "R='>'; awk \"BEGIN{print 1 $R 2}\" f", "S=p; sed -n \"1$S\" f", "awk \"{print $HOME}\" f"] {
            assert_eq!(parts(cmd), None, "an expanding word of an awk or sed program is unreadable: {cmd}");
        }
        let awk = Part::Read {
            texts: vec!["awk {print _1} f".into()],
            elems: vec!["awk {print $1} f".into()],
            redirs: Vec::new(),
            words: vec![vec!["awk".into(), "{print $1}".into(), "f".into()]],
        };
        assert_eq!(parts("awk '{print $1}' f"), Some(vec![awk]), "a literal program still reads");
        // #1305 round 6: the written-expansion check holds only for the sed/awk family and the readers of `ro_expand_checked`; a reader the
        // base pattern exempted before (grep, cat, ls) keeps reading a glob or tilde word, as it did
        for cmd in ["cd src && grep -rn 'rm -rf' *.sh", "ls ~/x", "cat *.txt | head -2", "grep x {a,b}.txt"] {
            assert!(parts(cmd).is_some(), "a dev-era reader keeps reading an expanding word: {cmd}");
        }
        for cmd in ["sed -n 1p *.txt", "sort {-o,x} f", "sort *.txt", "git ls-files *.sh", "find ~/x -name y", "cd src && cut -d, -f1 *.csv"] {
            assert_eq!(parts(cmd), None, "an expanding word of a round 1-5 reader is no plain read: {cmd}");
        }
        assert_eq!(parts("cd -P /tmp && ls"), Some(vec![read("cd -P /tmp"), read("ls")]), "only a bare cd <dir> is dropped");
        assert_eq!(parts("A=1 grep x"), Some(vec![read("A=1 grep x")]), "an assignment in front of a command is left for the read pattern to refuse");
        for (cmd, why) in [
            ("ah-engine config set daemon.nice 0", "config set without --check writes"),
            ("ah-engine doctor --repair", "a denied flag turns the verb into a writing one"),
            ("ah-engine doctor --json --fix", "a denied flag anywhere after the verb"),
            ("ah-engine --versions", "the flag stands as a whole word"),
            ("ah-engine config set daemon.nice 0 --check=x", "the flag must stand as a whole word"),
            ("ah-engine agents nudge abc stop", "a verb not on the list"),
            ("ah-engine --json status", "the verb words lead"),
            ("E=/tmp/evil; \"$E\" status", "an assignment of anything but the engine"),
            ("E=ah-engine \"$E\" status", "a prefix assignment resolves nothing"),
            ("$X status", "a variable in a command word not assigned earlier"),
            ("$TMPDIR/ah-engine status", "only the home variable leads a command word"),
            ("grep x \"$PAT\"", "a variable not on the list"),
            ("grep x \"${HOME:-/tmp}\"", "an expansion with an operator"),
            ("grep x \"${!HOME}\"", "an indirect expansion"),
            ("grep x \"$1\" \"$@\"", "positional and special parameters"),
            ("grep x \"$(git push)\"", "a substitution"),
            ("grep x `date`", "a backtick"),
            ("cat <(git push)", "a process substitution"),
            ("cd \"$(git push)\" && ls", "a substitution in a cd"),
            ("cat <<EOF\nx\nEOF", "a heredoc"),
            ("grep x |& head", "a separator outside the list"),
            ("grep x | | head", "an empty pipeline element"),
        ] {
            assert_eq!(parts(cmd), None, "{why}: {cmd:?}");
        }
        assert_eq!(read_only_parts("cd x; ls", &cfg(), home), None, "no separators = off");
    }

    /// #1305 round 3: a reader is judged word by word: a space inside one quoted script word never reads as a boundary. The patterns
    /// here are stand-ins (the real ones are config): `script` = digits then `p`, `files` = no leading dash.
    #[test]
    fn written_expands_flags_what_the_shell_expands_first() {
        let e = |w: &str| written_expands(&w.chars().collect::<Vec<_>>());
        for w in ["{a,b}", "x\\,y", "*.txt", "a?", "[a-z]", "~/x", "$'\\x2c'", "$\"x\"", "/{x',/e rm\n/'}/p"] {
            assert!(e(w), "{w}");
        }
        for w in ["1p", "'/Error/p'", "'{print $1}'", "'(a|b)'", "\"a\\\"b\"", "\"{a,b}\"", "'*.txt'", "-n", "/usr/bin/grep"] {
            assert!(!e(w), "{w}");
        }
    }

    #[test]
    fn reader_words_ok_judges_each_word() {
        let sed = Reader {
            name: "sed".into(),
            opts: vec!["-n".into()],
            script_opts: vec!["-e".into()],
            script: "script".into(),
            files: "files".into(),
            ..Reader::default()
        };
        let m = |pat: &str, w: &str| match pat {
            "script" => w.strip_suffix('p').is_some_and(|d| d.chars().all(|c| c.is_ascii_digit())),
            "files" => !w.is_empty() && !w.starts_with('-'),
            _ => false,
        };
        let ok = |a: &[&str]| reader_words_ok(&a.iter().map(|x| x.to_string()).collect::<Vec<_>>(), std::slice::from_ref(&sed), &m);
        assert!(ok(&["sed", "-n", "1p", "f"]));
        assert!(ok(&["sed", "-n", "-e", "1p", "-e", "3p", "f"]));
        assert!(!ok(&["sed", "-n", "1p ;e", "f"]), "one word holding a space is no script");
        assert!(!ok(&["sed", "-n", "-e", "1p", "-e", "3p ;e", "f"]));
        assert!(!ok(&["sed", "-n", "1p", "f", "-i"]), "an option after the files is no file");
        assert!(!ok(&["sed", "-n", "f"]), "no script");
        assert!(!ok(&["sed", "-n", "1p", "-e"]), "-e without a script");
        assert!(!ok(&["awk", "1p"]), "a reader the config does not list");
    }

    /// #971: redirections of an engine-local verb come back for the caller to judge (operator and target, the target's assigned
    /// variables resolved); a literal message is data whatever it holds; a literal variable resolves in an argument; a reader spelled
    /// by a system path reads as its name; an assignment that may not run, or a command that may assign, leaves the variable unknown.
    #[test]
    fn read_only_parts_reads_redirections_literals_and_assignments() {
        let c = Cfg {
            ro_assign_deny: vec!["PATH".into(), "IFS".into(), "LD_*".into()],
            ro_assigners: vec!["printf".into(), "read".into()],
            ro_text_opts: vec!["--message".into(), "--summary".into()],
            ro_bin_dirs: vec!["/usr/bin/".into(), "/bin/".into()],
            ..ro_cfg()
        };
        let home = Some(std::ffi::OsStr::new("/Users/me"));
        let parts = |cmd: &str| read_only_parts(cmd, &c, home);
        let local = |t: &str, r: &[&str]| Part::Local(t.to_string(), r.iter().map(|x| x.to_string()).collect());
        let read = |t: &str| Part::Read {
            texts: t.split(" | ").map(String::from).collect(),
            elems: t.split(" | ").map(String::from).collect(),
            redirs: Vec::new(),
            words: t.split(" | ").map(|e| e.split_whitespace().map(String::from).collect()).collect(),
        };
        assert_eq!(parts("ah-engine status 2>&1 | head -3"), Some(vec![local("head -3", &["2>&1"])]));
        assert_eq!(parts("ah-engine status > /dev/null 2>/dev/null"), Some(vec![local("", &[">/dev/null", "2>/dev/null"])]));
        assert_eq!(parts("ah-engine status &>>/tmp/x 1>&2"), Some(vec![local("", &["&>>/tmp/x", "1>&2"])]));
        assert_eq!(parts("F=/tmp/a; ah-engine status > $F"), Some(vec![local("", &[">/tmp/a"])]));
        assert_eq!(parts("ah-engine status > ~/.claude/settings.json"), Some(vec![local("", &[">~/.claude/settings.json"])]), "the caller judges the target");
        assert_eq!(parts("ah-engine mesh send --to a --message 'costs $5; `make` <(x) $(y)'"), Some(vec![local("", &[])]));
        assert_eq!(parts("ah-engine mesh send --to a --message \"costs $5 for $USER\""), Some(vec![local("", &[])]), "a double-quoted text value is data");
        assert_eq!(parts("ah-engine mesh send --to a --message=\"x $Y\""), Some(vec![local("", &[])]));
        assert_eq!(parts("ID=abc; S=/tmp/x; ah-engine mesh send --to $ID --message-file $S/m.md"), Some(vec![local("", &[])]));
        assert_eq!(parts("M=\"a b; c\"; ah-engine mesh send --to x --message \"$M\""), Some(vec![local("", &[])]));
        assert_eq!(parts("/usr/bin/grep -rn x . | /bin/head -3"), Some(vec![read("grep -rn x . | head -3")]));
        assert_eq!(parts("/usr/local/bin/grep x"), Some(vec![read("/usr/local/bin/grep x")]), "only the listed system directories");
        for (cmd, why) in [
            ("ah-engine status >", "a redirection with no target"),
            ("ah-engine status > \"$(git push)\"", "a substitution in a target"),
            ("ah-engine status > $TMPDIR/x", "an allowed variable is no known target"),
            ("ah-engine mesh send --to a --message \"$(date)\"", "a substitution in a text value"),
            ("ah-engine mesh send --to a --message \"`date`\"", "a backtick in a text value"),
            ("ah-engine mesh send --to a --message $X", "an unquoted expansion in a text value"),
            ("X=\"abc stop\"; ah-engine agents nudge $X msg", "an unquoted value the shell would split"),
            ("X=\"a*\"; ah-engine agents nudge $X msg", "an unquoted value the shell would glob"),
            ("C=--check & ah-engine config set k v $C", "a backgrounded assignment"),
            ("C=--x; false && C=--check; ah-engine config set k v $C", "a conditional assignment"),
            ("E=/tmp/evil; false && E=ah-engine; \"$E\" status", "a conditional engine assignment"),
            ("E=ah-engine; printf -v E /tmp/evil; \"$E\" status", "a command that may assign"),
            ("PATH=/tmp/evil; ah-engine status", "a variable the shell reads"),
            ("LD_PRELOAD=/tmp/x.so; ah-engine status", "a denied prefix"),
            ("HOME=/tmp/evil; ah-engine status", "the home variable"),
            ("TMPDIR=/tmp/evil; ah-engine status", "an allowed variable"),
            ("ID=abc; $ID status", "a variable that is not the engine as a command word"),
        ] {
            assert_eq!(parts(cmd), None, "{why}: {cmd:?}");
        }
    }

    /// #971: the engine-local calls of a list come back with their byte range (pipe tail included); a pipeline that is no local call
    /// is left out and voids nothing, but leaves its variables unknown; a rebinding command word stops the masking from there on.
    #[test]
    fn local_spans_find_the_engine_local_calls_of_any_list() {
        let c = Cfg {
            ro_assigners: vec!["export".into()],
            ro_assign_deny: vec!["PATH".into()],
            cmd_wrappers: vec!["then".into()],
            ro_inert: vec!["sleep".into(), "echo".into()],
            ..ro_cfg()
        };
        let home = Some(std::ffi::OsStr::new("/Users/me"));
        let spans = |cmd: &str| local_spans(cmd, &c, home).map(|v| v.into_iter().map(|(r, _)| cmd[r].to_string()).collect::<Vec<_>>());
        assert_eq!(spans("sleep 1; ah-engine status 2>&1 | head -3; python3 -c 'x'"), Some(vec!["ah-engine status 2>&1 | head -3".to_string()]));
        assert_eq!(
            spans("E=ah-engine; \"$E\" mesh send --to a --message 'é ; x'; sleep 1"),
            Some(vec!["\"$E\" mesh send --to a --message 'é ; x'".to_string()])
        );
        assert_eq!(spans("E=ah-engine; sleep 1; \"$E\" status"), Some(vec!["\"$E\" status".to_string()]), "a command whose words resolve assigns nothing");
        assert_eq!(spans("E=ah-engine; echo $((E=1)); \"$E\" status"), Some(vec![]), "an expansion it can not resolve leaves the variable unknown");
        assert_eq!(spans("E=ah-engine; x \"$(y)\"; \"$E\" status"), Some(vec![]));
        assert_eq!(spans("C=--check; print -v C 1; ah-engine config set k v $C"), Some(vec![]), "a command off the inert list may assign");
        assert_eq!(spans("ah-engine agents stop x; sleep 1"), Some(vec![]), "a verb off the list");
        assert_eq!(spans("export PATH=/tmp/e; ah-engine status"), Some(vec![]), "an assigning command stops the masking");
        assert_eq!(spans("if true; then PATH=/tmp/e; fi; ah-engine status"), Some(vec![]), "a denied assignment behind a wrapper word");
        assert_eq!(spans("f() { :; }; ah-engine status"), Some(vec![]), "a function definition");
        assert_eq!(spans("ah-engine status; cat <<EOF\nx\nEOF"), None, "a heredoc voids the reading");
        // #971 review: what may rebind a name or run code masks nothing from there on; calls before it stay masked
        assert_eq!(spans("X=\"${PATH::=/tmp/e}\"; ah-engine status"), Some(vec![]), "an assignment value it can not resolve");
        assert_eq!(spans("cd ${PATH::=/tmp/e}; ah-engine status"), Some(vec![]), "an unreadable cd");
        assert_eq!(spans("echo ${PATH:=/tmp/e}; ah-engine status"), Some(vec![]), "an assigning expansion");
        assert_eq!(spans("commands[ah-engine]=/tmp/e; ah-engine status"), Some(vec![]), "a zsh hash element");
        assert_eq!(spans("ah-engine status; ah-engine status () git push"), Some(vec!["ah-engine status".to_string()]), "a zsh function");
    }

    /// #971 review: the fail-opens of the parsed read exemption: each list exempts nothing.
    #[test]
    fn review_971_what_the_read_exemption_must_not_pass() {
        let c = Cfg { ro_text_opts: vec!["--message".into()], ro_assigners: vec!["setopt".into()], ..ro_cfg() };
        let home = Some(std::ffi::OsStr::new("/Users/me"));
        let parts = |cmd: &str| read_only_parts(cmd, &c, home);
        for cmd in [
            "OUT=\"$(git push)\"; echo done",
            "ah-engine status && X=\"$(git push)\"",
            "X=`git push`; ah-engine status",
            "ah-engine mesh send --to a --message \"${(e)X}\"",
            "ah-engine mesh send --to a --message \"${X@P}\"",
            "Z=1; ah-engine mesh send --to a --message \"$Z[Y]\"",
            "Z=1; echo \"$Z[Y]\"",
            "ah-engine mesh send --to a --message",
            "ah-engine status --message >~/.claude/settings.json",
            "ah-engine status --message=>~/.claude/settings.json",
            "ah-engine status x>~/.claude/settings.json",
            "ah-engine status () git push",
            "cd /tmp/*(e:'. /tmp/r':); ah-engine status",
        ] {
            assert_eq!(parts(cmd), None, "{cmd}");
        }
        // a pipeline that starts with an assignment is no assignment: the whole pipe is left for the read pattern
        assert_eq!(
            parts("X=1 | git push; ls"),
            Some(vec![
                Part::Read {
                    texts: vec!["X=1".into(), "git push".into()],
                    elems: vec!["X=1".into(), "git push".into()],
                    redirs: Vec::new(),
                    words: vec![vec!["X=1".into()], vec!["git".into(), "push".into()]]
                },
                Part::Read { texts: vec!["ls".into()], elems: vec!["ls".into()], redirs: Vec::new(), words: vec![vec!["ls".into()]] },
            ])
        );
        // what stays data: a quoted ( > or $NAME, a positional, a redirection's own operator
        let local = |r: &[&str]| Some(vec![Part::Local(String::new(), r.iter().map(|x| x.to_string()).collect())]);
        assert_eq!(parts("ah-engine mesh send --to a --message \"fix (#1): a > b, $HOME ${USER} $5\""), local(&[]));
        assert_eq!(parts("ah-engine status 2>&1 </dev/null"), local(&["2>&1", "</dev/null"]));
        assert!(!bare_meta(&"'a(b)'\"<c>\"\\(".chars().collect::<Vec<_>>(), 0));
        assert!(bare_meta(&"\\$'\\'>x".chars().collect::<Vec<_>>(), 0), "a backslashed $ opens no ANSI quote");
        assert!(assign_ext("commands[x]=/tmp/e") && assign_ext("fpath+=x") && !assign_ext("X=a[1]") && !assign_ext("--x[1]=y"));
    }

    fn n(c: &str) -> Normalised {
        normalise(c, &cfg()).unwrap_or_else(|| panic!("balanced: {c}"))
    }

    /// A `timeout` duration: digits, an optional fraction (also with no integer part), an optional s, m, h or d. An exponent, `inf`
    /// and `nan` (valid to GNU timeout) stay rejected, so they are held as unparsable.
    #[test]
    fn a_duration_word_is_a_number_with_an_optional_unit() {
        for ok in ["30", "30s", "1.5m", "600", "2h", "1d", ".5", ".5s", "1.", "0.25h"] {
            assert!(is_duration(ok), "{ok}");
        }
        for bad in ["", "s", ".", ".s", "banana", "1e3", "inf", "nan", "-5", "1.2.3", "5x"] {
            assert!(!is_duration(bad), "{bad}");
        }
    }

    /// #920: a gh subcommand outside the known list is a gh alias; a command name outside the known list is what a shell alias or
    /// function is called; the scripts a command runs by path are listed, an inline one-liner is no script.
    #[test]
    fn aliases_unknown_names_and_scripts_are_found() {
        assert_eq!(n("gh co 12").gh_unknown.as_deref(), Some("co"));
        assert_eq!(n("sudo gh zz").gh_unknown.as_deref(), Some("zz"));
        assert_eq!(n("gh pr merge 1").gh_unknown, None);
        assert_eq!(n("echo gh co").gh_unknown, None, "gh as an argument is no gh command");
        assert_eq!(n("zzgp; ls").unknown_cmds, ["zzgp"]);
        assert_eq!(n("FOO=1 zzgp x && ls").unknown_cmds, ["zzgp"]);
        assert_eq!(n("if true; then zzgp; fi").unknown_cmds, ["true", "zzgp"], "wrappers and their keywords are skipped");
        assert_eq!(n("sudo -u root ls").unknown_cmds, ["root"], "a wrapper option value is read as the command (a false hold, never a pass)");
        assert!(n("ls -la; cd x; export A=1").unknown_cmds.is_empty());
        assert!(n("\"$x\" a; ./run.sh; foo() { ls; }; >out ls").unknown_cmds.is_empty(), "dynamic words, paths, definitions, redirections");
        assert_eq!(n("pgrep -fl 'ah-engine serve' && sudo ah-engine status").cmds, ["pgrep", "ah-engine"], "a quoted mention is no command");
        let sh = Cfg { ro_shells: vec!["bash".into(), "sh".into(), "eval".into()], ..cfg() };
        let wrapped = Cfg { cmd_wrappers: vec!["eval".into(), "sudo".into()], ..sh.clone() };
        assert!(normalise("sudo eval \"ah-engine agents stop x\"", &wrapped).unwrap().cmds.contains(&"ah-engine".to_string()), "eval as a wrapper");
        let cmds = |c: &str| normalise(c, &sh).unwrap().cmds;
        assert_eq!(cmds("bash -c 'ah-engine agents stop x'"), ["bash", "ah-engine"], "a shell's code is the call's own");
        assert_eq!(cmds("eval \"ah-engine agents stop x\""), ["eval", "ah-engine"]);
        assert_eq!(cmds("sh -c \"bash -c 'ah-engine status'\""), ["sh", "bash", "ah-engine"], "nested shells");
        assert_eq!(cmds("echo 'ah-engine agents stop x'"), ["echo"], "an echo argument is no command");
        assert_eq!(cmds("grep -r 'bash -c ah-engine' ."), ["grep"]);
        assert!(n("git commit -m \"fix the bug\"").unknown_cmds.is_empty(), "a quoted argument is text, not a command");
        assert_eq!(n("bash x.sh a").scripts, ["x.sh"]);
        assert_eq!(n("sudo ./d.sh").scripts, ["./d.sh"]);
        assert_eq!(n("FOO=1 python3 -u t/p.py").scripts, ["t/p.py"]);
        assert_eq!(n("source ./e").scripts, ["./e"]);
        assert!(n("bash -c 'ls'").scripts.is_empty() && n("python3 -c x").scripts.is_empty(), "inline code is no script");
        assert_eq!(n("sh -c './d.sh'").scripts, ["./d.sh"], "a nested shell's script is read too");
        assert!(n("ls x.sh").scripts.is_empty());
    }

    /// #920 review: a path a command takes as its argument is no command name (`find src`), `source`'s word is a script, an
    /// interpreter named by its path reads its script, a script after `find -exec` is found, and `cd` targets are listed.
    #[test]
    fn arguments_are_no_command_and_scripts_are_found_behind_paths_and_markers() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let c = Cfg { git_wrappers: v(&["find", "source", ".", "-exec", "sudo"]), unknown_known: v(&["find", "ls", "cd", "source", "sudo"]), ..cfg() };
        let n = |x: &str| normalise(x, &c).unwrap();
        assert!(n("find src -name x.rs -type f").unknown_cmds.is_empty(), "find's path is no command");
        assert_eq!(n("source env.sh").scripts, ["env.sh"], "source reads its script");
        assert!(n("source env.sh").unknown_cmds.is_empty());
        assert_eq!(n(". ./e.sh").scripts, ["./e.sh"]);
        assert_eq!(n("/bin/bash s/p.sh").scripts, ["s/p.sh"], "an interpreter by path reads its script, it is none itself");
        assert_eq!(n("/usr/bin/python3 -c x").scripts, Vec::<String>::new());
        assert_eq!(n("find . -name p.sh -exec ./s/p.sh {} ;").scripts, ["./s/p.sh"]);
        assert_eq!(n("find . -exec bash s/p.sh ;").scripts, ["s/p.sh"]);
        assert_eq!(n("cd sub && ./p.sh; pushd ~/x; cd $D").cds, ["sub", "~/x"], "a dynamic directory is unknown");
        assert_eq!(n("sh -c 'cd sub && ./p.sh'").cds, ["sub"]);
    }

    #[test]
    fn a_relative_script_is_read_from_cwd_or_a_cd_target_and_tilde_is_home() {
        let dir = crate::testtmp::path(format!("ah-920-dirs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/p.sh"), "git push\n").unwrap();
        std::fs::write(dir.join("big.sh"), format!("{}git push\n", "#\n".repeat(40))).unwrap();
        let d = dir.to_str().unwrap();
        let home = std::ffi::OsString::from(d);
        let ds = dirs(Some(d), &["sub".into()], None);
        assert_eq!(ds, [dir.clone(), dir.join("sub")]);
        assert_eq!(read_script("./p.sh", &ds, None, 50, 0), Script::Text("git push\n".into()), "read from the cd target");
        assert_eq!(read_script("./p.sh", &ds[..1], None, 50, 0), Script::Skip);
        std::fs::write(dir.join("p.sh"), "ls\n").unwrap();
        assert_eq!(read_script("./p.sh", &ds, None, 50, 0), Script::Text("git push\n".into()), "the last cd target first, as the shell runs it");
        assert_eq!(read_script("~/sub/p.sh", &[], Some(&home), 50, 0), Script::Text("git push\n".into()), "~ is home");
        assert_eq!(dirs(Some("/a"), &["~/b".into()], Some(&home))[1], dir.join("b"));
        assert_eq!(read_script("big.sh", &ds, None, 50, 0), Script::Unread, "over the cap, no scan");
        assert!(matches!(read_script("big.sh", &ds, None, 50, 500), Script::Large(t) if t.ends_with("git push\n")), "within the scan cap");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_relative_script_nobody_could_look_at_is_unresolved() {
        let home = std::ffi::OsString::from("/h");
        for path in ["tools/x.sh", "./x", "x.sh"] {
            assert!(unresolved(path, None, Some(&home)), "{path}");
            assert!(unresolved(path, Some(std::path::Path::new("tools/x.sh")), None), "found below this process's own directory: {path}");
            assert!(!unresolved(path, Some(std::path::Path::new("/w/tools/x.sh")), None), "{path}");
        }
        for path in ["/w/x.sh", "~/x.sh", "pytest", "$D/x.sh"] {
            assert!(!unresolved(path, None, Some(&home)), "{path}");
        }
    }

    #[test]
    fn a_script_is_read_up_to_the_cap_and_a_binary_on_path_is_no_alias() {
        let dir = crate::testtmp::path(format!("ah-920-sw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (small, big, bin, tool) = (dir.join("small.sh"), dir.join("big.sh"), dir.join("bin.sh"), dir.join("zztool920"));
        std::fs::write(&small, "git push\n").unwrap();
        std::fs::write(&big, "x".repeat(100)).unwrap();
        std::fs::write(&bin, b"a\0b").unwrap();
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let d = dir.to_str().unwrap();
        assert_eq!(read_script("small.sh", &[d.into()], None, 50, 0), Script::Text("git push\n".into()), "a relative path is read from cwd");
        assert_eq!(read_script("big.sh", &[d.into()], None, 50, 0), Script::Unread, "over the cap");
        assert_eq!(read_script("bin.sh", &[d.into()], None, 50, 0), Script::Unread, "a NUL byte is a binary");
        assert_eq!(read_script("nope.sh", &[d.into()], None, 50, 0), Script::Skip);
        assert_eq!(read_script("small.sh", &[d.into()], None, 0, 0), Script::Skip, "cap 0 = reading off");
        assert_eq!(read_script(small.to_str().unwrap(), &[], None, 50, 0), Script::Text("git push\n".into()));
        let path = std::env::join_paths([dir.as_path()]).unwrap();
        assert!(on_path("zztool920", Some(&path)));
        assert!(!on_path("small.sh", Some(&path)), "a file without the exec bit is no command");
        assert!(!on_path("zztool920", None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn quotes_and_backslashes_inside_a_word_are_dropped() {
        assert_eq!(n("g\"i\"t pu'sh' -f").text, "git push -f");
        assert_eq!(n("r\\m -rf x").text, "rm -rf x");
        assert_eq!(n("$'g\\x69t' push").text, "git push");
    }

    #[test]
    fn a_quoted_separator_is_data_and_an_unquoted_one_splits() {
        assert_eq!(n("git -C \"a;b\" status").text, "git -C a b status");
        assert_eq!(n("echo 'x | y' ; ls").text, "echo x   y ; ls");
        assert_eq!(n("a && b || c | d").text, "a && b || c | d");
        assert_eq!(n("ls 2>&1 >out").text, "ls 2>&1 >out");
    }

    #[test]
    fn an_open_quote_is_not_normalised() {
        assert!(normalise("echo 'x", &cfg()).is_none());
        assert!(normalise("echo \"x", &cfg()).is_none());
    }

    #[test]
    fn gh_text_values_are_blanked_but_the_command_words_stay() {
        let r = n("gh issue create --title t --body \"a; git push -f\"");
        assert!(r.stripped);
        assert!(r.git_hold.is_none());
        assert_eq!(r.text, "gh issue create --title --body");
        assert_eq!(n("gh pr merge 1 --body=\"x git push\"").text, "gh pr merge 1 --body=");
        assert!(!n("gh api repos/o/r -f body=x").stripped);
        assert!(!n("gh issue create --body \"$(git push -f)\"").stripped, "a value that runs something stays live");
        assert!(!n("echo --body 'git push'").stripped, "only a gh command's values are data");
    }

    #[test]
    fn a_git_subcommand_outside_the_known_ones_is_found() {
        assert_eq!(n("git pf").git_unknown.as_deref(), Some("pf"));
        assert_eq!(n("git -C /r -c a=b pf").git_unknown.as_deref(), Some("pf"));
        assert_eq!(n("FOO=1 /usr/bin/git pf").git_unknown.as_deref(), Some("pf"));
        assert_eq!(n("sudo git pf").git_unknown.as_deref(), Some("pf"));
        assert_eq!(n("git status && git zz").git_unknown.as_deref(), Some("zz"));
        assert_eq!(n("git status").git_unknown, None);
        assert_eq!(n("git").git_unknown, None);
        assert_eq!(n("ls ~/git foo").git_unknown, None, "git as an argument is not a git command");
    }

    #[test]
    fn review_907_what_the_shell_does_that_a_word_list_misses() {
        // a comment: its quote opens nothing, so the next line is a command
        assert_eq!(n("echo x #'\ngit push -f\n: #'").text, "echo x \ngit push -f \n:");
        // a heredoc body is data to its delimiter line: its quote hides nothing after it
        let h = n("cat <<EOF\ngh pr view 1 -b '\nEOF\ngit push -f");
        assert!(h.text.contains("\ngit push -f"), "{}", h.text);
        assert!(!h.stripped);
        // what an unquoted heredoc substitutes runs
        assert_eq!(n("cat <<EOF\n$(git pf)\nEOF").git_unknown.as_deref(), Some("pf"));
        assert_eq!(n("cat <<'EOF'\n$(git pf)\nEOF").git_unknown, None);
        // <( ) runs: a gh text value that is one is not data
        assert!(!n("gh pr view 1 --body-file <(git push -f)").stripped);
        // $"..", \u and \U, brace lists
        assert_eq!(n("$\"git\" pf").git_unknown.as_deref(), Some("pf"));
        assert_eq!(n("$'\\u0067it' push").text, "git push");
        assert_eq!(n("$'\\U00000067it' push").text, "git push");
        assert_eq!(n("{rm,-rf,/x}").text, "rm -rf /x");
        assert_eq!(n("gh pr {merge,1}").text, "gh pr merge 1");
        assert_eq!(n("echo \"{a,b}\" ${x,,}").text, "echo {a,b} ${x,,}");
        // a command opened by a grouping or a substitution, git in any case, a nested shell's string
        for c in ["(git pf)", "{ git pf; }", "if git pf; then :; fi", "x=$(git pf)", "echo `git pf`", "GIT pf", "echo \"$(git pf)\"", "env -S 'git pf'"] {
            assert_eq!(n(c).git_unknown.as_deref(), Some("pf"), "{c}");
        }
        assert!(n("bash -c 'g\"i\"t reset --hard'").extra.iter().any(|t| t.contains("git reset --hard")));
        for c in ["echo $(git log -1 --format=%H)", "echo \"$(git status)\"", "x=$(git log -1)", "x=git ls"] {
            assert_eq!(n(c).git_unknown, None, "{c}");
        }
    }

    #[test]
    fn review_918_second_pass() {
        // an arithmetic shift is no heredoc: the next line is still read
        assert!(n("echo $((1<<2))\ng\"i\"t reset --hard").text.contains("git reset --hard"));
        assert!(n("(( n = 1 << 2 ))\ng\"i\"t reset --hard").text.contains("git reset --hard"));
        // a nested shell keeps the quoted newline: the comment ends at it
        for c in ["bash -c 'echo x #\ng\"i\"t reset --hard'", "echo `#'\ng\"i\"t reset --hard\n: #'`", "echo $(#'\ng\"i\"t reset --hard\n: #')\n)"] {
            assert!(n(c).extra.iter().any(|t| t.contains("git reset --hard")), "{c}");
        }
        // a substitution inside double quotes opens a new quoting context
        assert!(normalise("g\"i\"t reset --hard; echo \"$(echo \"'\")\"", &cfg()).is_some());
        assert!(normalise("git commit -m \"$(cat <<'EOF'\nfix: don't\nEOF\n)\"", &cfg()).is_some());
        assert!(normalise("echo \"$(git log -1 --format=\"%s\")\"", &cfg()).is_some());
    }

    #[test]
    fn issue_928_glob_match_reads_star_as_one_component_and_double_star_as_any() {
        assert!(glob_match("ah-engine/test.sh", "ah-engine/test.sh"));
        assert!(!glob_match("ah-engine/test.sh", "ah-engine/test.shx"));
        assert!(!glob_match("ah-engine/test.sh", "x/ah-engine/test.sh"));
        assert!(glob_match("ah-engine/*.sh", "ah-engine/test.sh"));
        assert!(!glob_match("ah-engine/*.sh", "ah-engine/tests/wrapper.sh"));
        assert!(glob_match("ah-engine/**/wrapper.sh", "ah-engine/tests/wrapper.sh"));
        assert!(glob_match("a/t?.sh", "a/t1.sh"));
        assert!(!glob_match("a/t?.sh", "a/t/.sh"));
    }

    #[test]
    fn issue_928_a_script_is_identified_by_its_repo_relative_path_and_bytes() {
        let root = crate::testtmp::path(format!("ah-928id-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&root)); // keep: this test's own scratch dir, named by pid
        let (repo, out) = (root.join("repo"), root.join("out"));
        std::fs::create_dir_all(repo.join("ah-engine")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(repo.join(".git"), "gitdir: x").unwrap();
        std::fs::write(repo.join("ah-engine/test.sh"), "echo hi\n").unwrap();
        std::fs::write(out.join("t.sh"), "echo hi\n").unwrap();
        let id = |p: &str, d: &std::path::Path, max| script_identity(p, &[d.to_path_buf()], None, max, ".git");
        assert_eq!(id("ah-engine/test.sh", &repo, 100), Some(("ah-engine/test.sh".to_string(), b"echo hi\n".to_vec())));
        assert_eq!(id("./test.sh", &repo.join("ah-engine"), 100).map(|x| x.0).as_deref(), Some("ah-engine/test.sh"), "from a subdirectory");
        assert!(id("t.sh", &out, 100).is_none(), "outside any repo");
        assert!(id("ah-engine/test.sh", &repo, 3).is_none(), "over the cap");
        assert!(id("ah-engine/test.sh", &repo, 0).is_none(), "off");
        assert!(script_identity("ah-engine/test.sh", std::slice::from_ref(&repo), None, 100, "").is_none(), "off without the marker");
        std::fs::remove_dir_all(&root).unwrap(); // keep: this test's own scratch dir
    }

    #[test]
    fn wrapper_control_prefixes_keep_command_indices_within_their_segment() {
        let mut cfg = cfg();
        cfg.cmd_keyword_prefixes = vec!["if".into(), "then".into(), "do".into(), "fi".into(), "done".into()];
        cfg = cfg.without_keyword_wrappers();
        cfg.wrapper_grammar = Some(std::sync::Arc::new(Grammar {
            rows: [("sudo".to_string(), WrapperRow { short_req: "u".to_string(), ..WrapperRow::default() })].into(),
            max_cands: 4,
            max_depth: 8,
        }));
        for command in [
            "if true; then sudo touch x; fi",
            "while true; do sudo touch x; done",
            "for f in a b; do sudo touch x; done",
            "case x in x) sudo touch x;; esac",
            "case x in a) echo a;; x) sudo touch x;; esac",
            "case x in a|x) sudo touch x;; esac",
            "case x in a|case) sudo touch x;; esac",
            "case x in a|esac ) sudo touch x;; esac",
            "( case x in x) sudo touch x;; esac )",
            "(case x in x) sudo touch x;; esac)",
            "{ case x in x) sudo touch x;; esac; }",
            "case x in ${x:-a)}) sudo touch x;; esac",
            "case x in esac; case y in y) sudo touch x;; esac",
            "case x in x)sudo touch x;; esac",
            "case x in 'x')sudo touch x;; esac",
            "case x in (x) sudo touch x;; esac",
            "case x in x) case y in y) sudo touch x;; esac;; esac",
            "case x in a) (case y in y) echo y;; esac);; x) sudo touch x;; esac",
            "if true; then sudo --mystery ignored touch x; fi",
        ] {
            let parsed = normalise(command, &cfg).expect(command);
            assert!(parsed.cmds.iter().any(|name| name == "touch"), "{command}");
            assert!(!parsed.cmds.iter().any(|name| cfg.cmd_keyword_prefixes.contains(name)), "{command}");
        }
        for command in [
            "if true; then sudo -u; fi",
            "if true; then sudo >; fi",
            "if true; then sudo --mystery; fi",
            "while true; do sudo -u; done",
            "for f in a; do sudo -u; done",
            "case x in x) sudo -u;; esac",
        ] {
            assert!(normalise(command, &cfg).expect(command).wrapper_unsure, "{command}");
        }
        for command in ["echo case x in 'x)' sudo touch x", "echo 'case x in x) sudo touch x;; esac'"] {
            assert!(!normalise(command, &cfg).expect(command).cmds.iter().any(|name| name == "touch"), "{command}");
        }
    }

    #[test]
    fn deny_readings_keep_only_configured_optional_replacement_operands() {
        let mut cfg = cfg();
        cfg.cmd_wrappers = vec!["wrap".into()];
        cfg.wrapper_grammar = Some(std::sync::Arc::new(Grammar {
            rows: [(
                "wrap".to_string(),
                WrapperRow {
                    short_req: "Ii".into(),
                    repl: vec!["I".into(), "i".into()],
                    repl_optional: "i".into(),
                    repl_default: "{}".into(),
                    ..WrapperRow::default()
                },
            )]
            .into(),
            max_cands: 4,
            max_depth: 8,
        }));
        let words = ["wrap", "-i", "touch", "x"].map(|word| Word { text: word, raw: word });
        let grammar = cfg.wrapper_grammar.as_ref().unwrap();
        let canonical = wrapper_option_end(&words, 0, grammar);
        assert_eq!(canonical.cands.len(), 1);
        assert_eq!(canonical.cands[0].idx, 3);
        assert_eq!(canonical.cands[0].repls, ["touch"]);
        let deny = normalise("wrap -i touch x", &cfg).unwrap();
        assert!(deny.cmds.iter().any(|name| name == "touch"));
        for command in ["wrap -I touch echo x", "wrap -itouch echo x"] {
            let parsed = normalise(command, &cfg).unwrap();
            assert!(parsed.cmds.iter().any(|name| name == "echo"), "{command}");
            assert!(!parsed.cmds.iter().any(|name| name == "touch"), "replacement data: {command}");
        }
    }

    #[test]
    fn privilege_is_a_row_property_and_survives_chains_and_split_payloads() {
        let mut cfg = cfg();
        cfg.cmd_wrappers = vec!["priv".into(), "plain".into(), "split".into()];
        cfg.wrapper_split_append = vec!["split".into()];
        cfg.wrapper_grammar = Some(std::sync::Arc::new(Grammar {
            rows: [
                ("priv".into(), WrapperRow { privileged: true, ..WrapperRow::default() }),
                ("plain".into(), WrapperRow::default()),
                ("split".into(), WrapperRow { short_split: "S".into(), ..WrapperRow::default() }),
            ]
            .into(),
            max_cands: 4,
            max_depth: 8,
        }));
        for command in ["priv touch x", "plain priv touch x", "priv split -S 'touch x'", "split -S 'priv touch x'"] {
            let parsed = normalise(command, &cfg).expect(command);
            assert!(parsed.wrapper_reads.iter().any(|read| read == "touch x"), "{command}");
        }
        for command in ["plain touch x", "split -S 'touch x'"] {
            assert!(normalise(command, &cfg).expect(command).wrapper_reads.is_empty(), "{command}");
        }
    }

    #[test]
    fn a_wrapper_with_one_clean_reading_adds_no_wrapper_read_and_a_bad_duration_is_unsure() {
        let mut cfg = cfg();
        let row = |positional, operand: &str| WrapperRow { short_req: "n".to_string(), positional, operand: operand.to_string(), ..WrapperRow::default() };
        cfg.wrapper_grammar = Some(std::sync::Arc::new(Grammar {
            rows: [("timeout".to_string(), row(1, "duration")), ("nice".to_string(), row(0, ""))].into(),
            max_cands: 4,
            max_depth: 8,
        }));
        cfg.cmd_wrappers = vec!["timeout".into(), "nice".into()];
        for ok in ["timeout 30s cargo test", "timeout 1.5 cargo test", "nice -n 10 cargo build"] {
            let n = normalise(ok, &cfg).unwrap();
            assert!(!n.wrapper_unsure && n.wrapper_reads.is_empty(), "{ok}");
        }
        for bad in ["timeout banana cargo test", "timeout 30x cargo test"] {
            assert!(normalise(bad, &cfg).unwrap().wrapper_unsure, "{bad}");
        }
        assert!(normalise("nice -n", &cfg).is_none_or(|n| n.wrapper_unsure), "nice -n with no value");
    }

    #[test]
    fn wrapper_later_candidates_keep_script_and_devswarm_reads() {
        let mut cfg = cfg();
        cfg.wrapper_grammar = Some(std::sync::Arc::new(Grammar { rows: [("sudo".to_string(), WrapperRow::default())].into(), max_cands: 8, max_depth: 8 }));
        let script = normalise("sudo --mystery ignored bash heavy.sh", &cfg).unwrap();
        assert!(script.scripts.iter().any(|path| path == "heavy.sh"));
        assert!(script.script_reads.iter().any(|read| read == "bash heavy.sh"));
        for tail in ["hivecontrol workspace monitor", "hivecontrol workspace message-parent hello"] {
            let parsed = normalise(&format!("sudo --mystery ignored {tail}"), &cfg).unwrap();
            assert!(parsed.command_reads.iter().any(|read| read == tail), "{tail}");
            assert!(parsed.wrapper_reads.iter().any(|read| read == tail), "{tail}");
        }
    }

    #[test]
    fn wrapper_split_candidates_share_the_total_branch_bound() {
        let mut cfg = cfg();
        cfg.cmd_wrappers = vec!["wrap".to_string()];
        cfg.wrapper_split_append = vec!["wrap".to_string()];
        cfg.wrapper_grammar = Some(std::sync::Arc::new(Grammar {
            rows: [("wrap".to_string(), WrapperRow { short_amb: "x".to_string(), short_split: "S".to_string(), ..WrapperRow::default() })].into(),
            max_cands: 2,
            max_depth: 8,
        }));
        assert!(!normalise("wrap -S 'ls'", &cfg).unwrap().wrapper_unsure);
        assert!(normalise("wrap -x -S 'wrap -x ls echo'", &cfg).unwrap().wrapper_unsure, "the nested split may not restart the two-candidate budget");
    }

    #[test]
    fn wrapper_option_end_in_keeps_the_sites_names_and_missing_row_fallback() {
        let g = Grammar { rows: [("sudo".to_string(), WrapperRow { short_req: "u".to_string(), ..WrapperRow::default() })].into(), max_cands: 4, max_depth: 8 };
        let names = vec!["outer".to_string(), "inner".to_string()];
        let words = ["outer", "--unknown", "inner", "-z", "sudo", "-u", "bob", "ls"];
        let words: Vec<Word> = words.iter().map(|word| Word { text: word, raw: word }).collect();
        let parsed = wrapper_option_end_in(&words, 0, &g, Some(&names), false, &[]);
        assert!(!parsed.overflow);
        assert_eq!(parsed.cands.len(), 1);
        assert_eq!(parsed.cands[0].idx, 4, "sudo has a row but is outside this site's names");
        assert_eq!(parsed.cands[0].chain, ["outer", "inner"]);
        assert!(parsed.cands[0].opts.is_empty(), "missing rows skip dash words without forking");
    }

    #[test]
    fn issue_928_a_wrapper_options_value_is_no_command() {
        let mut c = cfg();
        c.cmd_wrappers = vec!["sudo".into(), "env".into(), "timeout".into()];
        c.wrapper_opts = vec![("sudo".into(), vec!["-u".into(), "-g".into()]), ("env".into(), vec!["-u".into()]), ("timeout".into(), vec!["-s".into()])];
        let u = |t: &str| normalise(t, &c).map(|n| (n.unknown_cmds, n.opt_skips)).unwrap();
        assert_eq!(u("sudo -u deploy ls"), (vec![], 1));
        assert_eq!(u("sudo -g a -u b ls"), (vec![], 2));
        assert_eq!(u("env -u X ls"), (vec![], 1));
        assert_eq!(u("timeout -s KILL 30 ls"), (vec![], 1));
        // an option not in the list takes no value: its next word is the command, and an unknown one is still reported
        assert_eq!(u("sudo -E zzz"), (vec!["zzz".to_string()], 0));
        // the value is skipped, the command behind it is still read
        assert_eq!(u("sudo -u deploy zzz"), (vec!["zzz".to_string()], 1));
        let mut none = c.clone();
        none.wrapper_opts.clear();
        assert_eq!(normalise("sudo -u deploy ls", &none).map(|n| n.unknown_cmds).unwrap(), vec!["deploy".to_string()]);
    }

    /// #928 (Codex review): the value of a split option (`env -S './x.sh'`) is a command line: a script it names is read as one.
    #[test]
    fn issue_928_a_split_string_value_is_read_as_a_command_line() {
        let mut c = cfg();
        c.wrapper_opts = vec![("env".into(), vec!["-u".into(), "-S".into()])];
        c.wrapper_split_opts = vec![("env".into(), vec!["-S".into()])];
        let s = |t: &str| normalise(t, &c).map(|n| n.scripts).unwrap();
        assert_eq!(s("env -S ./x.sh"), ["./x.sh"]);
        assert_eq!(s("env -S./x.sh"), ["./x.sh"]);
        assert_eq!(s("env -S 'FOO=1 ./x.sh'"), ["./x.sh"]);
        assert!(s("env -S 'echo hi'").is_empty());
        assert!(s("env -u ./x.sh ls").is_empty(), "an option that is no split option still only skips its value");
        let mut off = c.clone();
        off.wrapper_split_opts.clear();
        assert!(normalise("env -S ./x.sh", &off).unwrap().scripts.is_empty());
    }

    /// #969 review: the commands of a split option's value (`env -S '..'`) are the call's own (engine-unlisted reads them), as a
    /// shell's code is; a quoted argument with a space is still text.
    #[test]
    fn issue_969_a_split_string_value_keeps_its_commands() {
        let mut c = cfg();
        c.wrapper_opts = vec![("env".into(), vec!["-u".into(), "-S".into()])];
        c.wrapper_split_opts = vec![("env".into(), vec!["-S".into()])];
        let cmds_in = |t: &str, c: &Cfg| normalise(t, c).map(|n| n.cmds).unwrap();
        assert_eq!(cmds_in("env --split-string='FOO=1 ah-engine agents stop x'", &c), Vec::<String>::new(), "--split-string is no split option here");
        c.wrapper_split_opts = vec![("env".into(), vec!["-S".into(), "--split-string".into()])];
        assert_eq!(cmds_in("env --split-string='FOO=1 ah-engine agents stop x'", &c), ["ah-engine"]);
        let cmds = |t: &str| cmds_in(t, &c);
        assert_eq!(cmds("env -S 'ah-engine agents stop x'"), ["ah-engine"]);
        assert_eq!(cmds("env -S'ah-engine agents stop x'"), ["ah-engine"], "the value attached");
        // true negatives: a quoted mention is no command, and an option that is no split option only skips its value
        assert_eq!(cmds("pgrep -f 'ah-engine serve'"), ["pgrep"]);
        assert_eq!(cmds("env -u 'ah-engine x' ls"), ["ls"]);
        let mut off = c.clone();
        off.wrapper_split_opts.clear();
        assert!(!normalise("env -S 'ah-engine agents stop x'", &off).unwrap().cmds.contains(&"ah-engine".to_string()));
    }

    #[test]
    fn issue_928_a_tool_in_a_project_local_dir_inside_the_repo_is_known() {
        let root = crate::testtmp::path(format!("ah-928-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&root)); // keep: this test's own scratch dir, named by pid
        let (repo, other) = (root.join("repo"), root.join("other"));
        let bin = repo.join(".venv/bin");
        let sub = repo.join("pkg/src");
        for d in [&bin, &sub, &other.join(".venv/bin")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(repo.join(".git"), "gitdir: x").unwrap();
        for p in [bin.join("mytool"), other.join(".venv/bin/mytool")] {
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        std::os::unix::fs::symlink(other.join(".venv/bin/mytool"), bin.join("escape")).unwrap();
        std::fs::write(bin.join("plain"), "x").unwrap(); // not executable
        let l = vec![".venv/bin".to_string()];
        let t = |name: &str, d: &std::path::Path| local_tool(name, &[d.to_path_buf()], &l, ".git").is_some();
        assert!(t("mytool", &repo), "in the repo root");
        assert!(t("mytool", &sub), "from a subdirectory, up to the repo root");
        assert!(!t("mytool", &other), "outside any repo");
        assert!(!t("escape", &repo), "a symlink that leaves the repo");
        assert!(!t("plain", &repo), "not executable");
        assert!(!t("absent", &repo));
        assert!(local_tool("mytool", std::slice::from_ref(&repo), &[], ".git").is_none(), "off without the list");
        assert!(local_tool("mytool", std::slice::from_ref(&repo), &l, "").is_none(), "off without the marker");
        assert!(local_tool("../x", std::slice::from_ref(&repo), &l, ".git").is_none(), "a path is no tool name");
        std::fs::remove_dir_all(&root).unwrap(); // keep: this test's own scratch dir
    }
}
