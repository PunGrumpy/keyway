use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::mem;
use std::path::{Component, Path, PathBuf};

use crate::label;

/// ssh's include limit; the root file is depth 0.
const MAX_DEPTH: usize = 16;

/// A literal `Host` token: the alias you type, and the only thing keyway ever passes to `ssh`.
///
/// Invariant: non-empty, no whitespace, no `*` or `?`, not negated with `!`, nothing [`printable`]
/// would change and no U+FFFD, which stands for bytes that were not UTF-8. Only the config
/// walker builds one, so free text such as the query can never reach `ssh -G` (which "resolves"
/// any string to defaults and exits 0) or `exec`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Host(String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// ENV column: the label of the included file the host is in (see `label::env_label`), or
    /// `""` for hosts written directly in `~/.ssh/config`.
    pub env: String,
    /// HOST column: the first literal on the `Host` line that no earlier line listed, or else
    /// the line's first literal when no row has that name yet.
    pub host: Host,
    /// WHAT column: the `#` comment on the line directly above the `Host` line, else `""`.
    pub what: String,
    pub(crate) aliases: Vec<String>,
    /// The first `HostName` written inside this row's own `Host` block, as written. A value that
    /// only `Host *`, another pattern or a `Match` block gives is not here: it is not searched.
    pub(crate) hostname: Option<String>,
    /// The first `User` written inside this row's own `Host` block, the same way.
    pub(crate) user: Option<String>,
    /// Where a `RemoteCommand` in this row's own block hops next: the part after `@` of its
    /// first `user@target` word, as in `sudo ssh -t root@10.0.0.5` on a bastion.
    pub(crate) hop: Option<String>,
}

#[derive(Debug)]
pub struct Loaded {
    /// Rows in ssh's read order: lines in file order, each `Include` expanded in place, glob
    /// matches in byte order (`10.conf` before `9.conf`). No two rows have the same name.
    pub entries: Vec<Entry>,
    /// What cost rows, or names a host ssh will not reach by that name, without stopping the run.
    pub warnings: Vec<Warning>,
    /// How many files an `Include` led to and were read; the root file is not counted.
    pub included: usize,
}

#[derive(Debug, thiserror::Error)]
#[error("cannot read {}: {source}", shown(.path))]
pub struct LoadError {
    path: PathBuf,
    source: io::Error,
}

#[derive(Debug, thiserror::Error)]
pub enum Warning {
    #[error("{}: skipped, {source}", shown(.path))]
    Unreadable { path: PathBuf, source: io::Error },
    #[error("{}: skipped, Include nested deeper than {MAX_DEPTH} levels", shown(.path))]
    TooDeep { path: PathBuf },
    #[error("{}: skipped, include cycle", shown(.path))]
    Cycle { path: PathBuf },
    #[error("Include {}: skipped, {}", printable(.arg), printable(.reason))]
    BadInclude { arg: String, reason: String },
    /// A name ssh does not use as written. Its row stays, and it is still what `ssh` is given.
    #[error("Host {name}: {reason}; {fix}")]
    BadHost {
        name: Host,
        reason: String,
        fix: String,
    },
}

pub fn config_path(home: &Path) -> PathBuf {
    home.join(".ssh").join("config")
}

/// Read `<home>/.ssh/config` and every file it includes, in ssh's order. Errs only when the root
/// file is unreadable.
pub fn load(home: &Path) -> Result<Loaded, LoadError> {
    Walk::new(home, &|name| std::env::var_os(name)).root()
}

impl Entry {
    /// Every name on the `Host` line that this row stands for: the one shown first, then the
    /// other literals, which are searchable and also reach the same host.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.host.as_str()).chain(self.aliases.iter().map(String::as_str))
    }
}

impl Host {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn literal(token: &str) -> Option<Host> {
        let literal = !token.is_empty()
            && !token.starts_with('!')
            && !token.contains(['*', '?'])
            && !token.contains(|c: char| {
                c.is_whitespace() || c == char::REPLACEMENT_CHARACTER || hides(c)
            });
        literal.then(|| Host(token.to_owned()))
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An `Include` inside a `Host` block. ssh applies the files it names only to the hosts that block
/// matches.
struct Scope {
    block: Vec<String>,
    include: String,
    warned: bool,
}

struct Walk<'a> {
    home: &'a Path,
    var: &'a dyn Fn(&str) -> Option<OsString>,
    seen: HashSet<String>,
    rows: HashSet<String>,
    bad: HashSet<Host>,
    chain: Vec<PathBuf>,
    /// Files whose Includes lead back to an open file or too deep. ssh refuses such a config
    /// whole, so each is read once: files that all include each other have factorially many paths.
    looping: HashSet<PathBuf>,
    scopes: Vec<Scope>,
    out: Loaded,
}

impl<'a> Walk<'a> {
    fn new(home: &'a Path, var: &'a dyn Fn(&str) -> Option<OsString>) -> Walk<'a> {
        Walk {
            home,
            var,
            seen: HashSet::new(),
            rows: HashSet::new(),
            bad: HashSet::new(),
            chain: Vec::new(),
            looping: HashSet::new(),
            scopes: Vec::new(),
            out: Loaded {
                entries: Vec::new(),
                warnings: Vec::new(),
                included: 0,
            },
        }
    }

    fn root(mut self) -> Result<Loaded, LoadError> {
        let path = config_path(self.home);
        let text = match read(&path) {
            Ok(text) => text,
            Err(source) => return Err(LoadError { path, source }),
        };
        self.lines(&path, &text, "", 0);
        Ok(self.out)
    }

    fn included(&mut self, path: &Path, depth: usize) {
        if depth > MAX_DEPTH {
            let path = path.to_path_buf();
            self.looping.extend(self.chain.iter().cloned());
            self.out.warnings.push(Warning::TooDeep { path });
            return;
        }
        if self.chain.iter().any(|open| open == path) {
            let path = path.to_path_buf();
            self.looping.extend(self.chain.iter().cloned());
            self.out.warnings.push(Warning::Cycle { path });
            return;
        }
        if self.looping.contains(path) {
            return;
        }
        let text = match read(path) {
            Ok(text) => text,
            Err(source) => {
                let path = path.to_path_buf();
                self.out.warnings.push(Warning::Unreadable { path, source });
                return;
            }
        };
        self.out.included += 1;
        let env = printable(&label::env_label(
            path,
            text.lines().next().unwrap_or_default(),
        ));
        self.lines(path, &text, &env, depth);
    }

    fn lines(&mut self, path: &Path, text: &str, env: &str, depth: usize) {
        self.chain.push(path.to_path_buf());
        let mut what = "";
        // The first line of a comment block that follows a blank line heads the hosts after it
        // that have no comment of their own. It stops at a blank line, or at a host whose own
        // comment is not part of that block, so a comment meant for one host stays with it.
        let mut heading = "";
        let mut after_blank = false;
        let mut in_heading_block = false;
        // The row this file's current `Host` block added, if it added one.
        let mut row = None;
        let mut block = None;
        for line in text.lines() {
            if line.trim().is_empty() {
                (what, heading, after_blank) = ("", "", true);
                continue;
            }
            let starts_block = mem::take(&mut after_blank);
            match classify(line) {
                Line::Comment(comment) => {
                    if starts_block {
                        heading = comment;
                    }
                    if what.is_empty() {
                        in_heading_block = starts_block;
                    }
                    what = comment;
                    continue;
                }
                Line::Include(args) => {
                    let scope = block.clone().map(|block| Scope {
                        block,
                        include: args.join(" "),
                        warned: false,
                    });
                    let scoped = scope.is_some();
                    self.scopes.extend(scope);
                    for arg in &args {
                        for file in self.expand(arg) {
                            self.included(&file, depth + 1);
                        }
                    }
                    if scoped {
                        self.scopes.pop();
                    }
                }
                Line::Host(tokens) => {
                    if what.is_empty() {
                        what = heading;
                    } else if !in_heading_block {
                        heading = "";
                    }
                    row = self.host(&tokens, what, env);
                    block = Some(tokens);
                }
                Line::Match => (row, block) = (None, None),
                Line::HostName(value) => {
                    if let Some(entry) = row.and_then(|row| self.out.entries.get_mut(row)) {
                        entry.hostname.get_or_insert(value);
                    }
                }
                Line::User(value) => {
                    if let Some(entry) = row.and_then(|row| self.out.entries.get_mut(row)) {
                        entry.user.get_or_insert(value);
                    }
                }
                Line::RemoteCommand(hop) => {
                    if let Some(entry) = row.and_then(|row| self.out.entries.get_mut(row))
                        && entry.hop.is_none()
                    {
                        entry.hop = hop;
                    }
                }
                Line::Other => {}
            }
            what = "";
        }
        self.chain.pop();
    }

    fn expand(&mut self, arg: &str) -> Vec<PathBuf> {
        let Some(pattern) = self.pattern(arg) else {
            return Vec::new();
        };
        let paths = match glob::glob(&pattern) {
            Ok(paths) => paths,
            Err(error) => {
                let (arg, reason) = (arg.to_owned(), error.to_string());
                self.out.warnings.push(Warning::BadInclude { arg, reason });
                return Vec::new();
            }
        };
        let mut files: Vec<PathBuf> = Vec::new();
        for found in paths {
            match found {
                Ok(path) if path.is_file() && !is_hidden(&pattern, &path) => files.push(path),
                Ok(_) => {}
                Err(error) => {
                    let path = error.path().to_path_buf();
                    let source = io::Error::from(error);
                    self.out.warnings.push(Warning::Unreadable { path, source });
                }
            }
        }
        // ssh sorts whole paths, so `a-b/x` comes before `a/x`; glob sorts one directory at a time.
        files.sort_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
        files
    }

    /// ssh resolves a relative `Include` against `~/.ssh`, never the including file's directory.
    fn pattern(&mut self, arg: &str) -> Option<String> {
        let home = glob::Pattern::escape(&self.home.to_string_lossy());
        let mut rest = arg;
        let mut pattern = String::new();
        if let Some(after) = rest.strip_prefix('~')
            && (after.is_empty() || after.starts_with('/'))
        {
            pattern.push_str(&home);
            rest = after;
        }
        while let Some(c) = rest.chars().next() {
            if let Some(after) = rest.strip_prefix("%%") {
                pattern.push('%');
                rest = after;
            } else if let Some(after) = rest.strip_prefix("%d") {
                pattern.push_str(&home);
                rest = after;
            } else if let Some(after) = rest.strip_prefix('%') {
                return match after.chars().next() {
                    Some(token) => self.bad_include(arg, format!("%{token} is not supported")),
                    None => self.bad_include(arg, "a lone % at the end".to_owned()),
                };
            } else if let Some(after) = rest.strip_prefix("${") {
                let Some((name, after)) = after.split_once('}') else {
                    return self.bad_include(arg, "unterminated ${".to_owned());
                };
                let Some(value) = (self.var)(name) else {
                    return self.bad_include(arg, format!("${{{name}}} is not set"));
                };
                pattern.push_str(&value.to_string_lossy());
                rest = after;
            } else if let Some(escaped) = rest.strip_prefix('\\').and_then(|r| r.chars().next()) {
                pattern.push_str(&glob::Pattern::escape(escaped.encode_utf8(&mut [0; 4])));
                rest = &rest[1 + escaped.len_utf8()..];
            } else {
                pattern.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
        // To ssh `**` is `*`; to glob it crosses directories, or is an error.
        while pattern.contains("**") {
            pattern = pattern.replace("**", "*");
        }
        if pattern.starts_with('/') {
            Some(pattern)
        } else {
            Some(format!("{home}/.ssh/{pattern}"))
        }
    }

    fn bad_include(&mut self, arg: &str, reason: String) -> Option<String> {
        let arg = arg.to_owned();
        self.out.warnings.push(Warning::BadInclude { arg, reason });
        None
    }

    fn in_scope(&mut self, name: &Host) -> bool {
        let closed = self
            .scopes
            .iter_mut()
            .find(|scope| !applies(&scope.block, name.as_str()));
        let Some(scope) = closed else {
            return true;
        };
        if !mem::replace(&mut scope.warned, true) {
            let arg = scope.include.clone();
            let reason = format!(
                "ssh reads it only for the Host line above it, so {name} never matches; move it above the first Host"
            );
            self.out.warnings.push(Warning::BadInclude { arg, reason });
        }
        false
    }

    fn judge(&mut self, name: &Host, tokens: &[String]) {
        let rename = || "give it another name".to_owned();
        let (reason, fix) = match looked_up(name.as_str()) {
            None => ("ssh finds no host to connect to in it".to_owned(), rename()),
            Some(host) => {
                if let Some(reason) = refused(host) {
                    (reason, rename())
                } else if host == name.as_str()
                    || applies(tokens, host) && self.scopes.iter().all(|s| applies(&s.block, host))
                {
                    return;
                } else {
                    (
                        format!(
                            "ssh looks up {host} instead, so the settings under this name are not used"
                        ),
                        format!("name it {host}, and set User and Port under it"),
                    )
                }
            }
        };
        if self.bad.insert(name.clone()) {
            let name = name.clone();
            let warning = Warning::BadHost { name, reason, fix };
            self.out.warnings.push(warning);
        }
    }

    /// The index of the row this `Host` line adds. The row is named after the line's first
    /// literal no earlier line used, or else its first literal if no row has that name yet, so a
    /// name an earlier line kept only as an alias still gets its own row. `None` when neither
    /// holds.
    fn host(&mut self, tokens: &[String], what: &str, env: &str) -> Option<usize> {
        let mut literals: Vec<Host> = tokens.iter().filter_map(|t| Host::literal(t)).collect();
        literals.retain(|name| applies(tokens, name.as_str()) && self.in_scope(name));
        for name in &literals {
            self.judge(name, tokens);
        }
        let host = literals
            .iter()
            .find(|literal| !self.seen.contains(literal.as_str()))
            .or_else(|| {
                literals
                    .first()
                    .filter(|first| !self.rows.contains(first.as_str()))
            })
            .cloned()?;
        self.rows.insert(host.0.clone());
        let mut aliases: Vec<String> = Vec::new();
        for literal in &literals {
            self.seen.insert(literal.0.clone());
            if *literal != host && !aliases.iter().any(|alias| alias == literal.as_str()) {
                aliases.push(literal.0.clone());
            }
        }
        self.out.entries.push(Entry {
            env: env.to_owned(),
            host,
            what: printable(what),
            aliases,
            hostname: None,
            user: None,
            hop: None,
        });
        Some(self.out.entries.len() - 1)
    }
}

/// The host name ssh takes from its destination argument, which is what it compares with `Host`
/// lines: the part after the last `@`, or the host of an `ssh://` URI. `None` when there is none.
/// A port that is not a number may be the name of a service, so it is let through.
fn looked_up(name: &str) -> Option<&str> {
    let host = if let Some(uri) = name.strip_prefix("ssh://") {
        let address = match uri.split_once('@') {
            Some((user, _)) if user.is_empty() || user.starts_with(';') => return None,
            Some((_, address)) => address,
            None => uri,
        };
        let end = address.find([':', '/']).unwrap_or(address.len());
        let (host, rest) = address.split_at(end);
        let (port, path) = match rest.strip_prefix(':') {
            Some(rest) => rest.split_once('/').map_or((rest, ""), |(port, path)| {
                // `a2port` turns an empty port away only when a slash follows it.
                (if port.is_empty() { "0" } else { port }, path)
            }),
            None => ("", rest.strip_prefix('/').unwrap_or_default()),
        };
        let is_number = !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit());
        let is_no_port = is_number && !port.parse::<u16>().is_ok_and(|port| port > 0);
        if is_no_port || !path.is_empty() || !is_domain(host) {
            return None;
        }
        host.strip_suffix('.').unwrap_or(host)
    } else {
        match name.rsplit_once('@') {
            Some(("", _)) => return None,
            Some((_, host)) => host,
            None => name,
        }
    };
    (!host.is_empty()).then_some(host)
}

/// OpenSSH's `valid_domain`, which only the host of a URI has to pass.
fn is_domain(host: &str) -> bool {
    host.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && !host.contains("..")
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

/// Why ssh refuses `host`, by OpenSSH's `valid_hostname`. 9.6 brought the check, and 10.0 added the
/// comma. It also refuses spaces and control characters, which no [`Host`] has.
fn refused(host: &str) -> Option<String> {
    if host.starts_with('-') {
        return Some("OpenSSH 9.6 and later refuse a host name that starts with -".to_owned());
    }
    let (since, c) = match host.chars().find(|&c| "'`\"$\\;&<>|(){}".contains(c)) {
        Some(c) => ("9.6", c),
        None => ("10.0", host.chars().find(|&c| c == ',')?),
    };
    Some(format!(
        "OpenSSH {since} and later refuse a host name with {c} in it"
    ))
}

/// Whether a wildcard in `pattern` matched a leading dot, which ssh asks to be written out. glob's
/// own `require_literal_leading_dot` also hides the files of a pattern that does write it, as in
/// `.work*`, and panics on a file name that is not UTF-8.
fn is_hidden(pattern: &str, path: &Path) -> bool {
    let starts = |part: Component<'_>| part.as_os_str().as_encoded_bytes().starts_with(b".");
    let pattern = Path::new(pattern).components();
    pattern
        .zip(path.components())
        .any(|(wanted, found)| starts(found) && !starts(wanted))
}

fn applies(tokens: &[String], name: &str) -> bool {
    let mut applies = false;
    for token in tokens {
        match token.strip_prefix('!') {
            Some(negated) if matches(negated.as_bytes(), name.as_bytes()) => return false,
            Some(_) => {}
            None => applies |= matches(token.as_bytes(), name.as_bytes()),
        }
    }
    applies
}

/// ssh's pattern match, byte by byte: `*` is any run, `?` any one byte.
fn matches(pattern: &[u8], name: &[u8]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star = None;
    while n < name.len() {
        match pattern.get(p) {
            Some(b'*') => {
                p += 1;
                star = Some((p, n));
            }
            Some(&c) if c == b'?' || c == name[n] => (p, n) = (p + 1, n + 1),
            _ => match star {
                Some((after, from)) => {
                    star = Some((after, from + 1));
                    (p, n) = (after, from + 1);
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

#[derive(Debug, PartialEq, Eq)]
enum Line<'a> {
    Comment(&'a str),
    Include(Vec<String>),
    Host(Vec<String>),
    Match,
    HostName(String),
    User(String),
    RemoteCommand(Option<String>),
    Other,
}

/// What separates words to ssh. Other Unicode spaces are part of a word.
const BLANK: [char; 3] = [' ', '\t', '\r'];

fn classify(line: &str) -> Line<'_> {
    if let Some(comment) = line.trim().strip_prefix('#') {
        return Line::Comment(comment.trim_start_matches(' '));
    }
    let line = line
        .trim_end_matches(|c| BLANK.contains(&c) || c == '\u{c}')
        .trim_start_matches(BLANK);
    let quoted = line.strip_prefix('"').and_then(|rest| rest.split_once('"'));
    let (keyword, rest) = if let Some((keyword, rest)) = quoted {
        (keyword, rest.trim_start_matches(BLANK))
    } else {
        let end = line.find(|c| BLANK.contains(&c) || c == '=');
        let (keyword, rest) = line.split_at(end.unwrap_or(line.len()));
        let rest = rest.trim_start_matches(BLANK);
        let rest = rest.strip_prefix('=').unwrap_or(rest);
        (keyword, rest.trim_start_matches(BLANK))
    };
    if keyword.eq_ignore_ascii_case("host") {
        Line::Host(arguments(rest))
    } else if keyword.eq_ignore_ascii_case("include") {
        Line::Include(arguments(rest))
    } else if keyword.eq_ignore_ascii_case("match") {
        Line::Match
    } else if keyword.eq_ignore_ascii_case("hostname") {
        arguments(rest)
            .into_iter()
            .next()
            .map_or(Line::Other, Line::HostName)
    } else if keyword.eq_ignore_ascii_case("remotecommand") {
        Line::RemoteCommand(rest.split_whitespace().find_map(|word| {
            let (_, target) = word.rsplit_once('@')?;
            (!target.is_empty()).then(|| target.to_owned())
        }))
    } else if keyword.eq_ignore_ascii_case("user") {
        arguments(rest)
            .into_iter()
            .next()
            .map_or(Line::Other, Line::User)
    } else {
        Line::Other
    }
}

/// Splits as ssh does: `"` and `'` group, and `\` escapes a quote, a backslash or, outside quotes, a
/// space.
fn arguments(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut token = String::new();
    let mut begun = false;
    let mut quote = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '#' if !begun => break,
            ' ' | '\t' if quote.is_none() => {
                if begun {
                    args.push(mem::take(&mut token));
                    begun = false;
                }
                continue;
            }
            '"' | '\'' if quote.is_none() => quote = Some(c),
            c if quote == Some(c) => quote = None,
            '\\' => {
                let escaped = chars.next_if(|&next| {
                    matches!(next, '"' | '\'' | '\\') || (next == ' ' && quote.is_none())
                });
                token.push(escaped.unwrap_or(c));
            }
            c => token.push(c),
        }
        begun = true;
    }
    if begun {
        args.push(token);
    }
    args
}

/// Turns every control character into a space, so text from the config or from ssh cannot drive
/// a terminal when it is shown. Bidi embeddings, overrides, isolates and marks, line and
/// paragraph separators, the zero-width space and the BOM become spaces too, so a line cannot
/// reorder or hide itself and pass for another host. The joiners stay: emoji and Indic scripts
/// need them. For display only: what reaches `ssh` is the text as written.
pub fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if hides(c) { ' ' } else { c })
        .collect()
}

fn hides(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{200b}'
                | '\u{61c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
        )
}

pub(crate) fn shown(path: &Path) -> String {
    printable(&path.to_string_lossy())
}

fn read(path: &Path) -> io::Result<String> {
    let bytes = fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
}

#[cfg(test)]
mod tests {
    use test_case::test_case;

    use super::*;

    fn host_line(args: &[&str]) -> Line<'static> {
        Line::Host(args.iter().map(|a| a.to_string()).collect())
    }

    #[test]
    fn classify_accepts_ssh_syntax() {
        assert_eq!(classify("Host a b"), host_line(&["a", "b"]));
        assert_eq!(classify("host=a"), host_line(&["a"]));
        assert_eq!(classify("\tHOST\ta"), host_line(&["a"]));
        assert_eq!(classify("  Host a # note b"), host_line(&["a"]));
        assert_eq!(classify("Host a\r"), host_line(&["a"]));
        assert_eq!(
            classify("  #  indented note  "),
            Line::Comment("indented note")
        );
        assert_eq!(classify("##  x"), Line::Comment("#  x"));
        assert_eq!(classify("Match host x"), Line::Match);
        assert_eq!(classify("HostName"), Line::Other);
        assert_eq!(classify(""), Line::Other);
    }

    #[test]
    fn printable_text_has_no_control_character_left() {
        assert_eq!(printable("ssh -- web-1"), "ssh -- web-1");
        assert_eq!(
            printable("a\u{1b}[31mb\u{7}c\rd\u{7f}e\u{9b}f\tg"),
            "a [31mb c d e f g"
        );
        assert_eq!(
            printable("ก็ 日本"),
            "ก็ 日本",
            "only control characters change"
        );
    }

    #[test]
    fn printable_text_cannot_reorder_or_hide_itself() {
        let hidden = ('\u{202a}'..='\u{202e}')
            .chain('\u{2066}'..='\u{2069}')
            .chain([
                '\u{200b}', '\u{200e}', '\u{200f}', '\u{2028}', '\u{2029}', '\u{feff}',
            ]);
        for c in hidden {
            assert_eq!(
                printable(&format!("a{c}b")),
                "a b",
                "U+{:04X}",
                u32::from(c)
            );
        }
        assert_eq!(
            printable("👩\u{200d}💻 क्\u{200c}ष"),
            "👩\u{200d}💻 क्\u{200c}ष",
            "joiners shape emoji and Indic text"
        );
    }

    #[test]
    fn literal_rejects_patterns_and_negation() {
        assert!(Host::literal("web-1").is_some());
        for token in [
            "", "*", "web-?", "*.corp", "!neg", "a b", "a\u{1b}b", "a\u{7}b",
        ] {
            assert!(Host::literal(token).is_none(), "{token:?}");
        }
    }

    #[test]
    fn classify_groups_quotes_and_keeps_empty_arguments() {
        assert_eq!(classify("Host \"a b\" c"), host_line(&["a b", "c"]));
        assert_eq!(classify("Host a \"\" b"), host_line(&["a", "", "b"]));
        assert_eq!(classify("Host a#b"), host_line(&["a#b"]));
        assert_eq!(classify("Host = a"), host_line(&["a"]));
        assert_eq!(classify("Host"), host_line(&[]));
        assert_eq!(
            classify("Include a/*.conf \"b c\""),
            Line::Include(vec!["a/*.conf".to_owned(), "b c".to_owned()])
        );
    }

    #[test]
    fn expand_resolves_relative_against_dot_ssh() {
        let home = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/home");
        let var = |_: &str| None;
        let mut walk = Walk::new(&home, &var);
        let names: Vec<_> = walk
            .expand("config.d/*.conf")
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "10-lab.conf",
                "15-new.conf",
                "20-old.conf",
                "30-nocomment.conf",
                "40-crlf.conf",
                "9-late.conf"
            ]
        );
        assert!(walk.expand("config.d/nothing-*.conf").is_empty());
        assert!(
            walk.expand("config.d").is_empty(),
            "directories are not files"
        );
        assert_eq!(
            walk.expand("config.d/.hidden.conf").len(),
            1,
            "a name that spells out the dot still matches"
        );
        assert!(walk.out.warnings.is_empty());
    }

    #[test]
    fn expand_substitutes_tokens_without_touching_the_environment() {
        let var = |name: &str| (name == "KEYWAY_X").then(|| OsString::from("/x"));
        let mut walk = Walk::new(Path::new("/h"), &var);
        let mut pattern = |arg: &str| walk.pattern(arg);
        assert_eq!(pattern("${KEYWAY_X}/a").as_deref(), Some("/x/a"));
        assert_eq!(pattern("%d/b").as_deref(), Some("/h/b"));
        assert_eq!(pattern("%%c").as_deref(), Some("/h/.ssh/%c"));
        assert_eq!(pattern("~/d").as_deref(), Some("/h/d"));
        assert_eq!(pattern("~").as_deref(), Some("/h"));
        assert_eq!(pattern("~other/e").as_deref(), Some("/h/.ssh/~other/e"));
        assert_eq!(pattern("/etc/f").as_deref(), Some("/etc/f"));
        assert_eq!(
            pattern("config.d/*.conf").as_deref(),
            Some("/h/.ssh/config.d/*.conf")
        );
        assert_eq!(pattern("${UNSET}/g"), None);
        assert_eq!(pattern("${OPEN"), None);
        let reasons: Vec<_> = walk
            .out
            .warnings
            .iter()
            .map(|warning| warning.to_string())
            .collect();
        assert_eq!(
            reasons,
            [
                "Include ${UNSET}/g: skipped, ${UNSET} is not set",
                "Include ${OPEN: skipped, unterminated ${",
            ]
        );
    }

    #[test]
    fn home_is_escaped_so_brackets_are_not_a_glob_class() {
        let var = |_: &str| None;
        let mut walk = Walk::new(Path::new("/h[1]"), &var);
        assert_eq!(walk.pattern("~/x").as_deref(), Some("/h[[]1[]]/x"));
    }

    #[test]
    fn a_percent_token_keyway_cannot_expand_skips_the_include_with_a_warning() {
        let var = |_: &str| None;
        let mut walk = Walk::new(Path::new("/h"), &var);
        assert_eq!(walk.pattern("hosts/%h.conf"), None);
        assert_eq!(walk.pattern("%u/x"), None);
        assert_eq!(walk.pattern("tail%"), None);
        assert_eq!(walk.pattern("%%h").as_deref(), Some("/h/.ssh/%h"));
        let reasons: Vec<_> = walk
            .out
            .warnings
            .iter()
            .map(|warning| warning.to_string())
            .collect();
        assert_eq!(
            reasons,
            [
                "Include hosts/%h.conf: skipped, %h is not supported",
                "Include %u/x: skipped, %u is not supported",
                "Include tail%: skipped, a lone % at the end",
            ]
        );
    }

    #[test]
    fn host_line_adds_one_row_and_keeps_the_other_names_as_aliases() {
        let var = |_: &str| None;
        let mut walk = Walk::new(Path::new("/h"), &var);
        let tokens = |line: &str| match classify(line) {
            Line::Host(tokens) => tokens,
            other => panic!("not a Host line: {other:?}"),
        };
        walk.host(&tokens("Host *.corp a b a !c d?"), "what", "ENV");
        walk.host(&tokens("Host b c"), "", "ENV");
        walk.host(&tokens("Host a b c"), "", "ENV");
        let rows: Vec<_> = walk
            .out
            .entries
            .iter()
            .map(|e| (e.host.as_str(), e.aliases.as_slice()))
            .collect();
        assert_eq!(
            rows,
            [
                ("a", ["b".to_owned()].as_slice()),
                ("c", ["b".to_owned()].as_slice())
            ]
        );
    }

    #[test_case(&["Host app1 bastion", "Host bastion"] => vec!["app1: bastion", "bastion"]; "a name an earlier line used only as an alias gets its own row")]
    #[test_case(&["Host a b", "Host a b"] => vec!["a: b"]; "a repeated line adds nothing")]
    #[test_case(&["Host a b", "Host b a"] => vec!["a: b", "b: a"]; "the same names in another order name a second row")]
    #[test_case(&["Host bastion", "Host bastion app1"] => vec!["bastion", "app1: bastion"]; "a later line keeps an earlier row's name as an alias")]
    #[test_case(&["Host a", "Host a"] => vec!["a"]; "a repeated single name")]
    fn which_host_line_adds_a_row(lines: &[&str]) -> Vec<String> {
        let var = |_: &str| None;
        let mut walk = Walk::new(Path::new("/h"), &var);
        walk.lines(Path::new("/h/.ssh/config"), &lines.join("\n"), "", 0);
        walk.out
            .entries
            .iter()
            .map(|e| {
                if e.aliases.is_empty() {
                    e.host.to_string()
                } else {
                    format!("{}: {}", e.host, e.aliases.join(" "))
                }
            })
            .collect()
    }

    #[test]
    fn names_lead_with_the_shown_host_and_keep_the_aliases_in_line_order() {
        let var = |_: &str| None;
        let mut walk = Walk::new(Path::new("/h"), &var);
        let tokens = |line: &str| match classify(line) {
            Line::Host(tokens) => tokens,
            other => panic!("not a Host line: {other:?}"),
        };
        walk.host(&tokens("Host web web.corp *.corp web2"), "", "");
        walk.host(&tokens("Host solo"), "", "");
        let names: Vec<Vec<&str>> = walk
            .out
            .entries
            .iter()
            .map(|e| e.names().collect())
            .collect();
        assert_eq!(names, [vec!["web", "web.corp", "web2"], vec!["solo"]]);
    }

    fn written(text: &str) -> Vec<(String, Option<String>, Option<String>)> {
        let var = |_: &str| None;
        let mut walk = Walk::new(Path::new("/h"), &var);
        walk.lines(Path::new("/h/.ssh/config"), text, "", 0);
        walk.out
            .entries
            .iter()
            .map(|e| (e.host.to_string(), e.hostname.clone(), e.user.clone()))
            .collect()
    }

    fn row(
        host: &str,
        hostname: Option<&str>,
        user: Option<&str>,
    ) -> (String, Option<String>, Option<String>) {
        (
            host.to_owned(),
            hostname.map(str::to_owned),
            user.map(str::to_owned),
        )
    }

    #[test]
    fn hostname_and_user_in_the_host_block_are_kept_and_the_first_one_wins() {
        let text = "Host a a2\n\
                    \x20 HostName 10.0.0.1\n\
                    \x20 User ubuntu\n\
                    \x20 HostName 10.0.0.2\n\
                    \x20 user root\n\
                    Host b\n\
                    \x20 hostname=\"b.example\"\n\
                    \x20 USER = deploy\n\
                    Host c\n";
        assert_eq!(
            written(text),
            [
                row("a", Some("10.0.0.1"), Some("ubuntu")),
                row("b", Some("b.example"), Some("deploy")),
                row("c", None, None),
            ]
        );
    }

    #[test]
    fn a_block_whose_name_was_an_alias_keeps_its_own_directives() {
        let text = "Host app1 bastion\n\
                    \x20 HostName 10.0.0.1\n\
                    Host bastion\n\
                    \x20 User ops\n";
        assert_eq!(
            written(text),
            [
                row("app1", Some("10.0.0.1"), None),
                row("bastion", None, Some("ops")),
            ]
        );
    }

    fn whats(text: &str) -> Vec<(String, String)> {
        let var = |_: &str| None;
        let mut walk = Walk::new(Path::new("/h"), &var);
        walk.lines(Path::new("/h/.ssh/config.d/50-x.conf"), text, "X", 0);
        walk.out
            .entries
            .iter()
            .map(|e| (e.host.to_string(), e.what.clone()))
            .collect()
    }

    fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(host, what)| (host.to_string(), what.to_string()))
            .collect()
    }

    #[test]
    fn a_heading_after_a_blank_line_is_the_what_of_the_uncommented_hosts_under_it() {
        let text = "# X: the label\n\
                    # how to reach X\n\
                    \n\
                    # OpenStack control plane (kolla)\n\
                    # Most OpenStack APIs\n\
                    Host x-api1\n\
                    \x20 HostName 10.0.0.1\n\
                    Host x-api2\n\
                    # Cell control\n\
                    Host x-cell1\n\
                    Host x-haproxy1\n\
                    \x20 HostName 10.0.0.3\n\
                    \n\
                    # Ceph\n\
                    Host x-ceph1\n\
                    Host x-ceph2\n\
                    \n\
                    Host x-loose\n";
        assert_eq!(
            whats(text),
            pairs(&[
                ("x-api1", "Most OpenStack APIs"),
                ("x-api2", "OpenStack control plane (kolla)"),
                ("x-cell1", "Cell control"),
                ("x-haproxy1", ""),
                ("x-ceph1", "Ceph"),
                ("x-ceph2", "Ceph"),
                ("x-loose", ""),
            ])
        );
    }

    #[test]
    fn the_label_and_comments_before_the_first_blank_line_head_nothing() {
        let text = "# X: the label\nHost x-a\nHost x-b\n";
        assert_eq!(whats(text), pairs(&[("x-a", "X: the label"), ("x-b", "")]));
    }

    #[test]
    fn a_remote_command_hop_target_is_kept() {
        let var = |_: &str| None;
        let mut walk = Walk::new(Path::new("/h"), &var);
        let text = "Host a\n\
                    \x20 RemoteCommand sudo ssh -t root@10.0.0.5\n\
                    \x20 RemoteCommand ssh other@10.0.0.6\n\
                    Host b\n\
                    \x20 RemoteCommand tmux attach\n";
        walk.lines(Path::new("/h/.ssh/config"), text, "", 0);
        let hops: Vec<_> = walk.out.entries.iter().map(|e| e.hop.clone()).collect();
        assert_eq!(hops, [Some("10.0.0.5".to_owned()), None]);
    }

    #[test]
    fn a_block_that_adds_no_row_keeps_its_hostname_and_user_to_itself() {
        let text = "Host a\n\
                    \x20 User ubuntu\n\
                    Host *\n\
                    \x20 HostName fallback\n\
                    \x20 User root\n\
                    Host web-*\n\
                    \x20 HostName 10.9.9.9\n\
                    Host a\n\
                    \x20 HostName 10.0.0.3\n\
                    Host b\n\
                    Match host b\n\
                    \x20 HostName m.example\n\
                    \x20 User matched\n";
        assert_eq!(
            written(text),
            [row("a", None, Some("ubuntu")), row("b", None, None)]
        );
    }

    #[test]
    fn control_characters_in_config_text_become_spaces() {
        let var = |_: &str| None;
        let mut walk = Walk::new(Path::new("/h"), &var);
        walk.host(&["web".to_owned()], "x\u{1b}y", "");
        assert_eq!(walk.out.entries[0].what, "x y");
        let cycle = Warning::Cycle {
            path: PathBuf::from("/h/.ssh/a\u{1b}b.conf"),
        };
        assert_eq!(
            cycle.to_string(),
            "/h/.ssh/a b.conf: skipped, include cycle"
        );
    }

    #[test]
    fn warnings_read_as_one_line_each() {
        let path = PathBuf::from("/h/.ssh/a.conf");
        let cycle = Warning::Cycle { path: path.clone() };
        assert_eq!(cycle.to_string(), "/h/.ssh/a.conf: skipped, include cycle");
        let deep = Warning::TooDeep { path: path.clone() };
        assert_eq!(
            deep.to_string(),
            "/h/.ssh/a.conf: skipped, Include nested deeper than 16 levels"
        );
        let source = io::Error::from(io::ErrorKind::PermissionDenied);
        let unreadable = Warning::Unreadable { path, source };
        assert_eq!(
            unreadable.to_string(),
            "/h/.ssh/a.conf: skipped, permission denied"
        );
    }

    #[test]
    fn a_load_error_names_the_file_and_keeps_the_io_error_as_its_source() {
        let source = io::Error::from(io::ErrorKind::NotFound);
        let error = LoadError {
            path: PathBuf::from("/h/.ssh/config"),
            source,
        };
        assert_eq!(
            error.to_string(),
            "cannot read /h/.ssh/config: entity not found"
        );
        let cause = std::error::Error::source(&error).map(ToString::to_string);
        assert_eq!(cause.as_deref(), Some("entity not found"));
    }

    #[test]
    fn read_strips_a_bom_and_survives_invalid_utf8() {
        let dir = std::env::temp_dir().join(format!("keyway-read-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f.conf");
        fs::write(&path, b"\xef\xbb\xbf# a\xff b\n").unwrap();
        assert_eq!(read(&path).unwrap(), "# a\u{fffd} b\n");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_host_is_always_safe_to_print_and_to_pass_on() {
        for c in '\0'..=char::MAX {
            if let Some(host) = Host::literal(&format!("a{c}b")) {
                assert_eq!(
                    printable(host.as_str()),
                    host.as_str(),
                    "U+{:04X}",
                    u32::from(c)
                );
                assert!(
                    !c.is_whitespace() && !c.is_control(),
                    "U+{:04X}",
                    u32::from(c)
                );
            }
        }
    }

    #[test]
    fn no_bidi_control_is_printable() {
        let controls = ['\u{61c}', '\u{200e}', '\u{200f}']
            .into_iter()
            .chain('\u{202a}'..='\u{202e}')
            .chain('\u{2066}'..='\u{2069}');
        for c in controls {
            assert_eq!(printable(&c.to_string()), " ", "U+{:04X}", u32::from(c));
        }
    }
}
