use std::mem;
use std::ops::Range;

use crate::config::{Entry, Host, printable};
use crate::help::{HelpPage, key_help};
use crate::history::Recents;
use crate::keymap::BINDINGS;
use crate::pasted::SshCommand;
use crate::rank::{Match, Ranker};
use crate::window::{scroll_to_show, shown};

pub struct Picker {
    ranker: Ranker,
    query: String,
    steps: &'static [Step],
    reading: Reading,
    matches: Matches,
    seen: bool,
    shown: Option<(String, usize)>,
    /// The places in the list that the last frame showed.
    rows_shown: Range<usize>,
    scroll: usize,
    rest: usize,
    /// While the help is open, the first key of the page `f1` turned to: a resize shows the page
    /// that holds it.
    help: Option<usize>,
    /// The rows the list and the help share, as the last frame had them.
    help_room: u16,
    /// The list's rows, as the last frame had them: how far `pgup` and `pgdn` move.
    page: usize,
    /// A command the first query may have meant, until the query changes.
    suggestion: Option<String>,
}

/// How the query found the hosts it lists: the first of these, in this order, that finds any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reading {
    /// The query as typed. Also when nothing is found.
    Typed,
    /// The query is an ssh command, and these match its destination.
    Pasted(SshCommand),
    /// Nothing matches. These have a name one typing slip from the query, or from the destination
    /// of the ssh command it is.
    Near(Option<SshCommand>),
}

#[derive(Clone, Copy)]
enum Step {
    Typed,
    Pasted,
    Near,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A typed character (Shift folded in). A control character here is ignored; a paste goes to
    /// [`Picker::paste`].
    Char(char),
    /// Control plus a letter, lowercase: `Ctrl('c')`. In raw mode Ctrl-J (LF) and Ctrl-H arrive
    /// here, not as Enter or Backspace.
    Ctrl(char),
    Enter,
    Esc,
    Backspace,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    F(u8),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The whole entry, so a caller can print its ENV and WHAT as well as connect.
    Pick(Entry),
    Cancel,
    NoMatch,
}

#[derive(Debug)]
pub enum Resolution<'a> {
    /// The entry named by the whole query, or the only entry with an alias equal to it, or the
    /// only host in the config under the empty query. Safe to act on without asking.
    One(&'a Entry),
    /// Exactly one entry matches, but only fuzzily: no name equals the query.
    Loose(&'a Entry),
    /// Nothing matches, though the picker may list near names.
    NoMatch,
    /// These many match and a person has to choose. It is one when a pasted command found it by
    /// less than its whole name, or says more than keyway would do.
    Many(usize),
}

#[derive(Debug)]
pub struct View<'a> {
    pub query: &'a str,
    pub reading: &'a Reading,
    /// The hosts listed, near names too.
    pub matched: usize,
    pub total: usize,
    /// The rows that fit whole, top to bottom as drawn: the best visible match first (fzf's
    /// `--layout=reverse`). Exactly one is `selected` unless nothing matched.
    pub rows: Vec<Row<'a>>,
    pub help: bool,
    /// The page of the open help to draw, `None` while it is closed or has no room.
    pub help_page: Option<HelpPage>,
    /// Some host, matched or not, has a last use, so LAST has something to show. Fixed for the
    /// session: the column never appears or disappears as the query changes.
    pub recents: bool,
    /// The command to offer while nothing matches the query the picker opened with, near names or
    /// not: `keyway list` for `keyway lsx`. `None` once the query changes, and whenever something
    /// matches.
    pub suggestion: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run<'a> {
    pub text: &'a str,
    pub matched: bool,
}

#[derive(Debug)]
pub struct Row<'a> {
    pub env: Vec<Run<'a>>,
    pub host: Vec<Run<'a>>,
    /// `2h`, or `""` for a host never connected to. Not searchable, so never matched.
    pub last: &'a str,
    pub what: Vec<Run<'a>>,
    pub selected: bool,
}

#[derive(Debug)]
enum Matches {
    None,
    Some {
        better: Vec<Match>,
        current: Match,
        worse: Vec<Match>,
    },
}

impl Picker {
    /// Lists what the query matches as typed.
    pub fn new(entries: Vec<Entry>, query: &str, recents: &Recents) -> Picker {
        Picker::open(entries, query, recents, &[Step::Typed])
    }

    /// For a person who can look at the list before choosing: a query that matches nothing as
    /// typed is read again in the other ways of [`Reading`].
    pub fn with_fallbacks(entries: Vec<Entry>, query: &str, recents: &Recents) -> Picker {
        let steps = &[Step::Typed, Step::Pasted, Step::Near];
        Picker::open(entries, query, recents, steps)
    }

    fn open(entries: Vec<Entry>, query: &str, recents: &Recents, steps: &'static [Step]) -> Picker {
        let mut ranker = Ranker::new(entries, recents);
        let (reading, matches) = find(&mut ranker, query, steps);
        Picker {
            ranker,
            query: query.to_owned(),
            steps,
            reading,
            matches,
            seen: false,
            shown: None,
            rows_shown: 0..0,
            scroll: 0,
            rest: 0,
            help: None,
            help_room: 0,
            page: 0,
            suggestion: None,
        }
    }

    /// Offer `command`, whole as a person would type it, while the query the picker opened with
    /// matches nothing. The first edit to the query drops it.
    pub fn suggest(&mut self, command: String) {
        self.suggestion = Some(command);
    }

    /// What the query settles before any terminal is touched. A query equal to a host's name is
    /// that host, whatever else matches (`ssh web` goes to `web`, not `web-2`), and whichever
    /// later `Host` line repeats the name: that row is what `ssh web` configures. A query equal to
    /// exactly one host's alias is that host. An alias several rows share is not settled: ssh
    /// would merge those blocks, which no single row stands for. Names are looked up among all
    /// entries, not the ranked ones: ranking reads `^`, `$` and `\` as operators, and `^web` is
    /// still the host `^web`. Otherwise fzf's `--select-1`: one match is `Loose`, except under the
    /// empty query, where a one-host config leaves nothing to guess.
    ///
    /// A pasted command settles only on a host it names, and only when it says nothing keyway
    /// would leave out. A near name settles nothing.
    pub fn resolve(&self) -> Resolution<'_> {
        match &self.reading {
            Reading::Typed => {}
            Reading::Pasted(command) => {
                return match self.ranker.exactly(&command.destination) {
                    Some(entry) if command.ignored.is_empty() => Resolution::One(entry),
                    _ => Resolution::Many(self.matches.len()),
                };
            }
            Reading::Near(_) => return Resolution::NoMatch,
        }
        if let Some(entry) = self.ranker.exactly(&self.query) {
            return Resolution::One(entry);
        }
        let listing = self.listing();
        match listing[..] {
            [] => Resolution::NoMatch,
            [entry] if self.query.is_empty() => Resolution::One(entry),
            [entry] => Resolution::Loose(entry),
            _ => Resolution::Many(listing.len()),
        }
    }

    pub fn found_by(&self) -> &Reading {
        &self.reading
    }

    /// The frame just drawn shows the list and how it was found, so Enter may take from it.
    pub fn drawn(&mut self) {
        self.seen = true;
        let cursor = self.matches.cursor();
        self.shown = Some((self.query.clone(), cursor));
        self.rows_shown = match shown(self.scroll, self.matches.len(), self.page) {
            0 => cursor..cursor + 1,
            count => self.scroll..self.scroll + count,
        };
    }

    fn unseen_guess(&self) -> bool {
        let on_screen = self.seen && self.rows_shown.contains(&self.matches.cursor());
        let named = matches!(self.resolve(), Resolution::One(entry) if self.selected() == Some(&entry.host));
        self.reading != Reading::Typed && !on_screen && !named
    }

    pub fn selected(&self) -> Option<&Host> {
        match &self.matches {
            Matches::Some { current, .. } => Some(&self.ranker.entry(current).host),
            Matches::None => None,
        }
    }

    /// Every match, best first, in the order [`Picker::view`] draws them top to bottom. The cursor
    /// and scroll do not move it; with `Recents::none()` an empty query keeps file order.
    pub fn listing(&self) -> Vec<&Entry> {
        self.matches
            .ranked()
            .map(|(found, _)| self.ranker.entry(found))
            .collect()
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn help_open(&self) -> bool {
        self.help.is_some()
    }

    /// Apply one key. `Some` ends the session. Enter does nothing on hosts a fallback found until
    /// [`Picker::drawn`]: typed ahead of the frame, it was meant for the query as typed.
    pub fn handle(&mut self, key: Key) -> Option<Outcome> {
        match key {
            Key::Enter if self.unseen_guess() => {}
            Key::Enter => {
                return Some(match &self.matches {
                    Matches::Some { current, .. } => {
                        Outcome::Pick(self.ranker.entry(current).clone())
                    }
                    Matches::None => Outcome::NoMatch,
                });
            }
            Key::Esc if self.help.is_some() => self.help = None,
            Key::Esc | Key::Ctrl('c' | 'g' | 'q') => return Some(Outcome::Cancel),
            Key::Ctrl('d') if self.query.is_empty() => return Some(Outcome::Cancel),
            Key::Up | Key::Ctrl('p' | 'k') => self.move_by(Matches::toward_better),
            Key::Down | Key::Ctrl('n' | 'j') => self.move_by(Matches::toward_worse),
            Key::PageUp => self.page_by(|cursor, page| cursor.saturating_sub(page)),
            Key::PageDown => self.page_by(usize::saturating_add),
            Key::Home => self.move_by(|matches| matches.select(0)),
            Key::End => self.move_by(|matches| matches.select(usize::MAX)),
            Key::F(1) => self.turn_help(),
            Key::Char('?') if self.query.is_empty() => self.turn_help(),
            Key::Char(c) if c.is_control() => {}
            Key::Char(c) => self.edit(|query| query.push(c)),
            Key::Backspace | Key::Ctrl('h') => self.edit(|query| {
                query.pop();
            }),
            Key::Ctrl('u') => self.edit(String::clear),
            Key::Ctrl('w') => self.edit(delete_word),
            Key::Ctrl(_) | Key::F(_) => {}
        }
        None
    }

    /// Append pasted text to the query as one edit. A paste is text, never a key: each character
    /// [`printable`] hides (newline, carriage return and tab included) becomes one space, and
    /// trailing whitespace is dropped, so a copied line's newline neither connects nor reaches the
    /// query.
    pub fn paste(&mut self, text: &str) {
        let text = printable(text);
        self.edit(|query| query.push_str(text.trim_end()));
    }

    /// Open the help on its first page, turn to the next, or close it after the last.
    fn turn_help(&mut self) {
        self.help = match self.help {
            None => Some(0),
            Some(first) => key_help(self.help_room, BINDINGS.len()).next(first),
        };
    }

    /// The rows the list and the open help share on this frame, so that `f1` knows how many
    /// pages the help has.
    pub fn fit_help(&mut self, room: u16) {
        self.help_room = room;
    }

    /// Scroll so that the selected host is in `room` lines, which a page key then moves by.
    pub fn follow(&mut self, room: usize) {
        self.page = room;
        self.scroll = scroll_to_show(self.rest, self.matches.cursor(), self.matches.len(), room);
    }

    /// The hosts that fit in `room` lines from the scroll. Every host is one row.
    pub fn view(&self, room: usize) -> View<'_> {
        let count = shown(self.scroll, self.matches.len(), room);
        let rows: Vec<_> = self
            .matches
            .ranked()
            .skip(self.scroll)
            .take(count)
            .map(|(found, selected)| self.row(found, selected))
            .collect();
        View {
            query: &self.query,
            reading: &self.reading,
            matched: self.matches.len(),
            total: self.ranker.len(),
            rows,
            help: self.help_open(),
            help_page: self
                .help
                .and_then(|first| key_help(self.help_room, BINDINGS.len()).page(first, BINDINGS)),
            recents: self.ranker.remembers(),
            suggestion: self
                .suggestion
                .as_deref()
                .filter(|_| matches!(self.resolve(), Resolution::NoMatch)),
        }
    }

    /// Every match as a row, in [`Picker::listing`]'s order, with the runs [`Picker::view`] marks
    /// as matched. What `ls` prints on a terminal.
    pub fn rows(&self) -> Vec<Row<'_>> {
        self.matches
            .ranked()
            .map(|(found, selected)| self.row(found, selected))
            .collect()
    }

    fn row(&self, found: &Match, selected: bool) -> Row<'_> {
        let entry = self.ranker.entry(found);
        let hits = self.ranker.hits(found);
        Row {
            env: runs(&entry.env, &hits.env),
            host: runs(entry.host.as_str(), &hits.host),
            last: self.ranker.ago(found),
            what: runs(&entry.what, &hits.what),
            selected,
        }
    }

    fn move_by(&mut self, step: impl FnOnce(&mut Matches)) {
        self.rest = self.scroll;
        step(&mut self.matches);
    }

    /// Move the selection a page from the cursor, stopping at the first and last match instead of
    /// wrapping, and the window as far, so the selected host keeps its line until the list ends.
    /// A page is at least one host, so a page key moves before the first frame too.
    fn page_by(&mut self, to: impl FnOnce(usize, usize) -> usize) {
        let from = self.matches.cursor();
        self.matches.select(to(from, self.page.max(1)));
        let at = self.matches.cursor();
        self.scroll = (self.scroll + at).saturating_sub(from);
        self.rest = self.scroll;
    }

    fn edit(&mut self, edit: impl FnOnce(&mut String)) {
        let before = self.query.clone();
        edit(&mut self.query);
        if self.query != before {
            self.suggestion = None;
            (self.reading, self.matches) = find(&mut self.ranker, &self.query, self.steps);
            self.seen = self
                .shown
                .as_ref()
                .is_some_and(|(query, at)| *query == self.query && *at == self.matches.cursor());
            self.scroll = 0;
            self.rest = 0;
        }
    }
}

fn find(ranker: &mut Ranker, query: &str, steps: &[Step]) -> (Reading, Matches) {
    for step in steps {
        let command = match step {
            Step::Typed => None,
            Step::Pasted | Step::Near => SshCommand::read(query),
        };
        let (reading, ranked) = match (step, command) {
            (Step::Typed, _) => (Reading::Typed, ranker.rank(query)),
            (Step::Pasted, None) => continue,
            (Step::Pasted, Some(command)) => {
                let ranked = ranker.rank_text(&command.destination);
                (Reading::Pasted(command), ranked)
            }
            (Step::Near, command) => {
                let name = command.as_ref().map(|command| command.destination.as_str());
                let ranked = ranker.near(name.unwrap_or(query));
                (Reading::Near(command), ranked)
            }
        };
        if !ranked.is_empty() {
            return (reading, Matches::best_first(ranked));
        }
    }
    (Reading::Typed, Matches::None)
}

impl Matches {
    fn best_first(ranked: Vec<Match>) -> Matches {
        let mut worse = ranked;
        worse.reverse();
        match worse.pop() {
            Some(current) => Matches::Some {
                better: Vec::new(),
                current,
                worse,
            },
            None => Matches::None,
        }
    }

    fn toward_worse(&mut self) {
        if let Matches::Some {
            better,
            current,
            worse,
        } = self
        {
            if let Some(next) = worse.pop() {
                better.push(mem::replace(current, next));
            } else if !better.is_empty() {
                let last = mem::replace(current, better.remove(0));
                worse.push(last);
                worse.extend(better.drain(..).rev());
            }
        }
    }

    fn toward_better(&mut self) {
        if let Matches::Some {
            better,
            current,
            worse,
        } = self
        {
            if let Some(previous) = better.pop() {
                worse.push(mem::replace(current, previous));
            } else if !worse.is_empty() {
                let first = mem::replace(current, worse.remove(0));
                better.push(first);
                better.extend(worse.drain(..).rev());
            }
        }
    }

    /// Move the selection to match `index` in ranked order, or to the last one past the end.
    fn select(&mut self, index: usize) {
        let Matches::Some {
            better,
            current,
            worse,
        } = self
        else {
            return;
        };
        while better.len() > index {
            let Some(previous) = better.pop() else { break };
            worse.push(mem::replace(current, previous));
        }
        while better.len() < index {
            let Some(next) = worse.pop() else { break };
            better.push(mem::replace(current, next));
        }
    }

    fn len(&self) -> usize {
        match self {
            Matches::Some { better, worse, .. } => better.len() + 1 + worse.len(),
            Matches::None => 0,
        }
    }

    fn cursor(&self) -> usize {
        match self {
            Matches::Some { better, .. } => better.len(),
            Matches::None => 0,
        }
    }

    fn ranked(&self) -> impl Iterator<Item = (&Match, bool)> {
        let (better, current, worse) = match self {
            Matches::Some {
                better,
                current,
                worse,
            } => (better.as_slice(), Some(current), worse.as_slice()),
            Matches::None => (&[][..], None, &[][..]),
        };
        let better = better.iter().map(|m| (m, false));
        let current = current.into_iter().map(|m| (m, true));
        let worse = worse.iter().rev().map(|m| (m, false));
        better.chain(current).chain(worse)
    }
}

fn runs<'a>(text: &'a str, hits: &[Range<usize>]) -> Vec<Run<'a>> {
    let mut runs = Vec::new();
    let mut at = 0;
    for hit in hits {
        if hit.start > at {
            runs.push(Run {
                text: &text[at..hit.start],
                matched: false,
            });
        }
        runs.push(Run {
            text: &text[hit.clone()],
            matched: true,
        });
        at = hit.end;
    }
    if at < text.len() {
        runs.push(Run {
            text: &text[at..],
            matched: false,
        });
    }
    runs
}

fn delete_word(query: &mut String) {
    let end = query.trim_end().len();
    let start = query[..end]
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(index, c)| index + c.len_utf8());
    query.truncate(start);
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use test_case::test_case;

    use super::*;

    fn run(text: &str, matched: bool) -> Run<'_> {
        Run { text, matched }
    }

    /// One entry per `"host alias... # comment"`; the aliases and the comment are optional.
    fn entries(hosts: &[&str]) -> Vec<Entry> {
        hosts
            .iter()
            .map(|line| {
                let (names, what) = line.split_once(" # ").unwrap_or((line, ""));
                let mut names = names.split(' ');
                Entry {
                    env: "E".to_owned(),
                    host: Host::literal(names.next().unwrap()).unwrap(),
                    what: what.to_owned(),
                    aliases: names.map(str::to_owned).collect(),
                    hostname: None,
                    user: None,
                    hop: None,
                }
            })
            .collect()
    }

    fn picker(hosts: &[&str]) -> Picker {
        Picker::new(entries(hosts), "", &Recents::none())
    }

    fn type_text(picker: &mut Picker, text: &str) {
        for c in text.chars() {
            assert_eq!(picker.handle(Key::Char(c)), None);
        }
    }

    fn picked(outcome: Option<Outcome>) -> Option<String> {
        match outcome {
            Some(Outcome::Pick(entry)) => Some(entry.host.to_string()),
            _ => None,
        }
    }

    fn selected(picker: &Picker) -> &str {
        picker.selected().map_or("", Host::as_str)
    }

    fn drawn(picker: &mut Picker, height: usize) -> (Vec<String>, Option<usize>) {
        picker.follow(height);
        let view = picker.view(height);
        let hosts = view
            .rows
            .iter()
            .map(|r| r.host.iter().map(|run| run.text).collect())
            .collect();
        (hosts, view.rows.iter().position(|r| r.selected))
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn cancel_keys_end_with_cancel() {
        for key in [Key::Esc, Key::Ctrl('c'), Key::Ctrl('g'), Key::Ctrl('q')] {
            let mut picker = picker(&["a"]);
            type_text(&mut picker, "a");
            assert_eq!(picker.handle(key), Some(Outcome::Cancel), "{key:?}");
        }
        let mut picker = picker(&["a"]);
        assert_eq!(picker.handle(Key::Ctrl('d')), Some(Outcome::Cancel));
        type_text(&mut picker, "a");
        assert_eq!(picker.handle(Key::Ctrl('d')), None);
        assert_eq!(picker.handle(Key::Ctrl('z')), None);
    }

    #[test]
    fn enter_picks_the_selection_and_no_match_is_no_match() {
        let mut picker = picker(&["a", "b"]);
        assert_eq!(picked(picker.handle(Key::Enter)).as_deref(), Some("a"));
        type_text(&mut picker, "zzzz");
        assert_eq!(picker.selected(), None);
        assert_eq!(picker.handle(Key::Enter), Some(Outcome::NoMatch));
    }

    #[test]
    fn the_selection_starts_on_the_best_row_at_the_top() {
        let mut picker = picker(&["xxb", "a", "b"]);
        type_text(&mut picker, "b");
        assert_eq!(drawn(&mut picker, 5), (strings(&["b", "xxb"]), Some(0)));
    }

    #[test]
    fn down_moves_to_a_worse_match_and_up_to_a_better_one() {
        let mut picker = picker(&["a", "b", "c"]);
        assert_eq!(drawn(&mut picker, 5), (strings(&["a", "b", "c"]), Some(0)));
        for want in ["b", "c"] {
            picker.handle(Key::Down);
            assert_eq!(selected(&picker), want);
        }
        assert_eq!(drawn(&mut picker, 5).1, Some(2));
        picker.handle(Key::Up);
        assert_eq!(selected(&picker), "b");
        for key in [
            Key::Ctrl('n'),
            Key::Ctrl('p'),
            Key::Ctrl('j'),
            Key::Ctrl('k'),
        ] {
            picker.handle(key);
        }
        assert_eq!(selected(&picker), "b");
    }

    #[test]
    fn moving_past_either_end_wraps_and_keeps_the_order() {
        let mut picker = picker(&["a", "b", "c", "d"]);
        picker.handle(Key::Up);
        assert_eq!(
            selected(&picker),
            "d",
            "up from the best wraps to the worst"
        );
        assert_eq!(
            drawn(&mut picker, 2),
            (strings(&["c", "d"]), Some(1)),
            "the window follows the wrap to the bottom"
        );
        picker.handle(Key::Down);
        assert_eq!(
            selected(&picker),
            "a",
            "down from the worst wraps to the best"
        );
        assert_eq!(drawn(&mut picker, 2), (strings(&["a", "b"]), Some(0)));
        for want in ["b", "c", "d", "a"] {
            picker.handle(Key::Down);
            assert_eq!(selected(&picker), want);
        }
        for want in ["d", "c", "b", "a", "d"] {
            picker.handle(Key::Up);
            assert_eq!(selected(&picker), want);
        }
        assert_eq!(drawn(&mut picker, 9).0, strings(&["a", "b", "c", "d"]));
    }

    /// Twelve hosts `h00` to `h11`; `1` matches three of them and `zz` none. The list shows
    /// `page` rows, and the selection starts `start` rows down.
    fn after_page_keys(query: &str, page: usize, start: usize, keys: &[Key]) -> Option<usize> {
        let names: Vec<String> = (0..12).map(|n| format!("h{n:02}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut picker = picker(&names);
        type_text(&mut picker, query);
        picker.follow(page);
        for _ in 0..start {
            picker.handle(Key::Down);
        }
        for key in keys {
            assert_eq!(picker.handle(*key), None, "{key:?}");
        }
        let at = selected(&picker).to_owned();
        picker
            .listing()
            .iter()
            .position(|entry| entry.host.as_str() == at)
    }

    //          query page start keys => selected
    #[test_case("", 5, 0, &[Key::PageDown] => Some(5); "pgdn from the top")]
    #[test_case("", 5, 0, &[Key::PageDown, Key::PageDown] => Some(10); "pgdn twice")]
    #[test_case("", 5, 9, &[Key::PageDown] => Some(11); "pgdn past the end stops at the last")]
    #[test_case("", 5, 11, &[Key::PageDown] => Some(11); "pgdn on the last does not wrap")]
    #[test_case("", 5, 7, &[Key::PageUp] => Some(2); "pgup")]
    #[test_case("", 5, 3, &[Key::PageUp] => Some(0); "pgup past the top stops at the first")]
    #[test_case("", 5, 0, &[Key::PageUp] => Some(0); "pgup at the top stays")]
    #[test_case("", 0, 0, &[Key::PageDown] => Some(1); "a page before the first frame is one host")]
    #[test_case("", 5, 4, &[Key::End] => Some(11); "end")]
    #[test_case("", 5, 4, &[Key::Home] => Some(0); "home")]
    #[test_case("", 5, 0, &[Key::End, Key::Down] => Some(0); "end then down wraps to the first")]
    #[test_case("", 5, 0, &[Key::End, Key::Home] => Some(0); "home after end")]
    #[test_case("", 5, 0, &[Key::F(1), Key::End] => Some(11); "the open help leaves them working")]
    #[test_case("1", 5, 0, &[Key::End] => Some(2); "end goes to the last of three matches")]
    #[test_case("1", 5, 0, &[Key::End, Key::Home] => Some(0); "home goes to the first match")]
    #[test_case("1", 5, 0, &[Key::PageDown] => Some(2); "pgdn stops at the last match")]
    #[test_case("1", 5, 2, &[Key::PageUp] => Some(0); "pgup stops at the first match")]
    #[test_case("zz", 5, 0, &[Key::PageDown, Key::PageUp, Key::Home, Key::End] => None; "no match")]
    fn page_keys_move_a_page_and_jump_keys_to_either_end(
        query: &str,
        page: usize,
        start: usize,
        keys: &[Key],
    ) -> Option<usize> {
        after_page_keys(query, page, start, keys)
    }

    #[test]
    fn a_page_key_moves_the_window_with_the_selection() {
        let names: Vec<String> = (0..12).map(|n| format!("h{n:02}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut picker = picker(&names);
        picker.handle(Key::Down);
        assert_eq!(drawn(&mut picker, 5).1, Some(1));
        picker.handle(Key::PageDown);
        assert_eq!(
            drawn(&mut picker, 5),
            (strings(&["h05", "h06", "h07", "h08", "h09"]), Some(1)),
            "the selection keeps its line"
        );
        picker.handle(Key::PageDown);
        assert_eq!(
            drawn(&mut picker, 5),
            (strings(&["h07", "h08", "h09", "h10", "h11"]), Some(4)),
            "the list ends full"
        );
        picker.handle(Key::PageUp);
        assert_eq!(drawn(&mut picker, 5).1, Some(4));
        picker.handle(Key::Home);
        assert_eq!(
            drawn(&mut picker, 5),
            (strings(&["h00", "h01", "h02", "h03", "h04"]), Some(0))
        );
        assert_eq!(picker.listing().len(), 12, "moving keeps every match");
    }

    #[test_case(3; "fewer rows")]
    #[test_case(0; "no row at all")]
    #[test_case(12; "every host fits")]
    fn rows_taken_and_given_back_leave_the_window_where_it_was(room: usize) {
        let names: Vec<String> = (0..12).map(|n| format!("h{n:02}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut picker = picker(&names);
        for _ in 0..4 {
            picker.handle(Key::Down);
        }
        let before = drawn(&mut picker, 5);
        picker.follow(room);
        assert_eq!(drawn(&mut picker, 5), before);
        picker.follow(3);
        picker.handle(Key::Down);
        assert_eq!(
            drawn(&mut picker, 3),
            (strings(&["h03", "h04", "h05"]), Some(2)),
            "a key moves from the window on the screen"
        );
    }

    #[test]
    fn one_match_and_no_match_stay_put() {
        let keys = [
            Key::Up,
            Key::Down,
            Key::PageUp,
            Key::PageDown,
            Key::Home,
            Key::End,
        ];
        let mut picker = picker(&["a"]);
        for key in keys {
            picker.handle(key);
            assert_eq!(selected(&picker), "a");
        }
        type_text(&mut picker, "zzz");
        for key in keys {
            picker.handle(key);
        }
        assert_eq!(drawn(&mut picker, 5), (Vec::new(), None));
    }

    #[test]
    fn query_change_resets_cursor_and_scroll() {
        let names: Vec<String> = (0..20).map(|n| format!("h{n:02}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut picker = picker(&names);
        for _ in 0..15 {
            picker.handle(Key::Down);
        }
        let (visible, at) = drawn(&mut picker, 5);
        assert_eq!(visible, strings(&["h11", "h12", "h13", "h14", "h15"]));
        assert_eq!(
            at,
            Some(4),
            "the cursor is the worst visible row, at the bottom"
        );

        type_text(&mut picker, "h1");
        let (visible, at) = drawn(&mut picker, 5);
        assert_eq!(visible.first().map(String::as_str), Some("h10"));
        assert_eq!(at, Some(0), "best match is selected, drawn first");

        type_text(&mut picker, "5");
        assert_eq!(drawn(&mut picker, 5), (strings(&["h15"]), Some(0)));
    }

    #[test]
    fn a_pasted_newline_is_dropped_and_never_picks() {
        let mut picker = picker(&["consul1", "consul2", "web"]);
        picker.paste("consul1\n");
        assert_eq!(picker.query(), "consul1");
        assert_eq!(selected(&picker), "consul1");
        assert_eq!(
            picked(picker.handle(Key::Enter)).as_deref(),
            Some("consul1")
        );
    }

    #[test_case("a\tb\r\nc" => "a b  c"; "each control character is one space")]
    #[test_case("" => ""; "empty")]
    #[test_case("\n\r\n" => ""; "only newlines")]
    #[test_case(" web \n" => " web"; "leading space kept")]
    #[test_case("a\u{1b}[31mb" => "a [31mb"; "escape")]
    #[test_case("web\u{202e}1" => "web 1"; "a bidi override copied with the name")]
    fn paste_is_text(text: &str) -> String {
        let mut picker = picker(&["a", "b"]);
        picker.paste(text);
        picker.query().to_owned()
    }

    #[test]
    fn a_paste_appends_to_the_query_and_moves_the_cursor_once() {
        let mut picker = picker(&["web1", "web2", "db"]);
        type_text(&mut picker, "we");
        picker.handle(Key::Down);
        picker.paste("b");
        assert_eq!(picker.query(), "web");
        assert_eq!(
            drawn(&mut picker, 5).1,
            Some(0),
            "a changed query resets the cursor"
        );
        picker.paste("\n");
        assert_eq!(picker.query(), "web");
    }

    #[test]
    fn a_typed_control_character_is_ignored() {
        let mut picker = picker(&["a"]);
        for c in ['\u{9b}', '\u{1b}', '\n', '\t', '\u{7f}'] {
            assert_eq!(picker.handle(Key::Char(c)), None);
        }
        assert_eq!(picker.query(), "");
    }

    #[test]
    fn an_edit_that_changes_nothing_keeps_the_cursor() {
        let mut picker = picker(&["a", "b", "c"]);
        picker.handle(Key::Down);
        for key in [
            Key::Backspace,
            Key::Ctrl('u'),
            Key::Ctrl('w'),
            Key::Ctrl('h'),
        ] {
            picker.handle(key);
        }
        assert_eq!(selected(&picker), "b");
    }

    #[test_case(&["a"], "" => "one a"; "a one-host config")]
    #[test_case(&["a", "b"], "" => "many 2"; "empty query and two hosts")]
    #[test_case(&["a", "b"], "b" => "one b"; "exact name")]
    #[test_case(&["a", "b"], "zz" => "none"; "no match")]
    #[test_case(&[], "" => "none"; "no hosts")]
    #[test_case(&["web", "web-2", "db"], "web" => "one web"; "exact beats a prefix match")]
    #[test_case(&["web1", "web2", "db"], "web" => "many 2"; "two loose matches")]
    #[test_case(&["stg-consul1 consul1.stg", "other"], "consul1.stg" => "one stg-consul1"; "alias")]
    #[test_case(&["db-prod # Postgres primary", "web"], "postgres" => "loose db-prod"; "only through the comment")]
    #[test_case(&["web", "web"], "web" => "one web"; "two entries share the name")]
    #[test_case(&["^web", "web-2"], "^web" => "one ^web"; "a name that starts with the prefix operator")]
    #[test_case(&["db$", "db-2"], "db$" => "one db$"; "a name that ends with the suffix operator")]
    #[test_case(&["a\\b", "ab"], "a\\b" => "one a\\b"; "a name with a backslash")]
    #[test_case(&["x ^web", "web-2"], "^web" => "one x"; "an alias that starts with the prefix operator")]
    fn resolve_settles_a_query_without_the_picker(hosts: &[&str], query: &str) -> String {
        resolve_over(hosts, query)
    }

    /// `Host bastion`, `Host bastion app1`, `Host x-one shared`, `Host x-two shared`: a later
    /// `Host` line keeps an earlier row's name as an alias.
    #[test_case("bastion" => "one bastion"; "the row named by the query beats an alias")]
    #[test_case("app1" => "one app1"; "a name only one row carries")]
    #[test_case("shared" => "many 2"; "an alias two rows share is left to the picker")]
    #[test_case("app" => "loose app1"; "one loose match")]
    #[test_case("x-" => "many 2"; "two loose matches")]
    #[test_case("zz" => "none"; "no match")]
    fn resolve_goes_to_the_row_a_repeated_name_names(query: &str) -> String {
        resolve_over(
            &["bastion", "app1 bastion", "x-one shared", "x-two shared"],
            query,
        )
    }

    /// `Host app1 bastion`, then `Host bastion`: the second line names its own row, after the
    /// row that carries `bastion` as an alias.
    #[test_case("bastion" => "one bastion"; "the row named by the query beats an earlier alias")]
    #[test_case("app1" => "one app1"; "the first row keeps its own name")]
    fn resolve_goes_to_the_row_an_earlier_alias_names(query: &str) -> String {
        resolve_over(&["app1 bastion", "bastion"], query)
    }

    fn resolve_over(hosts: &[&str], query: &str) -> String {
        match Picker::new(entries(hosts), query, &Recents::none()).resolve() {
            Resolution::One(entry) => format!("one {}", entry.host),
            Resolution::Loose(entry) => format!("loose {}", entry.host),
            Resolution::NoMatch => "none".to_owned(),
            Resolution::Many(count) => format!("many {count}"),
        }
    }

    #[test]
    fn resolve_counts_matches_whatever_the_cursor_did() {
        let mut picker = picker(&["a", "b", "c"]);
        picker.handle(Key::Down);
        picker.handle(Key::Down);
        assert!(matches!(picker.resolve(), Resolution::Many(3)));
        type_text(&mut picker, "c");
        assert!(matches!(picker.resolve(), Resolution::One(entry) if entry.host.as_str() == "c"));
    }

    #[test]
    fn listing_is_best_first_and_ignores_the_cursor() {
        let hosts = |picker: &Picker| -> Vec<String> {
            picker
                .listing()
                .iter()
                .map(|entry| entry.host.to_string())
                .collect()
        };
        let mut picker = picker(&["xxb", "a", "b"]);
        assert_eq!(hosts(&picker), ["xxb", "a", "b"], "file order when empty");

        picker.handle(Key::Down);
        picker.handle(Key::Down);
        assert_eq!(
            hosts(&picker),
            ["xxb", "a", "b"],
            "the cursor reorders nothing"
        );

        type_text(&mut picker, "b");
        assert_eq!(hosts(&picker), ["b", "xxb"], "ranked, not in file order");

        type_text(&mut picker, "zz");
        assert!(picker.listing().is_empty());
    }

    #[test]
    fn rows_are_the_listing_with_the_views_runs() {
        let mut picker = picker(&["a", "b", "c", "d", "e"]);
        picker.handle(Key::Down);
        picker.handle(Key::Down);
        picker.follow(1);
        let rows = picker.rows();
        let hosts: Vec<&str> = rows.iter().map(|row| row.host[0].text).collect();
        assert_eq!(
            hosts,
            ["a", "b", "c", "d", "e"],
            "every match, whatever the scroll"
        );

        type_text(&mut picker, "b");
        let rows = picker.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].host, [run("b", true)]);
        assert_eq!(rows[0].host, picker.view(1).rows[0].host);
    }

    fn recents(names: &[(&str, u64)]) -> Recents {
        let now = UNIX_EPOCH + Duration::from_secs(1_794_556_800);
        Recents::of(
            names
                .iter()
                .map(|&(name, ago)| (name, now - Duration::from_secs(ago))),
            now,
        )
    }

    #[test]
    fn history_never_moves_a_repeated_name_to_another_row() {
        let used = recents(&[("app1", 5)]);
        let picker = Picker::new(entries(&["bastion", "app1 bastion"]), "bastion", &used);
        assert!(
            matches!(picker.resolve(), Resolution::One(entry) if entry.host.as_str() == "bastion"),
            "app1 was used last and carries the name as an alias"
        );
    }

    #[test]
    fn the_cursor_starts_on_the_host_used_last_and_the_rows_say_when() {
        let used = recents(&[("c", 7200), ("b", 60)]);
        let mut picker = Picker::new(entries(&["a", "b", "c"]), "", &used);
        assert_eq!(selected(&picker), "b");
        picker.follow(10);
        let view = picker.view(10);
        assert!(view.recents);
        let rows: Vec<_> = view.rows.iter().map(|row| row.last).collect();
        assert_eq!(rows, ["1m", "2h", ""]);
        assert_eq!(drawn(&mut picker, 10).0, ["b", "c", "a"]);
    }

    #[test]
    fn the_view_has_no_age_when_no_host_has_one() {
        let mut picker = picker(&["a", "b"]);
        picker.follow(10);
        let view = picker.view(10);
        assert!(!view.recents);
        assert!(view.rows.iter().all(|row| row.last.is_empty()));
        let other = Picker::new(entries(&["a", "b"]), "", &recents(&[("gone", 5)]));
        assert!(!other.view(10).recents, "a name no host has is no history");
    }

    #[test]
    fn the_age_column_is_there_for_the_whole_session_whatever_the_query() {
        let used = recents(&[("b", 60)]);
        let mut picker = Picker::new(entries(&["a", "b"]), "", &used);
        type_text(&mut picker, "a");
        let view = picker.view(10);
        assert!(view.recents, "no matched row has an age, the column stays");
        assert!(view.rows.iter().all(|row| row.last.is_empty()));
    }

    #[test_case(""; "empty")]
    #[test_case("web"; "a prefix")]
    #[test_case("web-2"; "an exact name")]
    #[test_case("db"; "one loose match")]
    #[test_case("zz"; "nothing")]
    fn history_changes_the_order_and_never_what_resolve_says(query: &str) {
        let hosts = ["web", "web-2", "web-3", "db"];
        let used = recents(&[("web-3", 5), ("db", 9)]);
        let with = Picker::new(entries(&hosts), query, &used);
        let without = Picker::new(entries(&hosts), query, &Recents::none());
        let shape = |picker: &Picker| match picker.resolve() {
            Resolution::One(entry) => format!("one {}", entry.host),
            Resolution::Loose(entry) => format!("loose {}", entry.host),
            Resolution::NoMatch => "none".to_owned(),
            Resolution::Many(count) => format!("many {count}"),
        };
        assert_eq!(shape(&with), shape(&without));
        let sorted = |picker: &Picker| {
            let mut names: Vec<String> = picker
                .listing()
                .iter()
                .map(|e| e.host.to_string())
                .collect();
            names.sort();
            names
        };
        assert_eq!(sorted(&with), sorted(&without));
    }

    #[test]
    fn listing_is_the_view_order_read_top_down() {
        let names: Vec<String> = (0..12).map(|n| format!("h{n:02}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        for query in ["", "h1", "'h0", "!h0"] {
            let mut picker = Picker::new(entries(&names), query, &Recents::none());
            for _ in 0..3 {
                picker.handle(Key::Down);
            }
            let listed: Vec<String> = picker
                .listing()
                .iter()
                .map(|entry| entry.host.to_string())
                .collect();
            let (drawn, _) = drawn(&mut picker, 20);
            assert!(!listed.is_empty(), "{query:?}");
            assert_eq!(drawn, listed, "{query:?}");
        }
    }

    #[test]
    fn f1_toggles_the_help_and_question_mark_does_only_on_an_empty_query() {
        let mut picker = picker(&["a", "b"]);
        assert!(!picker.help_open());
        assert_eq!(picker.handle(Key::F(1)), None);
        assert!(picker.help_open());
        picker.handle(Key::F(1));
        assert!(!picker.help_open());

        picker.handle(Key::Char('?'));
        assert!(picker.help_open(), "? on an empty query opens it");
        picker.handle(Key::Char('?'));
        assert!(!picker.help_open(), "and closes it");
        assert_eq!(picker.view(1).query, "", "? is not typed on an empty query");

        type_text(&mut picker, "a");
        picker.handle(Key::Char('?'));
        assert!(!picker.help_open());
        assert_eq!(picker.view(1).query, "a?", "with a query, ? is a character");
        picker.handle(Key::F(1));
        assert!(picker.help_open(), "F1 works whatever the query");
    }

    #[test]
    fn other_function_keys_do_nothing() {
        let mut picker = picker(&["a", "b"]);
        for n in (2..=12).chain([0]) {
            assert_eq!(picker.handle(Key::F(n)), None);
        }
        assert!(!picker.help_open());
        assert_eq!(selected(&picker), "a");
    }

    #[test]
    fn esc_closes_the_help_before_it_cancels() {
        let mut picker = picker(&["a", "b"]);
        picker.handle(Key::F(1));
        assert_eq!(picker.handle(Key::Esc), None);
        assert!(!picker.help_open());
        assert_eq!(picker.handle(Key::Esc), Some(Outcome::Cancel));
    }

    #[test]
    fn the_cancel_chords_quit_even_with_the_help_open() {
        for key in [
            Key::Ctrl('c'),
            Key::Ctrl('g'),
            Key::Ctrl('q'),
            Key::Ctrl('d'),
        ] {
            let mut picker = picker(&["a"]);
            picker.handle(Key::F(1));
            assert_eq!(picker.handle(key), Some(Outcome::Cancel), "{key:?}");
        }
    }

    #[test]
    fn the_help_is_not_modal() {
        let mut picker = picker(&["a-1", "a-2", "b"]);
        picker.handle(Key::F(1));
        type_text(&mut picker, "a");
        assert!(picker.help_open(), "typing keeps it open");
        picker.handle(Key::Down);
        assert_eq!(selected(&picker), "a-2", "so do the arrows");
        assert_eq!(
            picked(picker.handle(Key::Enter)).as_deref(),
            Some("a-2"),
            "and Enter still picks"
        );
    }

    #[test]
    fn editing_keys() {
        let mut picker = picker(&["a"]);
        type_text(&mut picker, "ab cd");
        assert_eq!(picker.view(1).query, "ab cd");
        picker.handle(Key::Backspace);
        assert_eq!(picker.view(1).query, "ab c");
        picker.handle(Key::Ctrl('w'));
        assert_eq!(picker.view(1).query, "ab ");
        picker.handle(Key::Ctrl('w'));
        assert_eq!(picker.view(1).query, "");
        type_text(&mut picker, "xy");
        picker.handle(Key::Ctrl('u'));
        assert_eq!(picker.view(1).query, "");
    }

    #[test]
    fn delete_word_is_unix_word_rubout() {
        let cases = [
            ("", ""),
            ("one", ""),
            ("one two", "one "),
            ("one two  ", "one "),
            ("  one", "  "),
            ("a b\u{2014}c", "a "),
        ];
        for (before, want) in cases {
            let mut query = before.to_owned();
            delete_word(&mut query);
            assert_eq!(query, want, "{before:?}");
        }
    }

    #[test]
    fn view_counts_and_cuts_hits_into_runs() {
        let entry = Entry {
            env: "LAB".to_owned(),
            host: Host::literal("web-a").unwrap(),
            what: "build box".to_owned(),
            aliases: Vec::new(),
            hostname: None,
            user: None,
            hop: None,
        };
        let picker = Picker::new(vec![entry], "^lab box", &Recents::none());
        let view = picker.view(3);
        assert_eq!((view.matched, view.total, view.query), (1, 1, "^lab box"));
        let row = &view.rows[0];
        assert_eq!(row.env, [run("LAB", true)]);
        assert_eq!(row.host, [run("web-a", false)]);
        assert_eq!(row.what, [run("build ", false), run("box", true)]);
        assert!(row.selected);
    }

    #[test]
    fn view_reflows_when_the_window_grows() {
        let names: Vec<String> = (0..10).map(|n| format!("h{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut picker = picker(&names);
        for _ in 0..9 {
            picker.handle(Key::Down);
        }
        assert_eq!(
            drawn(&mut picker, 3),
            (strings(&["h7", "h8", "h9"]), Some(2))
        );
        let (visible, at) = drawn(&mut picker, 10);
        assert_eq!(visible.len(), 10);
        assert_eq!(at, Some(9));
    }

    #[test]
    fn every_host_is_one_line_whatever_it_has() {
        let mut picker = picker(&["a # build box", "b", "c # bastion", "d"]);
        let drawn = |picker: &mut Picker, room| {
            picker.follow(room);
            let view = picker.view(room);
            let hosts: Vec<String> = view
                .rows
                .iter()
                .map(|row| row.host.iter().map(|run| run.text).collect())
                .collect();
            (hosts, view.rows.iter().position(|r| r.selected))
        };
        assert_eq!(drawn(&mut picker, 3), (strings(&["a", "b", "c"]), Some(0)));
        picker.handle(Key::Down);
        picker.handle(Key::Down);
        assert_eq!(
            drawn(&mut picker, 3),
            (strings(&["a", "b", "c"]), Some(2)),
            "c is still in view"
        );
        picker.handle(Key::Down);
        assert_eq!(
            drawn(&mut picker, 3),
            (strings(&["b", "c", "d"]), Some(2)),
            "d is the last"
        );
    }

    #[test]
    fn view_says_whether_the_help_is_open() {
        let mut picker = picker(&["a", "b"]);
        assert!(!picker.view(2).help);
        picker.handle(Key::F(1));
        assert!(picker.view(2).help);
        picker.handle(Key::Esc);
        assert!(!picker.view(2).help);
    }

    /// The page the help shows, as `(page, pages)`, or `None` while it is closed.
    fn help_page(picker: &Picker) -> Option<(usize, usize)> {
        let view = picker.view(1);
        assert_eq!(view.help, picker.help_open());
        view.help_page.map(|page| (page.page, page.pages))
    }

    // 80x16 gives the list and the help eight rows: three pages of five keys, the last of two.
    const PAGED: u16 = 8;

    #[test]
    fn on_a_short_terminal_f1_turns_the_help_s_pages_then_closes_it() {
        let mut picker = picker(&["a", "b"]);
        picker.fit_help(PAGED);
        picker.handle(Key::F(1));
        assert_eq!(help_page(&picker), Some((1, 3)));
        assert_eq!(picker.view(1).help_page.unwrap().keys, &BINDINGS[..5]);
        picker.handle(Key::F(1));
        assert_eq!(help_page(&picker), Some((2, 3)));
        assert_eq!(picker.view(1).help_page.unwrap().keys, &BINDINGS[5..10]);
        picker.handle(Key::F(1));
        assert_eq!(help_page(&picker), Some((3, 3)));
        assert_eq!(picker.view(1).help_page.unwrap().keys, &BINDINGS[10..]);
        picker.handle(Key::F(1));
        assert_eq!(help_page(&picker), None);
        assert!(!picker.help_open());
        picker.handle(Key::F(1));
        assert_eq!(
            help_page(&picker),
            Some((1, 3)),
            "reopening starts at page 1"
        );
    }

    #[test]
    fn question_mark_turns_the_pages_on_an_empty_query_and_is_typed_on_any_other() {
        let mut picker = picker(&["a", "b"]);
        picker.fit_help(PAGED);
        picker.handle(Key::Char('?'));
        assert_eq!(help_page(&picker), Some((1, 3)));
        picker.handle(Key::Char('?'));
        assert_eq!(help_page(&picker), Some((2, 3)));
        picker.handle(Key::Char('?'));
        assert_eq!(help_page(&picker), Some((3, 3)));
        picker.handle(Key::Char('?'));
        assert_eq!(help_page(&picker), None);
        assert_eq!(picker.view(1).query, "");

        picker.handle(Key::F(1));
        type_text(&mut picker, "a?");
        assert_eq!(picker.view(1).query, "a?");
        assert_eq!(
            help_page(&picker),
            Some((1, 3)),
            "? is typed, the page stays"
        );
    }

    #[test]
    fn esc_closes_the_help_from_any_page_and_it_reopens_at_page_1() {
        let mut picker = picker(&["a", "b"]);
        picker.fit_help(PAGED);
        picker.handle(Key::F(1));
        picker.handle(Key::F(1));
        assert_eq!(help_page(&picker), Some((2, 3)));
        assert_eq!(picker.handle(Key::Esc), None);
        assert!(!picker.help_open());
        picker.handle(Key::F(1));
        assert_eq!(help_page(&picker), Some((1, 3)));
    }

    #[test]
    fn a_resize_shows_the_page_that_holds_the_first_key_of_the_page_it_was_on() {
        let mut picker = picker(&["a", "b"]);
        picker.fit_help(PAGED);
        picker.handle(Key::F(1));
        picker.handle(Key::F(1));
        let sixth = BINDINGS[5];
        assert_eq!(picker.view(1).help_page.unwrap().keys[0], sixth);

        picker.fit_help(6);
        assert_eq!(help_page(&picker), Some((2, 4)), "three to a page");
        assert!(picker.view(1).help_page.unwrap().keys.contains(&sixth));
        picker.handle(Key::F(1));
        assert_eq!(help_page(&picker), Some((3, 4)), "f1 goes on from there");

        picker.fit_help(16);
        assert_eq!(help_page(&picker), Some((1, 1)), "every key fits");
        picker.handle(Key::F(1));
        assert!(!picker.help_open());
    }

    #[test]
    fn with_no_room_for_the_help_it_is_open_but_has_nothing_to_draw_and_f1_closes_it() {
        let mut picker = picker(&["a", "b"]);
        picker.fit_help(2);
        picker.handle(Key::F(1));
        assert!(picker.help_open());
        assert_eq!(help_page(&picker), None);
        picker.handle(Key::F(1));
        assert!(!picker.help_open());
    }

    #[test]
    fn the_window_moves_on_follow_and_view_leaves_it_alone() {
        let mut picker = picker(&["a", "b", "c", "d", "e"]);
        for _ in 0..4 {
            picker.handle(Key::Down);
        }
        let before = picker.view(2);
        assert!(
            before.rows.iter().all(|row| !row.selected),
            "view alone does not scroll to the cursor"
        );
        assert_eq!(before.rows.len(), 2);
        assert_eq!(
            drawn(&mut picker, 2),
            (strings(&["d", "e"]), Some(1)),
            "follow brings the cursor into view"
        );
    }

    #[test]
    fn a_suggestion_shows_while_the_first_query_matches_nothing() {
        let mut picker = Picker::new(entries(&["web", "db"]), "lsx", &Recents::none());
        picker.suggest("keyway list".to_owned());
        assert_eq!(picker.view(5).suggestion, Some("keyway list"));

        picker.handle(Key::Down);
        picker.handle(Key::F(1));
        picker.handle(Key::F(1));
        assert_eq!(
            picker.view(5).suggestion,
            Some("keyway list"),
            "keys that leave the query alone keep it"
        );

        type_text(&mut picker, "z");
        assert_eq!(picker.view(5).suggestion, None, "one more key drops it");
        picker.handle(Key::Backspace);
        assert_eq!(picker.query(), "lsx");
        assert_eq!(
            picker.view(5).suggestion,
            None,
            "it was for what was typed on the command line, not what is typed now"
        );
    }

    #[test]
    fn a_suggestion_never_shows_beside_a_match() {
        let mut picker = Picker::new(entries(&["lsx-1", "db"]), "lsx", &Recents::none());
        picker.suggest("keyway list".to_owned());
        assert_eq!(picker.view(5).matched, 1);
        assert_eq!(picker.view(5).suggestion, None);

        let picker = Picker::new(entries(&["web"]), "lsx", &Recents::none());
        assert_eq!(picker.view(5).suggestion, None, "none was given");
    }

    fn lenient(hosts: &[&str], query: &str) -> Picker {
        Picker::with_fallbacks(entries(hosts), query, &Recents::none())
    }

    fn found(picker: &Picker) -> String {
        let command = |command: &SshCommand| {
            let SshCommand {
                destination,
                ignored,
            } = command;
            format!("{destination} without [{}]", ignored.join(", "))
        };
        let how = match picker.found_by() {
            Reading::Typed => "typed".to_owned(),
            Reading::Pasted(pasted) => format!("pasted {}", command(pasted)),
            Reading::Near(None) => "near".to_owned(),
            Reading::Near(Some(pasted)) => format!("near {}", command(pasted)),
        };
        let hosts: Vec<&str> = picker.listing().iter().map(|e| e.host.as_str()).collect();
        format!("{how}: {}", hosts.join(" "))
    }

    #[test_case("web" => "typed: web web-2 Web-9 runbook"; "a query that matches")]
    #[test_case("ssh web" => "typed: runbook"; "a what with every word of the command")]
    #[test_case("ssh web-2" => "pasted web-2 without []: web-2"; "a command with a host")]
    #[test_case("ssh -p 22 db" => "pasted db without [-p 22]: db-prod"; "a command with part of a name")]
    #[test_case("ssh root@web-2" => "pasted web-2 without [user root]: web-2"; "a command with a user")]
    #[test_case("ssh ^odd uptime" => "pasted ^odd without [command uptime]: ^odd"; "a destination is text, not an operator")]
    #[test_case("wbe-2" => "near: web-2"; "neighbours swapped")]
    #[test_case("wb-2" => "near: web-2"; "a letter missing")]
    #[test_case("web-22" => "near: web-2"; "a letter too many")]
    #[test_case("WEB-3" => "typed: "; "a capital is taken as written")]
    #[test_case("web-3" => "near: web-2 Web-9"; "a wrong letter, whatever the case of the name")]
    #[test_case("pg-primry" => "near: db-prod"; "an alias")]
    #[test_case("root@wbe-2" => "near: web-2"; "a user before the typo")]
    #[test_case("ssh -v wbe-2" => "near wbe-2 without [-v]: web-2"; "a typo in a command")]
    #[test_case("xx-prod" => "typed: "; "two edits")]
    #[test_case("wx" => "typed: "; "two letters are too few")]
    #[test_case("wbe" => "near: web"; "three letters are enough")]
    #[test_case("!b" => "typed: ^odd"; "an exclusion that leaves a host")]
    #[test_case("^eb-2" => "typed: "; "a search is not a typo")]
    #[test_case("" => "typed: web web-2 Web-9 db-prod ^odd runbook"; "no query")]
    #[test_case("ssh" => "typed: runbook"; "ssh alone")]
    fn a_fallback_is_tried_only_when_nothing_before_it_finds_a_host(query: &str) -> String {
        let hosts = [
            "web",
            "web-2",
            "Web-9",
            "db-prod pg-primary",
            "^odd",
            "runbook # use ssh web first",
        ];
        found(&lenient(&hosts, query))
    }

    #[test]
    fn an_excluded_host_is_not_offered_as_a_near_name() {
        assert_eq!(found(&lenient(&["web"], "!web")), "typed: ");
    }

    #[test_case("prod root@web" => "typed: "; "another word that no host has")]
    #[test_case("root@web" => "typed: web"; "a user and a host")]
    fn a_word_before_user_at_host_still_has_to_match(query: &str) -> String {
        found(&Picker::new(
            entries(&["web", "db"]),
            query,
            &Recents::none(),
        ))
    }

    #[test_case("ssh web" => "one web"; "a whole name")]
    #[test_case("ssh pg" => "one db-prod"; "an alias of one host")]
    #[test_case("ssh web -v" => "many 2"; "a whole name with something ignored")]
    #[test_case("ssh db" => "many 1"; "one loose match")]
    #[test_case("wbe" => "none"; "one near name")]
    #[test_case("ssh wbe" => "none"; "one near name in a command")]
    fn a_fallback_settles_only_on_a_command_that_is_a_whole_name(query: &str) -> String {
        match lenient(&["web", "web-2", "db-prod pg"], query).resolve() {
            Resolution::One(entry) => format!("one {}", entry.host),
            Resolution::Loose(entry) => format!("loose {}", entry.host),
            Resolution::NoMatch => "none".to_owned(),
            Resolution::Many(count) => format!("many {count}"),
        }
    }

    #[test_case("wbe", "web"; "a near name")]
    #[test_case("ssh -p 22 web", "web"; "a command with something ignored")]
    #[test_case("ssh db", "db-prod"; "a command that is not a whole name")]
    fn enter_takes_what_a_fallback_found_only_once_a_frame_showed_it(query: &str, host: &str) {
        let mut picker = lenient(&["web", "db-prod"], "");
        picker.drawn();
        type_text(&mut picker, query);
        assert_eq!(picker.handle(Key::Enter), None, "typed ahead of the frame");
        assert_eq!(picker.query(), query);
        picker.drawn();
        assert_eq!(picked(picker.handle(Key::Enter)).as_deref(), Some(host));
    }

    #[test]
    fn enter_ahead_of_the_frame_takes_no_other_host_than_the_command_names() {
        let mut picker = lenient(&["web", "web-2"], "");
        picker.follow(5);
        picker.drawn();
        picker.paste("ssh web");
        picker.handle(Key::Down);
        assert_eq!(selected(&picker), "web-2");
        assert_eq!(picker.handle(Key::Enter), None);
        picker.follow(5);
        picker.drawn();
        assert_eq!(picked(picker.handle(Key::Enter)).as_deref(), Some("web-2"));
    }

    #[test_case(2, "web-2"; "a row of the frame")]
    #[test_case(1, "none"; "below the frame")]
    fn enter_after_a_move_takes_a_found_host_the_frame_had(room: usize, want: &str) {
        let mut picker = lenient(&["web-1", "web-2"], "web-3");
        picker.follow(room);
        picker.drawn();
        picker.handle(Key::Down);
        let taken = picked(picker.handle(Key::Enter));
        assert_eq!(taken.as_deref().unwrap_or("none"), want);
    }

    #[test]
    fn a_letter_typed_and_deleted_leaves_what_the_frame_showed() {
        let mut picker = lenient(&["web-1", "web-2"], "web-3");
        picker.drawn();
        type_text(&mut picker, "z");
        picker.handle(Key::Backspace);
        assert_eq!(
            picked(picker.handle(Key::Enter)).as_deref(),
            Some("web-1"),
            "still on the screen"
        );

        picker.handle(Key::Down);
        picker.drawn();
        type_text(&mut picker, "z");
        picker.handle(Key::Backspace);
        assert_eq!(selected(&picker), "web-1");
        assert_eq!(
            picker.handle(Key::Enter),
            None,
            "the screen has the cursor on web-2"
        );
    }

    #[test_case("web"; "as typed")]
    #[test_case("ssh web"; "a command that is a whole name")]
    fn enter_ahead_of_the_frame_takes_the_host_the_query_names(query: &str) {
        let mut picker = lenient(&["web-2", "web"], "");
        type_text(&mut picker, query);
        assert_eq!(picked(picker.handle(Key::Enter)).as_deref(), Some("web"));
    }

    #[test]
    fn the_host_used_last_is_the_first_near_name() {
        let used = recents(&[("web-2", 60)]);
        let picker = Picker::with_fallbacks(entries(&["web-1", "web-2"]), "web-3", &used);
        assert_eq!(found(&picker), "near: web-2 web-1");
    }

    #[test]
    fn a_near_name_is_not_bold_and_a_destination_is() {
        let picker = lenient(&["web"], "wbe");
        assert_eq!(picker.view(1).rows[0].host, [run("web", false)]);
        let picker = lenient(&["web"], "ssh -v we");
        assert_eq!(
            picker.view(1).rows[0].host,
            [run("we", true), run("b", false)]
        );
    }

    #[test]
    fn a_suggested_command_stays_beside_near_names() {
        let mut picker = lenient(&["lsa"], "lsx");
        picker.suggest("keyway list".to_owned());
        assert_eq!(picker.view(5).matched, 1);
        assert_eq!(picker.view(5).suggestion, Some("keyway list"));
    }

    #[test]
    fn runs_round_trip_with_non_ascii() {
        let got = runs("LAB — x", &[0..1, 4..7]);
        assert_eq!(
            got,
            [
                run("L", true),
                run("AB ", false),
                run("—", true),
                run(" x", false)
            ]
        );
        assert_eq!(runs("", &[]), []);
        assert_eq!(runs("abc", &[]), [run("abc", false)]);
        let all = 0..3;
        assert_eq!(runs("abc", std::slice::from_ref(&all)), [run("abc", true)]);
    }
}
