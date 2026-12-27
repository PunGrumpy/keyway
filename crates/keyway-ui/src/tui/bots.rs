use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use keyway_core::{
    BINDINGS, Entry, Host, Outcome, Picker, Preview, Previews, Reading, Recents, Reply, Resolution,
    ResolveError, SshCommand, Worker, printable,
};
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::{Terminal, TerminalOptions, Viewport};

use super::app::App;
use super::glass::{Glass, wide};
use super::plan::Space;
use super::screen::Screen;
use super::table::PLACEHOLDER;
use crate::ColorConfig;
use crate::text::columns;

const BOTS: u64 = 300;

#[derive(Clone, Debug, Default)]
struct Game {
    files: Vec<File>,
    recents: Vec<(String, u64)>,
    query: String,
    suggest: bool,
    color: bool,
    size: (u16, u16),
    steps: Vec<Step>,
}

#[derive(Clone, Debug, Default)]
struct File {
    label: String,
    hosts: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
enum Step {
    Batch(Vec<Input>),
    Answer(usize, Answer),
    Unread(usize, Answer),
    There(u16, u16),
    Peek,
}

#[derive(Clone, Debug)]
enum Input {
    Key(KeyCode, KeyModifiers),
    Paste(String),
    Resize(u16, u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Route,
    Rejected,
    Timeout,
    NoSsh,
    Superseded,
}

type Checked = Result<(), String>;

macro_rules! check {
    ($holds:expr, $($why:tt)+) => {
        if !$holds {
            return Err(format!($($why)+));
        }
    };
}

fn terminal(space: Space) -> Terminal<Glass> {
    Terminal::with_options(
        Glass::new(space.cols, space.rows),
        TerminalOptions {
            viewport: Viewport::Fixed(space.area()),
        },
    )
    .unwrap()
}

struct Bot<'a> {
    app: App<'a>,
    terminal: Terminal<Glass>,
    worker: Worker,
    size: (u16, u16),
    names: Vec<String>,
    asked: Vec<Host>,
    answered: HashMap<String, Answer>,
    page: usize,
    entries: Vec<Entry>,
    recents: &'a Recents,
    ahead: bool,
    shown: Option<(String, usize)>,
}

struct Home(PathBuf);

impl Home {
    fn new() -> Home {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let home = std::env::temp_dir().join(format!(
            "keyway-bots-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(home.join(".ssh")).unwrap();
        Home(home)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Game {
    fn entries(&self) -> Vec<Entry> {
        thread_local! {
            static HOME: Home = Home::new();
        }
        HOME.with(|home| {
            self.write(&home.0.join(".ssh"));
            keyway_core::load(&home.0).unwrap().entries
        })
    }

    fn write(&self, ssh: &Path) {
        let mut root = String::new();
        for (at, file) in self.files.iter().enumerate() {
            root.push_str(&format!("Include f{at}\n"));
            let mut text = format!("# {}\n\n", file.label);
            for (what, names) in &file.hosts {
                if !what.is_empty() {
                    text.push_str(&format!("# {what}\n"));
                }
                text.push_str(&format!("Host {names}\n"));
            }
            fs::write(ssh.join(format!("f{at}")), text).unwrap();
        }
        fs::write(ssh.join("config"), root).unwrap();
    }

    fn play(&self) -> Checked {
        let entries = self.entries();
        let now = UNIX_EPOCH + Duration::from_secs(1_794_556_800);
        let recents = Recents::of(
            self.recents
                .iter()
                .map(|(name, ago)| (name.as_str(), now - Duration::from_secs(*ago))),
            now,
        );
        let colors = if self.color {
            ColorConfig::new(true, false, &|_| None)
        } else {
            ColorConfig::none()
        };
        let screen = Screen::new(&entries, colors);
        let names: Vec<String> = entries.iter().map(|e| e.host.to_string()).collect();
        let mut picker = Picker::with_fallbacks(entries.clone(), &self.query, &recents);
        if self.suggest {
            picker.suggest("keyway list".to_owned());
        }
        let (mut previews, worker) = Previews::with_worker();
        let space = Space::reported(self.size.0, self.size.1);
        let mut bot = Bot {
            app: App::new(space, &screen, &mut picker, &mut previews),
            terminal: terminal(space),
            worker,
            size: self.size,
            names,
            asked: Vec::new(),
            answered: HashMap::new(),
            page: 0,
            entries,
            recents: &recents,
            ahead: true,
            shown: None,
        };
        bot.frame().map_err(|why| format!("first frame || {why}"))?;
        for (at, step) in self.steps.iter().enumerate() {
            bot.step(step)
                .map_err(|why| format!("step {at}, {step:?} || {why}"))?;
        }
        bot.leave().map_err(|why| format!("leaving || {why}"))
    }

    fn fails(&self) -> Option<String> {
        match catch_unwind(AssertUnwindSafe(|| self.play())) {
            Ok(played) => played.err(),
            Err(panic) => Some(format!(
                "panicked: {}",
                panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_default()
            )),
        }
    }
}

impl Bot<'_> {
    fn step(&mut self, step: &Step) -> Checked {
        match step {
            Step::Batch(inputs) => {
                for input in inputs {
                    self.input(input)?;
                }
                self.frame()
            }
            Step::Answer(which, answer) => {
                self.answer(*which, *answer);
                self.settle()
            }
            Step::Unread(which, answer) => {
                self.answer(*which, *answer);
                Ok(())
            }
            Step::There(cols, rows) => {
                self.settle()?;
                let before = self.terminal.backend().clone();
                let back = self.size;
                self.input(&Input::Resize(*cols, *rows))?;
                self.frame()?;
                self.input(&Input::Resize(back.0, back.1))?;
                self.frame()?;
                self.same(&before, "a resize there and back")
            }
            Step::Peek if self.app.picker.help_open() => Ok(()),
            Step::Peek => {
                self.settle()?;
                let before = self.terminal.backend().clone();
                self.press(KeyCode::F(1))?;
                self.frame()?;
                self.press(KeyCode::Esc)?;
                self.frame()?;
                self.same(&before, "opening the help and closing it")
            }
        }
    }

    fn same(&self, before: &Glass, what: &str) -> Checked {
        let after = self.terminal.backend();
        check!(
            before == after,
            "{what} changed the screen\nbefore:\n{before}\nafter:\n{after}"
        );
        Ok(())
    }

    fn settle(&mut self) -> Checked {
        self.app.idle();
        if self.app.stale {
            return self.frame();
        }
        self.look()
    }

    fn frame(&mut self) -> Checked {
        self.app.draw(&mut self.terminal).unwrap();
        self.page = usize::from(self.app.plan().list);
        if std::mem::take(&mut self.ahead) {
            self.fallen_back()?;
        }
        self.shown = Some((self.app.picker.query().to_owned(), self.cursor()));
        self.look()
    }

    fn fallen_back(&self) -> Checked {
        let query = self.app.picker.query();
        let typed = Picker::new(self.entries.clone(), query, self.recents);
        let typed = typed.listing();
        let listed = self.app.picker.listing();
        let as_typed = *self.app.picker.found_by() == Reading::Typed;
        check!(
            as_typed == (listed == typed) && (as_typed || typed.is_empty() && !listed.is_empty()),
            "{query:?} matches {} hosts and lists {} by {:?}",
            typed.len(),
            listed.len(),
            self.app.picker.found_by()
        );
        Ok(())
    }

    fn guessed(&self) -> bool {
        *self.app.picker.found_by() != Reading::Typed
            && !matches!(self.app.picker.resolve(), Resolution::One(_))
    }

    fn look(&mut self) -> Checked {
        while let Some(host) = self.worker.next() {
            check!(
                !self.asked.contains(&host),
                "ssh asked twice for \"{host}\""
            );
            self.asked.push(host);
        }
        let glass = self.terminal.backend().clone();
        let mut fresh = terminal(Space {
            cols: glass.cols,
            rows: glass.rows,
        });
        self.app.draw(&mut fresh).unwrap();
        self.same(
            fresh.backend(),
            "drawing only what changed, not everything,",
        )?;
        self.listed()?;
        self.shown(&glass)
            .map_err(|why| format!("{why}\nthe screen is:\n{glass}"))?;
        self.enter()
    }

    fn listed(&self) -> Checked {
        let listing = self.listing();
        let unique: HashSet<&String> = listing.iter().collect();
        check!(unique.len() == listing.len(), "listed twice: {listing:?}");
        check!(
            listing.iter().all(|name| self.names.contains(name)),
            "a host from nowhere: {listing:?}"
        );
        if self.app.picker.query().trim().is_empty() {
            check!(
                listing.len() == self.names.len(),
                "an empty filter lists {} of {}",
                listing.len(),
                self.names.len()
            );
        }
        check!(
            self.app.picker.selected().is_some() != listing.is_empty(),
            "a selection exactly when something matches"
        );
        Ok(())
    }

    fn listing(&self) -> Vec<String> {
        self.app
            .picker
            .listing()
            .iter()
            .map(|entry| entry.host.to_string())
            .collect()
    }

    fn cursor(&self) -> usize {
        let selected = self.app.picker.selected().map(Host::as_str);
        self.listing()
            .iter()
            .position(|name| Some(name.as_str()) == selected)
            .unwrap_or(0)
    }

    fn enter(&mut self) -> Checked {
        let selected = self.app.picker.selected().cloned();
        match self.app.picker.handle(keyway_core::Key::Enter) {
            Some(Outcome::Pick(entry)) => check!(
                Some(&entry.host) == selected.as_ref(),
                "Enter connects to {}, not {selected:?}",
                entry.host
            ),
            Some(Outcome::NoMatch) => check!(selected.is_none(), "Enter lost {selected:?}"),
            other => return Err(format!("Enter did {other:?}")),
        }
        Ok(())
    }

    fn shown(&self, glass: &Glass) -> Checked {
        let plan = self.app.plan();
        let panel = plan.panel;
        let outer = Rect::new(panel.left, panel.top, panel.cols, panel.rows);
        let inner = if panel.border {
            Rect::new(outer.x + 1, outer.y + 1, outer.width - 2, outer.height - 2)
        } else {
            outer
        };
        frame_of(glass, outer, panel.border)?;
        for y in 0..glass.rows {
            for x in 0..glass.cols {
                let Some(cell) = glass.at(x, y) else { continue };
                let symbol = cell.symbol();
                check!(
                    plain(symbol) == symbol,
                    "{symbol:?} at {x},{y} is a character that hides or moves text"
                );
                let mark = symbol
                    .chars()
                    .next()
                    .is_some_and(|c| wide(&c.to_string()) == 0);
                let before = x.checked_sub(1).map(|x| glass.symbol(x, y));
                check!(
                    !mark || before.is_none_or(|before| before == " "),
                    "the mark in {symbol:?} at {x},{y} left its letter {before:?}"
                );
            }
        }

        let view = self.app.picker.view(usize::from(plan.list));
        let top = inner.y + 1 + u16::from(plan.gap);
        let left = inner.x + 2;
        let right = inner.right().saturating_sub(2);
        let mut bars = Vec::new();
        for y in 0..glass.rows {
            for x in 0..glass.cols {
                let bar = |cell: &ratatui::buffer::Cell| cell.modifier.contains(Modifier::REVERSED);
                if glass.at(x, y).is_some_and(bar) && !bars.contains(&y) {
                    bars.push(y);
                }
            }
        }
        if plan.list > 0 && view.matched > 0 {
            let chosen = view.rows.iter().position(|row| row.selected);
            let Some(chosen) = chosen else {
                return Err("the selected host is not on the screen".to_owned());
            };
            if inner.width >= 3 {
                let want = top + u16::try_from(chosen).unwrap();
                check!(bars == [want], "the bar is on {bars:?}, not row {want}");
            }
            let room = usize::from(plan.list).min(view.matched);
            check!(
                view.rows.len() == room,
                "{} rows drawn where {room} fit",
                view.rows.len()
            );
            for (row, y) in view.rows.iter().zip(top..) {
                let line = glass.text(left, right, y);
                row_says(row, line.trim_end(), inner.width)
                    .map_err(|why| format!("row {y}: {why}"))?;
            }
        } else {
            check!(bars.is_empty(), "a bar on {bars:?} with nothing selected");
        }

        self.prompt(glass, inner, &view)?;
        if plan.gap {
            let line = glass.text(left, right, inner.y + 1);
            says_how(view.reading, line.trim_end(), inner.width)?;
        }
        if plan.hint && inner.width >= 40 {
            self.route(glass.text(left, right, inner.bottom() - 1).trim_end())?;
        }
        Ok(())
    }

    fn prompt(&self, glass: &Glass, inner: Rect, view: &keyway_core::View<'_>) -> Checked {
        let (x, y) = glass.cursor;
        check!(
            x < glass.cols && y < glass.rows,
            "the cursor is outside the terminal at {x},{y}"
        );
        check!(
            y == inner.y && (inner.left()..inner.right()).contains(&x),
            "the cursor is off the prompt at {x},{y}"
        );
        let end = inner.right().saturating_sub(1);
        let line = glass.text(inner.x + 1, end, y);
        if view.rows.is_empty()
            && let Some(host) = self.app.picker.selected()
        {
            let near = matches!(view.reading, Reading::Near(_));
            let name = plain(host.as_str()).trim().to_owned();
            let name = format!(
                "{}{name}{}",
                if near { "near " } else { "" },
                ignored(view.reading).map_or(String::new(), |i| format!(", ignoring {i}"))
            );
            let name = name.trim_end();
            let said = line.trim();
            if inner.width >= 12 {
                let cut = said
                    .strip_suffix('…')
                    .is_some_and(|kept| !kept.is_empty() && name.starts_with(kept));
                check!(
                    said.ends_with(&name) || cut,
                    "the prompt says {said:?}, not {name:?}"
                );
            }
            return Ok(());
        }
        if inner.width < 5 {
            return Ok(());
        }
        let query = plain(view.query);
        if query.is_empty() {
            check!(x == inner.x + 2, "the cursor is not at the start: {x}");
            let kept = line.trim();
            check!(
                PLACEHOLDER.starts_with(kept) || kept.starts_with(PLACEHOLDER),
                "the placeholder reads {kept:?}"
            );
            return Ok(());
        }
        if wide(&query) == 0 {
            return Ok(());
        }
        let near = matches!(view.reading, Reading::Near(_));
        check!(
            !near || self.app.plan().gap || inner.width < 28 || line.contains(" near"),
            "the prompt does not say the names are near: {line:?}"
        );
        let typed = glass.text(inner.x + 2, x, y);
        check!(
            query.ends_with(&typed) && (!typed.is_empty() || inner.width < 16),
            "before the cursor is {typed:?}, not the end of {query:?}"
        );
        check!(
            glass.symbol(x, y) == " " && glass.at(x, y).is_some(),
            "the cursor is on {:?}",
            glass.symbol(x, y)
        );
        Ok(())
    }

    fn route(&self, footer: &str) -> Checked {
        let Some(host) = self.app.picker.selected() else {
            check!(!footer.contains('@'), "a route with no host: {footer:?}");
            return Ok(());
        };
        let at = self.number(host.as_str());
        let waiting = self.asked.contains(host);
        let want = match self.answered.get(host.as_str()) {
            _ if waiting => "resolving…".to_owned(),
            Some(Answer::Route) => format!("u{at}@h{at}."),
            Some(Answer::Rejected) => format!("ssh -G failed: E{at} "),
            Some(Answer::Timeout) => "ssh -G gave no".to_owned(),
            Some(Answer::NoSsh) => "cannot run ssh".to_owned(),
            Some(Answer::Superseded) | None => {
                return Err(format!(
                    "nobody will ever answer for \"{host}\": {footer:?}"
                ));
            }
        };
        check!(
            footer.starts_with(&want),
            "the footer of {host} is {footer:?}, not {want:?}"
        );
        Ok(())
    }

    fn number(&self, name: &str) -> usize {
        self.names.iter().position(|n| n == name).unwrap()
    }

    fn answer(&mut self, which: usize, answer: Answer) {
        while let Some(host) = self.worker.next() {
            self.asked.push(host);
        }
        if self.asked.is_empty() {
            return;
        }
        let host = self.asked.remove(which % self.asked.len());
        let at = self.number(host.as_str());
        self.answered.insert(host.to_string(), answer);
        let reply = match answer {
            Answer::Route => Ok(Preview::parse(&format!(
                "user u{at}\nhostname h{at}.example\nport 22\nproxyjump \u{202e}ที่日本\n"
            ))),
            Answer::Rejected => Err(ResolveError::Ssh {
                code: Some(255),
                stderr: format!("E{at} น้ำ日本 bad option"),
            }),
            Answer::Timeout => Err(ResolveError::Timeout),
            Answer::NoSsh => Err(ResolveError::Spawn(io::Error::other("gone"))),
            Answer::Superseded => {
                assert!(self.worker.send(Reply::Superseded(host)));
                return;
            }
        };
        assert!(self.worker.send(Reply::Resolved(host, reply)));
    }

    fn press(&mut self, code: KeyCode) -> Checked {
        self.input(&Input::Key(code, KeyModifiers::NONE))
    }

    fn input(&mut self, input: &Input) -> Checked {
        let before = self.app.picker.query().to_owned();
        let (from, count) = (self.cursor(), self.listing().len());
        let help = self.app.picker.help_open();
        let last = count.saturating_sub(1);
        let page = self.page.max(1);
        let mut query = before.clone();
        let mut to = from;
        let mut quits = false;
        let event = match input {
            Input::Resize(cols, rows) => {
                self.size = (*cols, *rows);
                let space = Space::reported(*cols, *rows);
                self.terminal.backend_mut().resize(space.cols, space.rows);
                Event::Resize(*cols, *rows)
            }
            Input::Paste(text) => {
                query.push_str(printable(text).trim_end());
                Event::Paste(text.clone())
            }
            Input::Key(code, modifiers) => {
                let ctrl = modifiers.contains(KeyModifiers::CONTROL);
                match code {
                    KeyCode::Char('c' | 'g' | 'q') if ctrl => quits = true,
                    KeyCode::Char('d') if ctrl => quits = query.is_empty(),
                    KeyCode::Char('u') if ctrl => query.clear(),
                    KeyCode::Char('w') if ctrl => {
                        let kept = query.trim_end();
                        let cut = kept.trim_end_matches(|c: char| !c.is_whitespace()).len();
                        query.truncate(cut);
                    }
                    KeyCode::Char('h') if ctrl => drop(query.pop()),
                    KeyCode::Backspace => drop(query.pop()),
                    KeyCode::Char('p' | 'k') if ctrl => to = from.checked_sub(1).unwrap_or(last),
                    KeyCode::Up => to = from.checked_sub(1).unwrap_or(last),
                    KeyCode::Char('n' | 'j') if ctrl => {
                        to = if from == last { 0 } else { from + 1 }
                    }
                    KeyCode::Down => to = if from == last { 0 } else { from + 1 },
                    KeyCode::PageUp => to = from.saturating_sub(page),
                    KeyCode::PageDown => to = (from + page).min(last),
                    KeyCode::Home => to = 0,
                    KeyCode::End => to = last,
                    KeyCode::Esc => quits = !help,
                    KeyCode::Char('?') if !ctrl && query.is_empty() => {}
                    KeyCode::Char(c) if !ctrl && !c.is_control() => query.push(*c),
                    _ => {}
                }
                Event::Key(KeyEvent::new(*code, *modifiers))
            }
        };
        if query != before {
            to = 0;
            self.ahead = self.shown != Some((query.clone(), to));
        }
        let entered = matches!(input, Input::Key(KeyCode::Enter, _));
        let entered = entered && !(self.ahead && self.guessed());
        let outcome = self.app.apply(event);
        check!(
            quits == matches!(outcome, Some(Outcome::Cancel))
                && entered == matches!(outcome, Some(Outcome::Pick(_) | Outcome::NoMatch)),
            "{input:?} ended in {outcome:?}"
        );
        if matches!(input, Input::Resize(..)) {
            self.page = usize::from(self.app.plan().list);
        }
        let now = self.app.picker.query();
        check!(
            now == query,
            "{input:?} made {before:?} {now:?}, not {query:?}"
        );
        let at = self.cursor();
        check!(
            at == to,
            "{input:?} moved {from} to {at} of {count}, not {to}"
        );
        Ok(())
    }

    fn leave(&mut self) -> Checked {
        self.settle()?;
        for _ in 0..=BINDINGS.len() {
            if self.app.picker.help_open() {
                self.press(KeyCode::F(1))?;
                self.frame()?;
            }
        }
        check!(!self.app.picker.help_open(), "f1 never closes the help");
        self.press(KeyCode::F(1))?;
        self.input(&Input::Key(KeyCode::Char('u'), KeyModifiers::CONTROL))?;
        self.frame()?;
        check!(
            self.listing().len() == self.names.len(),
            "ctrl+u lists {:?}",
            self.listing()
        );
        self.press(KeyCode::Esc)?;
        self.frame()?;
        self.press(KeyCode::Esc)
    }
}

fn frame_of(glass: &Glass, outer: Rect, border: bool) -> Checked {
    let (right, bottom) = (
        outer.right().saturating_sub(1),
        outer.bottom().saturating_sub(1),
    );
    for y in 0..glass.rows {
        for x in 0..glass.cols {
            let symbol = glass.symbol(x, y);
            if !outer.contains((x, y).into()) {
                let blank = ratatui::buffer::Cell::default();
                check!(
                    glass.at(x, y) == Some(&blank),
                    "{symbol:?} at {x},{y} is outside the panel"
                );
                continue;
            }
            if !border {
                continue;
            }
            let want: &[&str] = match (x, y) {
                (x, y) if (x, y) == (outer.x, outer.y) => &["╭"],
                (x, y) if (x, y) == (right, outer.y) => &["╮"],
                (x, y) if (x, y) == (outer.x, bottom) => &["╰"],
                (x, y) if (x, y) == (right, bottom) => &["╯"],
                (x, _) if x == outer.x && y == bottom - 2 => &["├"],
                (x, _) if x == right && y == bottom - 2 => &["┤"],
                (_, y) if [outer.y, bottom - 2, bottom].contains(&y) => &["─"],
                (x, _) if x == outer.x || x == right => &["│"],
                _ => continue,
            };
            check!(
                want.contains(&symbol),
                "the border at {x},{y} is {symbol:?}, not {want:?}"
            );
        }
    }
    Ok(())
}

fn is_cut(drawn: &str, whole: &str) -> bool {
    drawn == whole.trim()
        || drawn
            .strip_suffix('…')
            .is_some_and(|kept| whole.trim_start().starts_with(kept))
}

fn plain(text: &str) -> String {
    printable(text).replace('\u{fe0f}', "")
}

fn said(runs: &[keyway_core::Run<'_>]) -> String {
    let text: String = runs.iter().map(|run| run.text).collect();
    plain(&text)
}

fn ignored(reading: &Reading) -> Option<String> {
    let (Reading::Pasted(command) | Reading::Near(Some(command))) = reading else {
        return None;
    };
    let SshCommand { ignored, .. } = command;
    (!ignored.is_empty()).then(|| plain(&ignored.join(", ")))
}

fn says_how(reading: &Reading, line: &str, width: u16) -> Checked {
    let ignored = ignored(reading);
    let starts = match (reading, &ignored) {
        (Reading::Typed, _) => {
            check!(line.is_empty(), "{line:?} on the blank row");
            return Ok(());
        }
        (Reading::Pasted(_), Some(_)) => "Ignoring ",
        (Reading::Pasted(_), None) => "Hosts for ",
        (Reading::Near(_), _) => "Near names: ",
    };
    if width < 20 {
        return Ok(());
    }
    let whole = ignored.is_none_or(|ignored| line.contains(ignored.trim_end()));
    check!(
        line.starts_with(starts) && (whole || line.ends_with('…')),
        "{line:?} does not say {reading:?}"
    );
    Ok(())
}

fn row_says(row: &keyway_core::Row<'_>, line: &str, width: u16) -> Checked {
    let (host, what, env) = (said(&row.host), said(&row.what), said(&row.env));
    if width < 5 {
        return Ok(());
    }
    let host = host.trim_end();
    let whole = line
        .strip_prefix(host)
        .filter(|rest| rest.is_empty() || rest.starts_with(' '));
    let rest = match whole {
        Some(rest) => rest,
        None => {
            let Some((kept, rest)) = line.split_once('…') else {
                return Err(format!("{line:?} is not {host:?}"));
            };
            check!(host.starts_with(kept), "{line:?} is not {host:?}");
            check!(
                width < 16 || columns(kept) >= 6,
                "HOST keeps {} columns: {line:?}",
                columns(kept)
            );
            rest
        }
    };
    check!(
        rest.is_empty() || rest.starts_with(' '),
        "no gap after HOST: {line:?}"
    );
    let mut rest = rest.trim();
    let env = env.trim();
    if wide(env) > 0 && width >= 24 {
        let gaps = rest.match_indices("  ").map(|(at, _)| at);
        let starts = std::iter::once(0).chain(gaps);
        let shown = match rest.strip_suffix(env) {
            Some(before) => Some(before),
            None => starts
                .map(|at| rest.split_at(at))
                .find(|(_, last)| is_cut(last.trim(), env))
                .map(|(before, _)| before),
        };
        let Some(before) = shown else {
            return Err(format!("{line:?} does not end in ENV {env:?}"));
        };
        rest = before;
    } else if !env.is_empty() {
        return Ok(());
    }
    let rest = rest.trim();
    let rest = rest.strip_suffix(row.last).unwrap_or(rest).trim();
    check!(
        rest.is_empty() || is_cut(rest, &what),
        "between HOST and ENV is {rest:?}, not {what:?}"
    );
    Ok(())
}

struct Dice {
    seed: u64,
    names: Vec<String>,
}

const BITS: [&str; 34] = [
    "web",
    "db",
    "prod",
    "stg",
    "1",
    "2",
    "-",
    ".",
    "a",
    "Z",
    "x",
    "_",
    "^",
    "$",
    "\\",
    "'",
    "@",
    "ก็",
    "กี่",
    "ที่ปรึกษา",
    "น้ำ",
    "日本",
    "語",
    "한국",
    "👩\u{200d}💻",
    "❤\u{fe0f}",
    "🇹🇭",
    "שלום",
    "السلام",
    "ｶﾞ",
    "e\u{301}",
    "\u{202e}",
    "\u{200b}",
    "\u{200d}",
];

impl Dice {
    fn new(seed: u64) -> Dice {
        Dice {
            seed,
            names: Vec::new(),
        }
    }

    fn lure(&mut self) -> String {
        let mut name: Vec<char> = self.pick(&self.names.clone()).chars().collect();
        let command = self.one_in(2);
        if !command || self.one_in(3) {
            let at = self.below(name.len());
            match self.below(4) {
                0 => name.insert(at, 'q'),
                1 => drop(name.remove(at)),
                2 if at + 1 < name.len() => name.swap(at, at + 1),
                _ => name[at] = 'q',
            }
        }
        let name = String::from_iter(name);
        if !command {
            return name;
        }
        let before = self.pick(&["", "", "-p 22 ", "-J a,b ", "-- ", "root@", "-o 'A b' ก@"]);
        let after = self.pick(&[
            "",
            "",
            " -v",
            " uptime -p",
            " 'ที่ \u{202e}日本",
            " -p",
            " -Z",
        ]);
        format!("ssh {before}{name}{after}")
    }

    fn next(&mut self) -> u64 {
        self.seed = self.seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, sides: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(sides.max(1)).unwrap()).unwrap()
    }

    fn one_in(&mut self, sides: usize) -> bool {
        self.below(sides) == 0
    }

    fn pick<T: Clone>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())].clone()
    }

    fn word(&mut self) -> String {
        let from = if self.one_in(2) { 11 } else { BITS.len() };
        let word: String = (0..=self.below(4))
            .map(|_| BITS[self.below(from)])
            .collect();
        if self.one_in(25) {
            word.repeat(60)
        } else {
            word
        }
    }

    fn words(&mut self, most: usize) -> String {
        let words: Vec<String> = (0..self.below(most + 1)).map(|_| self.word()).collect();
        words.join(" ")
    }

    fn cols(&mut self) -> u16 {
        let most = self.pick(&[6, 20, 59, 61, 82, 130, 400]);
        u16::try_from(1 + self.below(most)).unwrap()
    }

    fn rows(&mut self) -> u16 {
        let most = self.pick(&[3, 8, 12, 20, 45]);
        u16::try_from(1 + self.below(most)).unwrap()
    }

    fn size(&mut self) -> (u16, u16) {
        match self.below(20) {
            0 => (0, 0),
            1 => (1, 1),
            2 => (80, 24),
            _ => (self.cols(), self.rows()),
        }
    }

    fn game(&mut self) -> Game {
        let mut pool: Vec<String> = (0..8).map(|_| self.word()).collect();
        for name in &mut pool {
            if name
                .chars()
                .all(|c| wide(&plain(&c.to_string()).replace(' ', "")) == 0)
            {
                name.push('h');
            }
        }
        self.names.clone_from(&pool);
        let hosts = self.pick(&[0, 1, 2, 6, 12, 40]);
        let mut files = Vec::new();
        for _ in 0..=self.below(3) {
            let hosts = (0..hosts)
                .map(|n| {
                    let mut name = self.pick(&pool);
                    if self.one_in(2) {
                        name.push_str(&n.to_string());
                    }
                    if self.one_in(5) {
                        name = format!("{name} {}", self.pick(&pool));
                    }
                    let what = if self.one_in(8) {
                        format!("ssh {}", self.pick(&pool))
                    } else {
                        self.words(3)
                    };
                    (what, name)
                })
                .collect();
            files.push(File {
                label: self.words(2),
                hosts,
            });
        }
        let recents = (0..self.below(6))
            .map(|_| (self.pick(&pool), self.next() % 100_000_000))
            .collect();
        Game {
            files,
            recents,
            query: if self.one_in(3) {
                self.text()
            } else {
                String::new()
            },
            suggest: self.one_in(4),
            color: self.one_in(2),
            size: self.size(),
            steps: (0..self.below(24)).map(|_| self.step()).collect(),
        }
    }

    fn text(&mut self) -> String {
        match self.below(2000) {
            0 => "日本ก็".repeat(12_000),
            1..=60 => "web\r\n".to_owned(),
            61..=120 => "\u{1b}[31m\t\u{7}".to_owned(),
            121..=180 => "   ".to_owned(),
            181..=700 => self.lure(),
            _ => self.words(2),
        }
    }

    fn step(&mut self) -> Step {
        let answers = [
            Answer::Route,
            Answer::Route,
            Answer::Rejected,
            Answer::Timeout,
            Answer::NoSsh,
            Answer::Superseded,
        ];
        match self.below(14) {
            0 | 1 => Step::Answer(self.below(9), self.pick(&answers)),
            2 => Step::Unread(self.below(9), self.pick(&answers)),
            3 => {
                let (cols, rows) = self.size();
                Step::There(cols, rows)
            }
            4 => Step::Peek,
            5 => {
                let clear = Input::Key(KeyCode::Char('u'), KeyModifiers::CONTROL);
                let key = |code| Input::Key(code, KeyModifiers::NONE);
                let text = self.lure();
                let mut keys = vec![clear];
                if text.chars().count() > 80 {
                    keys.push(Input::Paste(text));
                } else {
                    keys.extend(text.chars().map(KeyCode::Char).map(key));
                }
                keys.extend(self.one_in(3).then(|| key(KeyCode::Enter)));
                Step::Batch(keys)
            }
            6 => Step::Batch(
                [KeyCode::Char('z'), KeyCode::Backspace, KeyCode::Enter]
                    .map(|code| Input::Key(code, KeyModifiers::NONE))
                    .to_vec(),
            ),
            _ => Step::Batch((0..=self.below(4)).map(|_| self.input()).collect()),
        }
    }

    fn input(&mut self) -> Input {
        const MOVES: [KeyCode; 6] = [
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Home,
            KeyCode::End,
        ];
        let (code, modifiers) = match self.below(16) {
            0..=4 => (self.pick(&MOVES), KeyModifiers::NONE),
            5 | 6 => {
                let bit = self.pick(&BITS);
                let c = bit.chars().nth(self.below(3)).unwrap_or('b');
                (KeyCode::Char(c), KeyModifiers::NONE)
            }
            7 => {
                let c = self.pick(&['?', ' ', '!', '\u{7}', 'w', '1']);
                let alt = [KeyModifiers::NONE, KeyModifiers::NONE, KeyModifiers::SHIFT];
                (KeyCode::Char(c), self.pick(&alt))
            }
            8 | 9 => {
                let c = char::from(b'a' + u8::try_from(self.below(26)).unwrap());
                (KeyCode::Char(c), KeyModifiers::CONTROL)
            }
            10 => (KeyCode::Backspace, KeyModifiers::NONE),
            11 => (KeyCode::F(1), KeyModifiers::NONE),
            12 => (
                self.pick(&[KeyCode::Enter, KeyCode::Esc, KeyCode::Tab, KeyCode::F(5)]),
                KeyModifiers::NONE,
            ),
            13 => (KeyCode::Char('u'), KeyModifiers::CONTROL),
            14 => return Input::Paste(self.text()),
            _ => {
                let (cols, rows) = self.size();
                return Input::Resize(cols, rows);
            }
        };
        Input::Key(code, modifiers)
    }
}

fn smaller(game: &Game) -> Vec<Game> {
    fn without<T: Clone>(list: &[T]) -> Vec<Vec<T>> {
        let mut out = Vec::new();
        let mut size = list.len();
        while size > 0 {
            for from in (0..list.len()).step_by(size) {
                let to = (from + size).min(list.len());
                out.push([&list[..from], &list[to..]].concat());
            }
            size /= 2;
        }
        out
    }
    fn shorter(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        without(&chars).into_iter().map(String::from_iter).collect()
    }
    let mut out = Vec::new();
    let mut with = |change: &dyn Fn(&mut Game)| {
        let mut next = game.clone();
        change(&mut next);
        out.push(next);
    };
    for steps in without(&game.steps) {
        with(&|g| g.steps = steps.clone());
    }
    for (at, step) in game.steps.iter().enumerate() {
        let Step::Batch(inputs) = step else { continue };
        for fewer in without(inputs) {
            with(&|g| g.steps[at] = Step::Batch(fewer.clone()));
        }
        for (key, input) in inputs.iter().enumerate() {
            let Input::Paste(text) = input else { continue };
            for text in shorter(text).into_iter().take(80) {
                let mut inputs = inputs.clone();
                inputs[key] = Input::Paste(text);
                with(&|g| g.steps[at] = Step::Batch(inputs.clone()));
            }
        }
    }
    for files in without(&game.files) {
        with(&|g| g.files = files.clone());
    }
    for (at, file) in game.files.iter().enumerate() {
        for hosts in without(&file.hosts) {
            with(&|g| g.files[at].hosts = hosts.clone());
        }
        for label in shorter(&file.label).into_iter().take(80) {
            with(&|g| g.files[at].label = label.clone());
        }
        for (host, (what, names)) in file.hosts.iter().enumerate().take(12) {
            for what in shorter(what).into_iter().take(80) {
                with(&|g| g.files[at].hosts[host].0 = what.clone());
            }
            for names in shorter(names).into_iter().take(80) {
                with(&|g| g.files[at].hosts[host].1 = names.clone());
            }
        }
    }
    for recents in without(&game.recents) {
        with(&|g| g.recents = recents.clone());
    }
    for query in shorter(&game.query).into_iter().take(80) {
        with(&|g| g.query = query.clone());
    }
    if game.suggest {
        with(&|g| g.suggest = false);
    }
    if game.color {
        with(&|g| g.color = false);
    }
    out
}

fn shrink(mut game: Game) -> (Game, String) {
    let mut why = game.fails().unwrap_or_default();
    let cause = kind(&why);
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        let next = smaller(&game).into_iter().find_map(|next| {
            if Instant::now() > until {
                return None;
            }
            next.fails()
                .filter(|why| kind(why) == cause)
                .map(|why| (next, why))
        });
        let Some((next, reason)) = next else { break };
        (game, why) = (next, reason);
    }
    (game, why)
}

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

fn kind(why: &str) -> String {
    let line = why.lines().next().unwrap_or_default();
    let line = line.rsplit_once("|| ").map_or(line, |(_, what)| what);
    let unquoted: String = line.split('"').step_by(2).collect();
    unquoted
        .chars()
        .filter(|c| !c.is_ascii_digit())
        .take(120)
        .collect()
}

#[test]
fn bots_never_break_the_picker() {
    let one = number("KEYWAY_BOT");
    let from = one.unwrap_or(0);
    let to = one.map_or_else(|| number("KEYWAY_BOTS").unwrap_or(BOTS), |seed| seed + 1);
    let next = AtomicU64::new(from);
    let hands = thread::available_parallelism().map_or(2, |n| n.get().div_ceil(2));
    let failed: Vec<(u64, String)> = thread::scope(|scope| {
        let bots: Vec<_> = (0..hands)
            .map(|_| {
                scope.spawn(|| {
                    let mut failed = Vec::new();
                    loop {
                        let seed = next.fetch_add(1, Ordering::Relaxed);
                        if seed >= to {
                            return failed;
                        }
                        if let Some(why) = Dice::new(seed).game().fails() {
                            failed.push((seed, kind(&why)));
                        }
                    }
                })
            })
            .collect();
        bots.into_iter()
            .flat_map(|bot| bot.join().unwrap())
            .collect()
    });
    let Some((seed, _)) = failed.iter().min() else {
        return;
    };
    let mut kinds: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    for (seed, kind) in &failed {
        kinds.entry(kind).or_default().push(*seed);
    }
    for (kind, seeds) in &kinds {
        let first = seeds.iter().min();
        println!("{:>5} like {first:?}: {kind}", seeds.len());
    }
    let (game, why) = shrink(Dice::new(*seed).game());
    panic!(
        "{} of {} bots broke the picker; KEYWAY_BOT={seed} is one: {why}\n{game:#?}",
        failed.len(),
        to - from
    );
}

mod replays {
    use test_case::test_case;

    use super::*;

    fn hosts(hosts: &[(&str, &str)], size: (u16, u16), steps: &[Step]) -> Game {
        Game {
            files: vec![File {
                label: "LAB".to_owned(),
                hosts: hosts
                    .iter()
                    .map(|(what, name)| ((*what).to_owned(), (*name).to_owned()))
                    .collect(),
            }],
            size,
            steps: steps.to_vec(),
            ..Game::default()
        }
    }

    fn key(code: KeyCode) -> Input {
        Input::Key(code, KeyModifiers::NONE)
    }

    fn typed(text: &str) -> Step {
        Step::Batch(text.chars().map(|c| key(KeyCode::Char(c))).collect())
    }

    #[track_caller]
    fn holds(game: &Game) {
        if let Some(why) = game.fails() {
            panic!("{why}");
        }
    }

    #[test_case("eb\u{ff76}\u{ff9e}s"; "a halfwidth katakana sound mark")]
    #[test_case("السلا"; "an arabic lam alef at the end")]
    #[test_case("لاd"; "an arabic lam alef before a letter")]
    fn a_name_is_drawn_to_its_last_letter(name: &str) {
        holds(&hosts(&[("", name)], (80, 24), &[]));
        holds(&hosts(&[("", name)], (80, 24), &[typed("d")]));
        holds(&hosts(&[("", name)], (12, 1), &[]));
    }

    #[test]
    fn an_env_of_wide_marks_is_drawn_whole() {
        let mut game = hosts(&[("", "b")], (108, 4), &[]);
        game.files[0].label = "لاb\u{ff9e}".to_owned();
        holds(&game);
    }

    #[test]
    fn a_name_or_query_with_a_direction_character_cannot_move_the_text() {
        holds(&hosts(&[("", "\u{202e}w\u{200b}")], (80, 24), &[]));
        holds(&hosts(&[("", "w")], (80, 24), &[typed("\u{202e}x")]));
        let mut game = hosts(&[("", "w")], (40, 4), &[]);
        game.query = "\u{1b}[31m\u{202e}".to_owned();
        holds(&game);
    }

    #[test]
    fn a_match_on_a_letter_keeps_its_marks_on_it() {
        holds(&hosts(&[("กี่น", "ที่น้ำ")], (80, 24), &[typed("ท")]));
        holds(&hosts(&[("👩\u{200d}💻", "1")], (80, 24), &[typed("👩")]));
    }

    #[test]
    fn an_emoji_selector_does_not_shift_the_rest_of_the_line() {
        let hosts = hosts(
            &[("", "aaaaaa"), ("⚠\u{fe0f} prod", "❤\u{fe0f}bbbb")],
            (80, 24),
            &[typed("b")],
        );
        holds(&hosts);
    }

    #[test]
    fn the_cursor_follows_the_last_letter_of_a_wide_query() {
        for cols in 5..20 {
            let paste = Step::Batch(vec![Input::Paste("日本語ｶﾞ한국".to_owned())]);
            holds(&hosts(&[("", "w")], (cols, 15), &[paste]));
        }
    }

    #[test]
    fn the_end_of_a_query_longer_than_65535_columns_is_shown() {
        let paste = Step::Batch(vec![Input::Paste(format!("{}end", "a".repeat(70_000)))]);
        holds(&hosts(&[("", "w")], (80, 24), &[paste]));
    }

    #[test]
    fn the_cursor_stays_inside_the_smallest_terminals() {
        for cols in 1..5 {
            holds(&hosts(&[("", "w")], (cols, 1), &[typed("x")]));
        }
    }

    #[test]
    fn a_resize_there_and_back_shows_the_same_hosts() {
        let list = [("", "b"), ("", "a"), ("", "0"), ("", "@")];
        let down = Step::Batch(vec![key(KeyCode::PageDown)]);
        holds(&hosts(&list, (6, 4), &[down.clone(), Step::There(57, 6)]));
        holds(&hosts(&list, (6, 5), &[down, Step::There(6, 3)]));
    }

    #[test]
    fn closing_the_help_shows_the_same_hosts() {
        let list = [
            ("", "5"),
            ("", "d"),
            ("", "b"),
            ("", "x"),
            ("", "e"),
            ("", "f"),
            ("", "g"),
        ];
        let down = Step::Batch(vec![key(KeyCode::Down)]);
        holds(&hosts(&list, (5, 9), &[down, Step::Peek]));
    }

    #[test]
    fn a_resize_there_and_back_between_two_frames_redraws_what_the_terminal_dropped() {
        let drag = Step::Batch(vec![Input::Resize(20, 5), Input::Resize(80, 24)]);
        holds(&hosts(&[("build box", "web-1")], (80, 24), &[drag]));
    }

    #[test_case("qbZ"; "a near name")]
    #[test_case("ssh -v b"; "a pasted command")]
    fn the_cursor_keeps_its_cell_beside_what_a_fallback_says(query: &str) {
        for cols in 1..30 {
            for rows in 1..7 {
                holds(&hosts(&[("", "bZ")], (cols, rows), &[typed(query)]));
            }
        }
    }

    #[test]
    fn enter_typed_ahead_of_the_frame_does_not_take_a_near_name() {
        let enter = Step::Batch(vec![key(KeyCode::Enter)]);
        let typo = Step::Batch(
            "wbe-1"
                .chars()
                .map(KeyCode::Char)
                .chain([KeyCode::Enter])
                .map(key)
                .collect(),
        );
        holds(&hosts(&[("", "web-1")], (80, 24), &[typo, enter]));
    }

    #[test]
    fn enter_after_a_letter_typed_and_deleted_takes_the_near_name_on_the_screen() {
        let typo = Step::Batch("wbe-1".chars().map(KeyCode::Char).map(key).collect());
        let again = [KeyCode::Char('z'), KeyCode::Backspace, KeyCode::Enter].map(key);
        holds(&hosts(
            &[("", "web-1")],
            (80, 24),
            &[typo, Step::Batch(again.to_vec())],
        ));
    }

    #[test]
    fn a_long_name_on_the_prompt_row_says_it_is_cut() {
        holds(&hosts(&[("", "a-very-long-host-name")], (14, 1), &[]));
    }
}
