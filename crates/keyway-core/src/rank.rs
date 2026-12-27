use std::cell::RefCell;
use std::cmp::Reverse;
use std::ops::Range;

use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization};
use nucleo_matcher::{Config, Matcher, Utf32Str, chars};

use crate::config::Entry;
use crate::history::{Last, Recents};
use crate::typo::is_typo;

#[derive(Debug)]
pub(crate) struct Ranker {
    items: Vec<Item>,
    /// Behind a cell so that [`Ranker::hits`] can match while the picker is only borrowed to draw.
    scratch: RefCell<Scratch>,
    /// The words of the query ranked last. Hits are worked out from them only for the rows drawn.
    words: Vec<Word>,
}

#[derive(Debug)]
struct Scratch {
    matcher: Matcher,
    chars: Vec<char>,
    indices: Vec<u32>,
}

#[derive(Debug)]
struct Item {
    entry: Entry,
    shown_len: usize,
    /// Joined once, when the ranker is built. Ranking and drawing never look a name up again.
    last: Option<Last>,
}

/// Where a word matched. `Alias` and `Written` are searched but never drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Env,
    Host,
    What,
    Alias,
    /// `HostName` or `User`.
    Written,
}

/// The fields one word looks in, chosen once per query for all hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    /// ENV, HOST, WHAT and aliases.
    Names,
    /// `HostName` and `User`, only for a word no name field of any host matches. Every address
    /// holds digits and dots, so `consul 1` would otherwise find every consul node whose address
    /// has a 1, and `stg` every host whose user is `postgres`.
    Written,
}

/// One word of the query, matched inside one field at a time.
#[derive(Debug)]
struct Word {
    /// Always positive: `negative` says what a match means.
    atom: Atom,
    negative: bool,
    rule: Rule,
    scope: Scope,
}

#[derive(Debug)]
enum Rule {
    /// nucleo's own match.
    Nucleo,
    /// A substring, in a field nucleo-matcher 0.3.1 is given as [`padded`] text.
    Substring,
    /// A plain word that no field of any host contains: fuzzy, but each matched character starts
    /// a word or directly follows the previous one, so `pdb1` finds `prod-db1` and not
    /// `prod-bastion1`.
    WordStarts,
    /// A `^`, `$` or `^…$` word with a capital. nucleo-matcher 0.3.1 compares the whole field
    /// instead of the anchored slice when the field and the word are ASCII and case matters, so
    /// such a word matches case-folded and the matched slice is compared here.
    Cased { folded: Atom, needle: Box<[u8]> },
}

#[derive(Debug)]
pub(crate) struct Match {
    item: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Hits {
    pub(crate) env: Vec<Range<usize>>,
    pub(crate) host: Vec<Range<usize>>,
    pub(crate) what: Vec<Range<usize>>,
}

impl Item {
    fn new(entry: Entry, recents: &Recents) -> Item {
        let last = recents.last(&entry);
        let shown = format!("{}\t{}\t{}", entry.env, entry.host, entry.what);
        Item {
            shown_len: shown.trim().chars().count(),
            entry,
            last,
        }
    }

    fn last_at(&self) -> Reverse<Option<u64>> {
        Reverse(self.last.as_ref().map(|last| last.at))
    }

    fn fields(&self, scope: Scope) -> impl Iterator<Item = (Field, &str)> {
        let entry = &self.entry;
        let aliases = entry
            .aliases
            .iter()
            .map(|alias| (Field::Alias, alias.as_str()));
        let written = (entry.hostname.iter().chain(&entry.user).chain(&entry.hop))
            .map(|value| (Field::Written, value.as_str()));
        [
            (Field::Env, entry.env.as_str()),
            (Field::Host, entry.host.as_str()),
            (Field::What, entry.what.as_str()),
        ]
        .into_iter()
        .chain(aliases)
        .chain(written)
        .filter(move |&(field, _)| (field == Field::Written) == (scope == Scope::Written))
    }
}

impl Word {
    /// Every word of the query, operators parsed. `user@host`, as pasted from an ssh command
    /// line, is its host part: the user is how you log in, not which machine, and is usually set
    /// by `Host *` where search cannot see it. A leading `!` negates the host.
    fn parse(query: &str) -> Vec<Word> {
        let mut words = Vec::new();
        for token in tokens(query) {
            match user_at_host(token) {
                Some((user, host)) => {
                    let negation = if user.starts_with('!') { "!" } else { "" };
                    words.extend(Word::new(&format!("{negation}{host}")));
                }
                None => words.extend(Word::new(token)),
            }
        }
        words
    }

    fn new(token: &str) -> Option<Word> {
        let mut atom = Atom::parse(token, CaseMatching::Smart, Normalization::Smart);
        if atom.needle_text().is_empty() {
            return None;
        }
        let negative = atom.negative;
        atom.negative = false;
        let rule = match (atom.kind, atom.needle_text()) {
            (AtomKind::Prefix | AtomKind::Postfix | AtomKind::Exact, Utf32Str::Ascii(needle))
                if needle.iter().any(u8::is_ascii_uppercase) =>
            {
                let text = String::from_utf8_lossy(needle);
                Rule::Cased {
                    folded: Atom::new(
                        &text,
                        CaseMatching::Ignore,
                        Normalization::Smart,
                        atom.kind,
                        false,
                    ),
                    needle: needle.into(),
                }
            }
            (AtomKind::Substring, _) => Rule::Substring,
            _ => Rule::Nucleo,
        };
        Some(Word {
            atom,
            negative,
            rule,
            scope: Scope::Names,
        })
    }

    /// A plain word is one with no operator: it matches as a substring, or by word starts.
    fn is_plain(&self) -> bool {
        self.atom.kind == AtomKind::Fuzzy && !self.negative
    }

    /// The same needle, matched as a substring.
    fn substring(&self) -> Word {
        let text: String = self.atom.needle_text().chars().collect();
        Word {
            atom: Atom::new(
                &text,
                CaseMatching::Smart,
                Normalization::Smart,
                AtomKind::Substring,
                false,
            ),
            negative: false,
            rule: Rule::Substring,
            scope: Scope::Names,
        }
    }

    /// The score of this word inside `text`: [`Word::find`] without collecting indices where the
    /// rule does not need them to decide. nucleo scores the same with or without them.
    fn score(&self, text: &str, scratch: &mut Scratch) -> Option<u16> {
        match self.rule {
            Rule::Nucleo => {
                let haystack = Utf32Str::new(text, &mut scratch.chars);
                self.atom.score(haystack, &mut scratch.matcher)
            }
            Rule::Substring => {
                let haystack = padded(text, self.atom.needle_text(), &mut scratch.chars);
                self.atom.score(haystack, &mut scratch.matcher)
            }
            Rule::WordStarts | Rule::Cased { .. } => self.find(text, scratch),
        }
    }

    /// The score of this word inside `text`, with the matched character indices, sorted, in
    /// `scratch.indices`.
    fn find(&self, text: &str, scratch: &mut Scratch) -> Option<u16> {
        let Scratch {
            matcher,
            chars,
            indices,
        } = scratch;
        indices.clear();
        let haystack = match self.rule {
            Rule::Substring => padded(text, self.atom.needle_text(), chars),
            _ => Utf32Str::new(text, chars),
        };
        let score = match (&self.rule, haystack) {
            (Rule::Cased { folded, needle }, Utf32Str::Ascii(bytes)) => {
                let score = folded.indices(haystack, matcher, indices)?;
                let matched = indices.iter().map(|&i| bytes.get(i as usize).copied());
                matched
                    .eq(needle.iter().copied().map(Some))
                    .then_some(score)
            }
            _ => self.atom.indices(haystack, matcher, indices),
        }?;
        indices.sort_unstable();
        if matches!(self.rule, Rule::WordStarts) {
            let mut previous = None;
            let starts = indices.iter().all(|&index| {
                let follows = previous.is_some_and(|previous| previous + 1 == index);
                previous = Some(index);
                follows || starts_word(haystack, index)
            });
            // nucleo returns its best match, which may use a letter inside a word where a worse
            // one starts a word: `pw1` in `prod-worker101-1`.
            if !starts {
                *indices = word_starts(self.atom.needle_text(), haystack)?;
            }
        }
        Some(score)
    }
}

/// `text` for nucleo-matcher 0.3.1 to find a substring in. Its search misses a needle at the very
/// end of a field that is not ASCII, and of any field when the needle's first letter comes after
/// two other characters (`18a` in `db-18a`), where it also ignores no case. Its search of a
/// field that is not ASCII is right once something follows the needle, so such a field goes there
/// with a NUL after it, which no query can hold.
fn padded<'a>(text: &'a str, needle: Utf32Str, chars: &'a mut Vec<char>) -> Utf32Str<'a> {
    let first_letter = needle.chars().position(|c| c.is_ascii_lowercase());
    if text.is_ascii() && first_letter.is_none_or(|at| at < 2) {
        return Utf32Str::Ascii(text.as_bytes());
    }
    chars.clear();
    chars.extend(text.chars().chain(['\0']));
    Utf32Str::Unicode(chars)
}

fn starts_word(haystack: Utf32Str, index: u32) -> bool {
    let Some(before) = index.checked_sub(1).map(|before| haystack.get(before)) else {
        return true;
    };
    !before.is_alphanumeric() || haystack.get(index).is_numeric() && !before.is_numeric()
}

/// Where each letter of `needle` can go so that it starts a word or follows the letter before it,
/// compared as nucleo compares them: smart case, and accents ignored unless the needle has one.
fn word_starts(needle: Utf32Str, haystack: Utf32Str) -> Option<Vec<u32>> {
    let fold_case = !needle.chars().any(chars::is_upper_case);
    let fold_accents = needle.chars().all(|c| chars::normalize(c) == c);
    let fold = |c: char| {
        let c = if fold_accents { chars::normalize(c) } else { c };
        if fold_case {
            chars::to_lower_case(c)
        } else {
            c
        }
    };
    let field: Vec<char> = haystack.chars().map(fold).collect();
    let mut places: Vec<Vec<u32>> = Vec::new();
    for letter in needle.chars() {
        let before = places.last();
        let fits = |at: u32| match before {
            None => starts_word(haystack, at),
            Some(before) => {
                let follows = at > 0 && before.binary_search(&(at - 1)).is_ok();
                let after = before.first().is_some_and(|&first| first < at);
                follows || (after && starts_word(haystack, at))
            }
        };
        let here = (0..).zip(&field);
        let here = here.filter(|&(at, &c)| c == letter && fits(at));
        let here = here.map(|(at, _)| at).collect();
        places.push(here);
    }
    let mut next: Option<u32> = None;
    let mut indices = Vec::with_capacity(places.len());
    for here in places.iter().rev() {
        let at = match next {
            None => *here.last()?,
            Some(next) => *here.iter().rfind(|&&at| at < next)?,
        };
        indices.push(at);
        next = Some(at);
    }
    indices.reverse();
    Some(indices)
}

fn user_at_host(token: &str) -> Option<(&str, &str)> {
    let (user, host) = token.rsplit_once('@')?;
    (!user.is_empty() && !host.is_empty()).then_some((user, host))
}

fn host_after_user(query: &str) -> Option<&str> {
    let (user, host) = user_at_host(query)?;
    (!user.contains(' ')).then_some(host)
}

/// The query split at spaces, as nucleo splits it: `\ ` is a space inside a word.
fn tokens(query: &str) -> impl Iterator<Item = &str> {
    let mut escaped = false;
    query
        .split(move |c| {
            let split = c == ' ' && !escaped;
            escaped = c == '\\';
            split
        })
        .filter(|token| !token.is_empty())
}

/// Sorted character indices into `text` as byte ranges, neighbours joined.
fn ranges(text: &str, indices: &mut Vec<u32>) -> Vec<Range<usize>> {
    indices.sort_unstable();
    indices.dedup();
    let mut wanted = indices.iter().copied().peekable();
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (position, (start, c)) in text.char_indices().enumerate() {
        let Some(next) = wanted.peek() else { break };
        if *next as usize != position {
            continue;
        }
        wanted.next();
        let end = start + c.len_utf8();
        match ranges.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => ranges.push(start..end),
        }
    }
    ranges
}

impl Ranker {
    pub(crate) fn new(entries: Vec<Entry>, recents: &Recents) -> Ranker {
        Ranker {
            items: entries
                .into_iter()
                .map(|entry| Item::new(entry, recents))
                .collect(),
            scratch: RefCell::new(Scratch {
                matcher: Matcher::new(Config::DEFAULT),
                chars: Vec::new(),
                indices: Vec::new(),
            }),
            words: Vec::new(),
        }
    }

    /// An empty query lists used hosts first, the latest first, then the rest in file order. A
    /// query puts the host it names first, then sorts by
    /// `(Reverse(score), Reverse(last use), shown_len, index)`.
    ///
    /// `Reverse(None)` sorts after every `Reverse(Some(_))`. With no history both keys are the
    /// keys this function had before, so the order is unchanged.
    pub(crate) fn rank(&mut self, query: &str) -> Vec<Match> {
        self.rank_naming(query, query)
    }

    pub(crate) fn rank_text(&mut self, text: &str) -> Vec<Match> {
        let mut query = text.replace(' ', "\\ ");
        if query.starts_with(['!', '^', '\'']) {
            query.insert(0, '\\');
        }
        if query.ends_with('$') {
            query.insert(query.len() - 1, '\\');
        }
        self.rank_naming(&query, text)
    }

    pub(crate) fn near(&mut self, typed: &str) -> Vec<Match> {
        self.words.clear();
        if !Word::parse(typed).iter().all(Word::is_plain) {
            return Vec::new();
        }
        let typed = typed.trim();
        let typed = host_after_user(typed).unwrap_or(typed);
        let fold_case = !typed.chars().any(char::is_uppercase);
        let typed: Vec<char> = typed.chars().collect();
        let slipped = |name: &str| {
            let name: Vec<char> = if fold_case {
                name.chars().flat_map(char::to_lowercase).collect()
            } else {
                name.chars().collect()
            };
            is_typo(&typed, &name)
        };
        let mut near: Vec<usize> = (0..self.items.len())
            .filter(|&item| self.items[item].entry.names().any(slipped))
            .collect();
        near.sort_by_key(|&item| self.items[item].last_at());
        near.into_iter().map(|item| Match { item }).collect()
    }

    fn rank_naming(&mut self, query: &str, name: &str) -> Vec<Match> {
        self.words = self.words(query);
        let named = self.named(name);
        if self.words.is_empty() {
            let mut order: Vec<usize> = (0..self.items.len()).collect();
            order.sort_by_key(|&item| (Some(item) != named, self.items[item].last_at()));
            return order.into_iter().map(|item| Match { item }).collect();
        }
        let mut found = Vec::new();
        for index in 0..self.items.len() {
            let other = Some(index) != named;
            let score = match self.score(index) {
                Some(score) => score,
                None if other => continue,
                None => 0,
            };
            let item = &self.items[index];
            let last = item.last_at();
            found.push((other, Reverse(score), last, item.shown_len, index));
        }
        found.sort_unstable();
        found
            .into_iter()
            .map(|(_, _, _, _, item)| Match { item })
            .collect()
    }

    fn named(&self, query: &str) -> Option<usize> {
        let query = query.trim();
        self.with_name(query)
            .or_else(|| self.with_name(host_after_user(query)?))
    }

    pub(crate) fn exactly(&self, name: &str) -> Option<&Entry> {
        self.with_name(name).map(|item| &self.items[item].entry)
    }

    fn with_name(&self, name: &str) -> Option<usize> {
        let mut entries = self.entries();
        entries
            .position(|entry| entry.host.as_str() == name)
            .or_else(|| {
                let carries = |entry: &Entry| entry.names().any(|other| other == name);
                let mut aliased = (0..)
                    .zip(self.entries())
                    .filter(|(_, entry)| carries(entry));
                let (index, _) = aliased.next()?;
                aliased.next().is_none().then_some(index)
            })
    }

    /// Each word looks in the name fields when some host's name fields match it, else in
    /// `HostName` and `User` when some host's match it. A plain word matches as a substring there;
    /// only when no field of any host contains it does it fall back to word starts in the names.
    fn words(&mut self, query: &str) -> Vec<Word> {
        let mut words = Word::parse(query);
        let scratch = self.scratch.get_mut();
        for word in &mut words {
            let substring = word.is_plain().then(|| word.substring());
            let probe = substring.as_ref().unwrap_or(word);
            let scope = [Scope::Names, Scope::Written].into_iter().find(|&scope| {
                self.items.iter().any(|item| {
                    item.fields(scope)
                        .any(|(_, text)| probe.score(text, scratch).is_some())
                })
            });
            match (scope, substring) {
                (Some(scope), Some(substring)) => *word = Word { scope, ..substring },
                (Some(scope), None) => word.scope = scope,
                (None, Some(_)) => word.rule = Rule::WordStarts,
                (None, None) => {}
            }
        }
        words
    }

    /// Every positive word matches inside one field of its scope, and no negative word matches
    /// any. The score is the sum of each word's best field.
    fn score(&mut self, index: usize) -> Option<u32> {
        let item = &self.items[index];
        let scratch = self.scratch.get_mut();
        let mut total = 0;
        for word in &self.words {
            let mut best: Option<u16> = None;
            for (_, text) in item.fields(word.scope) {
                let Some(score) = word.score(text, scratch) else {
                    continue;
                };
                if word.negative {
                    return None;
                }
                best = best.max(Some(score));
            }
            if word.negative {
                continue;
            }
            total += u32::from(best?);
        }
        Some(total)
    }

    /// The characters of every drawn field a word of the last query matched in, so a word found
    /// in HOST is also shown in its WHAT. A negative word never matched a host that was found.
    pub(crate) fn hits(&self, found: &Match) -> Hits {
        let item = &self.items[found.item];
        let mut scratch = self.scratch.borrow_mut();
        let mut env = Vec::new();
        let mut host = Vec::new();
        let mut what = Vec::new();
        for word in self.words.iter().filter(|word| !word.negative) {
            for (field, text) in item.fields(word.scope) {
                if word.find(text, &mut scratch).is_none() {
                    continue;
                }
                match field {
                    Field::Env => env.extend_from_slice(&scratch.indices),
                    Field::Host => host.extend_from_slice(&scratch.indices),
                    Field::What => what.extend_from_slice(&scratch.indices),
                    Field::Alias | Field::Written => {}
                }
            }
        }
        let entry = &item.entry;
        Hits {
            env: ranges(&entry.env, &mut env),
            host: ranges(entry.host.as_str(), &mut host),
            what: ranges(&entry.what, &mut what),
        }
    }

    pub(crate) fn entry(&self, found: &Match) -> &Entry {
        &self.items[found.item].entry
    }

    /// Every entry in file order, matched or not.
    pub(crate) fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.items.iter().map(|item| &item.entry)
    }

    /// `2h`, or `""` for a host never connected to.
    pub(crate) fn ago(&self, found: &Match) -> &str {
        self.items[found.item]
            .last
            .as_ref()
            .map_or("", |last| last.ago.as_str())
    }

    /// Some host, matched or not, has a last use.
    pub(crate) fn remembers(&self) -> bool {
        self.items.iter().any(|item| item.last.is_some())
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use test_case::test_case;

    use super::*;
    use crate::config::Host;

    fn entry(env: &str, host: &str, what: &str, aliases: &[&str]) -> Entry {
        Entry {
            env: env.to_owned(),
            host: Host::literal(host).unwrap(),
            what: what.to_owned(),
            aliases: aliases.iter().map(|alias| alias.to_string()).collect(),
            hostname: None,
            user: None,
            hop: None,
        }
    }

    fn written(env: &str, host: &str, what: &str, hostname: &str, user: &str) -> Entry {
        let text = |value: &str| (!value.is_empty()).then(|| value.to_owned());
        Entry {
            hostname: text(hostname),
            user: text(user),
            ..entry(env, host, what, &[])
        }
    }

    /// Look-alike hosts in five environments, as on a server with one file per environment.
    fn fleet() -> Vec<Entry> {
        vec![
            written(
                "PRODUCTION",
                "prod-bastion",
                "jump host",
                "10.13.0.1",
                "ubuntu",
            ),
            written("PRODUCTION", "prod-db-primary", "", "10.13.1.9", "ubuntu"),
            written(
                "PRODUCTION",
                "prod-db-replica",
                "",
                "10.13.1.10",
                "postgres",
            ),
            written("PRODUCTION", "prod-k8s-worker1", "", "10.13.1.21", ""),
            written("PRODUCTION", "prod-consul1", "", "10.13.1.31", ""),
            written("PRODUCTION", "prod-consul2", "", "10.13.1.32", ""),
            written("PRODUCTION", "prod-gitlab-runner", "", "10.13.1.41", ""),
            written("PRODUCTION", "api-prod", "public API", "", ""),
            written("NEW STAGING", "newstg-bastion", "", "10.12.0.1", "ubuntu"),
            written("NEW STAGING", "newstg-consul1", "", "", ""),
            written("NEW STAGING", "newstg-db-primary", "", "", ""),
            written("NEW STAGING", "newstg-web1", "web frontend", "", ""),
            Entry {
                hop: Some("10.12.7.5".to_owned()),
                ..entry("NEW STAGING", "newstg-api1", "", &[])
            },
            written("OLD STAGING", "oldstg-consul1", "", "", ""),
            written("OLD STAGING", "oldstg-k8s-worker1", "", "", ""),
            written("LAB", "lab-db-primary", "", "", ""),
            written("LAB", "lab-k8s-worker1", "ทดสอบ เซิร์ฟเวอร์", "", ""),
            written("DEV", "dev-bastion", "", "", "deploy"),
            written("DEV", "dev-gitlab-runner", "", "", ""),
        ]
    }

    #[test_case("git" => "dev-gitlab-runner prod-gitlab-runner"; "letters are not picked from several columns")]
    #[test_case("ru" => "dev-gitlab-runner prod-gitlab-runner"; "the ENV column does not lend letters")]
    #[test_case("web" => "newstg-web1"; "a word some host contains matches only as a substring")]
    #[test_case("db" => "lab-db-primary newstg-db-primary prod-db-primary prod-db-replica"; "no sparse letters inside one column")]
    #[test_case("prod db" => "prod-db-primary prod-db-replica"; "two words")]
    #[test_case("lab db" => "lab-db-primary"; "lab in gitlab does not need db")]
    #[test_case("pdb" => "prod-db-primary prod-db-replica"; "no host contains it so the letters start words")]
    #[test_case("pk8s" => "prod-k8s-worker1"; "word starts then a run")]
    #[test_case("^prod-db" => "prod-db-primary prod-db-replica"; "a caret anchors the start of the host")]
    #[test_case("^PROD" => "api-prod prod-bastion prod-consul1 prod-consul2 prod-db-primary prod-db-replica prod-gitlab-runner prod-k8s-worker1"; "a capital caret word is case sensitive and anchors ENV")]
    #[test_case("prod$" => "api-prod"; "a dollar anchors the end of the host")]
    #[test_case("API$" => "api-prod"; "a capital dollar word anchors the end of WHAT")]
    #[test_case("10.13.1.9" => "prod-db-primary"; "the address written under the host")]
    #[test_case("10.13" => "prod-bastion prod-consul1 prod-consul2 prod-db-primary prod-db-replica prod-gitlab-runner prod-k8s-worker1"; "part of an address")]
    #[test_case("ubuntu" => "newstg-bastion prod-bastion prod-db-primary"; "the user written under the host")]
    #[test_case("ubuntu@10.13.1.9" => "prod-db-primary"; "user at address from shell history")]
    #[test_case("deploy@dev-bastion" => "dev-bastion"; "user at host")]
    #[test_case("nobody@10.13.1.9" => "prod-db-primary"; "a user no host writes does not hide the host")]
    #[test_case("10.12.7.5" => "newstg-api1"; "the target a bastion command hops to")]
    #[test_case("root@10.12.7.5" => "newstg-api1"; "user at a hop target")]
    #[test_case("postgres" => "prod-db-replica"; "a whole user")]
    #[test_case("1.10" => "prod-db-replica"; "the end of an address")]
    #[test_case("db !stg" => "lab-db-primary prod-db-primary prod-db-replica"; "a negated word excludes")]
    #[test_case("db !10.13" => "lab-db-primary newstg-db-primary"; "a negated address excludes")]
    #[test_case("db !ubuntu@10.13" => "lab-db-primary newstg-db-primary"; "a negated user at host excludes the host")]
    #[test_case("'consul1" => "newstg-consul1 oldstg-consul1 prod-consul1"; "a quoted word")]
    #[test_case("stg" => "newstg-api1 newstg-bastion newstg-consul1 newstg-db-primary newstg-web1 oldstg-consul1 oldstg-k8s-worker1"; "stg")]
    #[test_case("consul 1" => "newstg-consul1 oldstg-consul1 prod-consul1"; "a 1 in a name keeps the 1 in an address out")]
    #[test_case("worker1" => "lab-k8s-worker1 oldstg-k8s-worker1 prod-k8s-worker1"; "worker1")]
    #[test_case("k8s worker" => "lab-k8s-worker1 oldstg-k8s-worker1 prod-k8s-worker1"; "k8s and worker")]
    #[test_case("staging" => "newstg-api1 newstg-bastion newstg-consul1 newstg-db-primary newstg-web1 oldstg-consul1 oldstg-k8s-worker1"; "a word of ENV")]
    #[test_case("เซิร์ฟ" => "lab-k8s-worker1"; "thai")]
    fn a_word_matches_inside_one_field(query: &str) -> String {
        let mut ranker = with_no_history(fleet());
        let mut found = hosts(&mut ranker, query);
        found.sort();
        found.join(" ")
    }

    /// ENV, HOST and WHAT hits of `host` under `query`.
    fn hits_of(query: &str, host: &str) -> [Vec<(usize, usize)>; 3] {
        let mut ranker = with_no_history(fleet());
        let found = ranker.rank(query);
        let Some(m) = found.iter().find(|m| ranker.entry(m).host.as_str() == host) else {
            panic!("{query:?} does not match {host}");
        };
        let hits = ranker.hits(m);
        [&hits.env, &hits.host, &hits.what].map(|hits| spans(hits))
    }

    #[test]
    fn hits_land_in_the_field_the_word_matched() {
        assert_eq!(hits_of("^PROD", "api-prod"), [vec![(0, 4)], vec![], vec![]]);
        assert_eq!(hits_of("API$", "api-prod"), [vec![], vec![], vec![(7, 10)]]);
        assert_eq!(
            hits_of("pdb", "prod-db-primary"),
            [vec![], vec![(0, 1), (5, 7)], vec![]]
        );
        assert_eq!(
            hits_of("ubuntu@10.13.1.9", "prod-db-primary"),
            [vec![], vec![], vec![]]
        );
    }

    fn with_no_history(entries: Vec<Entry>) -> Ranker {
        Ranker::new(entries, &Recents::none())
    }

    fn spans(ranges: &[Range<usize>]) -> Vec<(usize, usize)> {
        ranges.iter().map(|r| (r.start, r.end)).collect()
    }

    fn hosts(ranker: &mut Ranker, query: &str) -> Vec<String> {
        let found = ranker.rank(query);
        found
            .iter()
            .map(|m| ranker.entry(m).host.to_string())
            .collect()
    }

    /// Every match of `query`, best first, with its hits.
    fn ranked(ranker: &mut Ranker, query: &str) -> Vec<(String, Hits)> {
        let found = ranker.rank(query);
        found
            .into_iter()
            .map(|m| (ranker.entry(&m).host.to_string(), ranker.hits(&m)))
            .collect()
    }

    #[test]
    fn a_ranker_reused_across_queries_matches_and_highlights_as_a_fresh_one() {
        // Hits are worked out from the words of the query ranked last, so they must never come
        // from an earlier query. Plain `pd` and `pdb` are substrings of no host and fall back to
        // word starts; `db` and `prod` are substrings again.
        let queries = [
            "^db",
            "p",
            "pd",
            "pdb",
            "pd",
            "p",
            "prod",
            "prod d",
            "prod db",
            "",
            "prod",
            "db !stg",
            "db",
            "consul",
            "consul 1",
            "consul",
            "^PROD",
            "^prod",
            "10.13",
            "ubuntu",
            "ubuntu@10.13.1.9",
            "!ubuntu@10.13 db",
            "1.10",
            "zzz",
            "",
            "pdb",
        ];
        let mut reused = with_no_history(fleet());
        for query in queries {
            let mut fresh = with_no_history(fleet());
            assert_eq!(
                ranked(&mut reused, query),
                ranked(&mut fresh, query),
                "{query:?}"
            );
        }
    }

    #[test_case("consul"; "a plain word some host contains")]
    #[test_case("pdb"; "a plain word matched by word starts")]
    #[test_case("'prod"; "a substring")]
    #[test_case("^prod"; "a prefix")]
    #[test_case("primary$"; "a postfix")]
    #[test_case("^prod-bastion$"; "an exact name")]
    #[test_case("^PROD"; "a cased prefix")]
    #[test_case("!stg"; "a negative word")]
    #[test_case("10.13"; "a word only an address contains")]
    fn a_word_scores_the_same_with_and_without_indices(query: &str) {
        // Ranking scores without indices and highlighting finds them later. The two must agree,
        // or a host is ranked by one match and highlighted by another.
        let mut ranker = with_no_history(fleet());
        let words = ranker.words(query);
        let Ranker { items, scratch, .. } = &mut ranker;
        let scratch = scratch.get_mut();
        let mut matched = 0;
        for word in &words {
            for item in items.iter() {
                for scope in [Scope::Names, Scope::Written] {
                    for (_, text) in item.fields(scope) {
                        let score = word.score(text, scratch);
                        assert_eq!(score, word.find(text, scratch), "{text:?}");
                        matched += usize::from(score.is_some());
                    }
                }
            }
        }
        assert!(matched > 0, "{query:?} matched no field");
    }

    #[test]
    fn empty_query_keeps_file_order() {
        let mut ranker = with_no_history(vec![
            entry("E", "zz", "", &[]),
            entry("E", "aa", "", &[]),
            entry("", "mm", "x", &["m2"]),
        ]);
        for query in ["", "   "] {
            assert_eq!(hosts(&mut ranker, query), ["zz", "aa", "mm"]);
            let found = ranker.rank(query);
            assert!(found.iter().all(|m| {
                let hits = ranker.hits(m);
                [&hits.env, &hits.host, &hits.what]
                    .iter()
                    .all(|hit| hit.is_empty())
            }));
        }
    }

    #[test]
    fn ties_break_on_shown_length_then_file_order() {
        let mut ranker = with_no_history(vec![
            entry("E", "web1", "a much longer description", &[]),
            entry(
                "E",
                "web2",
                "short",
                &["a", "very", "long", "alias", "list", "for", "web2"],
            ),
            entry("E", "web3", "short", &[]),
        ]);
        assert_eq!(hosts(&mut ranker, "web"), ["web2", "web3", "web1"]);
    }

    #[test]
    fn alias_matches_but_highlights_nothing_hidden() {
        let mut ranker = with_no_history(vec![
            entry("OLD STAGING", "oldstg-bastion", "jump", &["stg-haproxy"]),
            entry("OLD STAGING", "oldstg-db", "", &[]),
        ]);
        let found = ranker.rank("'haproxy");
        assert_eq!(found.len(), 1);
        assert_eq!(ranker.entry(&found[0]).host.as_str(), "oldstg-bastion");
        let hits = &ranker.hits(&found[0]);
        assert!(hits.env.is_empty() && hits.host.is_empty() && hits.what.is_empty());
    }

    #[test]
    fn a_word_is_highlighted_in_every_drawn_field_it_matches() {
        let mut ranker = with_no_history(vec![entry(
            "PRODUCTION",
            "prod-db-primary",
            "db-primary",
            &[],
        )]);
        let found = ranker.rank("prod db");
        let hits = &ranker.hits(&found[0]);
        assert_eq!(spans(&hits.host), [(0, 4), (5, 7)]);
        assert_eq!(spans(&hits.env), [(0, 4)], "prod is in ENV too");
        assert_eq!(spans(&hits.what), [(0, 2)], "db is in WHAT too");
    }

    #[test]
    fn a_word_in_the_host_is_also_bold_in_the_what_that_holds_it() {
        let mut ranker = with_no_history(vec![entry(
            "NEW STAGING",
            "newstg-consul1",
            "consul server 1 \u{2014} mgmt",
            &[],
        )]);
        let found = ranker.rank("con");
        let hits = &ranker.hits(&found[0]);
        assert_eq!(spans(&hits.host), [(7, 10)]);
        assert_eq!(spans(&hits.what), [(0, 3)]);
        assert!(hits.env.is_empty());
    }

    #[test]
    fn hits_are_byte_ranges_per_column() {
        let mut ranker = with_no_history(vec![entry("E", "h", "a \u{2014} b", &[])]);
        let found = ranker.rank("\u{2014}");
        let hits = &ranker.hits(&found[0]);
        assert_eq!(spans(&hits.what), [(2, 5)]);
        assert!(hits.env.is_empty() && hits.host.is_empty());

        let mut ranker = with_no_history(vec![entry("LAB", "web-a", "web VMs", &[])]);
        let found = ranker.rank("^lab 'b- vm");
        let hits = &ranker.hits(&found[0]);
        assert_eq!(spans(&hits.env), [(0, 3)]);
        assert_eq!(spans(&hits.host), [(2, 4)]);
        assert_eq!(spans(&hits.what), [(4, 6)]);
    }

    #[test]
    fn thai_combining_marks_match_and_highlight_as_written() {
        let what = "ทดสอบ เซิร์ฟเวอร์";
        let query = "เซิร์ฟ";
        let mut ranker = with_no_history(vec![entry("E", "h", what, &[])]);
        let found = ranker.rank(query);
        assert_eq!(found.len(), 1, "a query with Thai combining marks matches");
        let start = what.find(query).unwrap();
        assert_eq!(
            spans(&ranker.hits(&found[0]).what),
            [(start, start + query.len())]
        );
    }

    #[test]
    fn smart_case_and_extended_syntax() {
        let mut ranker = with_no_history(vec![
            entry("NEW STAGING", "newstg-consul1", "consul server 1", &[]),
            entry(
                "NEW STAGING",
                "newstg-consul-ui",
                "consul web UI tunnel",
                &[],
            ),
            entry("OLD STAGING", "oldstg-consul1", "", &[]),
            entry("LAB", "devstack", "", &[]),
            entry("NEW STAGING", "lab-net", "", &[]),
        ]);
        let mut lower = hosts(&mut ranker, "lab");
        lower.sort();
        assert_eq!(lower, ["devstack", "lab-net"]);
        assert_eq!(hosts(&mut ranker, "Lab"), Vec::<String>::new());
        assert_eq!(hosts(&mut ranker, "LAB"), ["devstack"]);
        assert_eq!(hosts(&mut ranker, "^new 'consul !ui"), ["newstg-consul1"]);
        assert_eq!(hosts(&mut ranker, "1$ oldstg"), ["oldstg-consul1"]);
    }

    const NOW: u64 = 1_794_556_800;

    fn used(names: &[(&str, u64)]) -> Recents {
        let at = |seconds: u64| UNIX_EPOCH + Duration::from_secs(seconds);
        Recents::of(
            names.iter().map(|&(name, ago)| (name, at(NOW - ago))),
            at(NOW),
        )
    }

    fn stagings() -> Vec<Entry> {
        vec![
            entry("NEW STAGING", "newstg-consul1", "", &[]),
            entry("NEW STAGING", "newstg-consul2", "", &[]),
            entry("OLD STAGING", "oldstg-consul1", "", &[]),
            entry("PRODUCTION", "prod-consul1", "", &[]),
        ]
    }

    #[test]
    fn an_empty_query_lists_used_hosts_latest_first_then_file_order() {
        let recents = used(&[("prod-consul1", 60), ("newstg-consul2", 7200)]);
        let mut ranker = Ranker::new(stagings(), &recents);
        for query in ["", "   "] {
            assert_eq!(
                hosts(&mut ranker, query),
                [
                    "prod-consul1",
                    "newstg-consul2",
                    "newstg-consul1",
                    "oldstg-consul1"
                ]
            );
        }
    }

    #[test]
    fn hosts_used_in_the_same_second_keep_file_order() {
        let recents = used(&[("oldstg-consul1", 5), ("newstg-consul2", 5)]);
        let mut ranker = Ranker::new(stagings(), &recents);
        assert_eq!(
            hosts(&mut ranker, "")[..2],
            ["newstg-consul2", "oldstg-consul1"]
        );
    }

    #[test]
    fn equal_scores_list_the_host_used_last_before_a_shorter_row() {
        let entries = vec![
            entry("E", "web1", "a much longer description", &[]),
            entry("E", "web2", "short", &[]),
            entry("E", "web3", "short", &[]),
            entry("E", "web4", "a longer one", &[]),
        ];
        let mut never = Ranker::new(entries, &Recents::none());
        assert_eq!(hosts(&mut never, "web"), ["web2", "web3", "web4", "web1"]);

        let entries = vec![
            entry("E", "web1", "a much longer description", &[]),
            entry("E", "web2", "short", &[]),
            entry("E", "web3", "short", &[]),
            entry("E", "web4", "a longer one", &[]),
        ];
        let recents = used(&[("web1", 60), ("web4", 3600)]);
        let mut ranker = Ranker::new(entries, &recents);
        assert_eq!(
            hosts(&mut ranker, "web"),
            ["web1", "web4", "web2", "web3"],
            "used hosts, latest first, then shown length, then file order"
        );
    }

    #[test]
    fn consul_across_environments_opens_on_the_node_used_last() {
        let recents = used(&[("newstg-consul1", 7200), ("prod-consul1", 259_200)]);
        let mut ranker = Ranker::new(stagings(), &recents);
        assert_eq!(
            hosts(&mut ranker, "consul"),
            [
                "newstg-consul1",
                "prod-consul1",
                "newstg-consul2",
                "oldstg-consul1"
            ]
        );
    }

    #[test]
    fn a_better_score_beats_a_recent_host() {
        let entries = vec![
            entry("PRODUCTION", "prod-dev-bastion", "", &[]),
            entry("PRODUCTION", "prod-db-primary", "", &[]),
        ];
        let recents = used(&[("prod-dev-bastion", 60)]);
        let mut ranker = Ranker::new(entries, &recents);
        assert_eq!(
            hosts(&mut ranker, "pdb"),
            ["prod-db-primary", "prod-dev-bastion"],
            "d and b in a row beat three word starts, though the bastion was used a minute ago"
        );
    }

    #[test]
    fn history_never_changes_which_hosts_match() {
        let recents = used(&[("prod-consul1", 60), ("oldstg-consul1", 90)]);
        for query in ["", "consul", "^new", "'1 !prod", "zzz", "o"] {
            let mut with = Ranker::new(stagings(), &recents);
            let mut without = Ranker::new(stagings(), &Recents::none());
            let mut left = hosts(&mut with, query);
            let mut right = hosts(&mut without, query);
            left.sort();
            right.sort();
            assert_eq!(left, right, "{query:?}");
        }
    }

    #[test]
    fn the_age_is_text_per_match_and_remembers_says_whether_any_host_has_one() {
        let recents = used(&[("newstg-consul1", 7200)]);
        let mut ranker = Ranker::new(stagings(), &recents);
        assert!(ranker.remembers());
        let found = ranker.rank("consul");
        let ages: Vec<_> = found.iter().map(|m| ranker.ago(m)).collect();
        assert_eq!(ages, ["2h", "", "", ""]);

        let mut none = Ranker::new(stagings(), &Recents::none());
        assert!(!none.remembers());
        let found = none.rank("");
        assert!(found.iter().all(|m| none.ago(m).is_empty()));
    }
}
