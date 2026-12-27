#![expect(clippy::unwrap_used, reason = "the helpers are test code too")]

#[path = "common/pty.rs"]
#[allow(dead_code)]
mod pty;

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use keyway_core::{Key, Outcome, Picker, Reading, Recents, Resolution};
use nix::sys::signal::Signal;
use pty::{Exit, Frame, Options, Session};

const SESSIONS: u64 = 40;
const SHELL: &[&str] = &["$ keyway"];
const SIGNALS: [Signal; 4] = [
    Signal::SIGINT,
    Signal::SIGTERM,
    Signal::SIGHUP,
    Signal::SIGQUIT,
];

struct Dice(u64);

impl Dice {
    fn below(&mut self, sides: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % sides
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[usize::try_from(self.below(from.len() as u64)).unwrap()]
    }

    fn size(&mut self) -> (u16, u16) {
        let cols = 40 + u16::try_from(self.below(100)).unwrap();
        let rows = 6 + u16::try_from(self.below(30)).unwrap();
        (cols, rows)
    }
}

fn bordered((cols, rows): (u16, u16)) -> bool {
    cols >= 60 && rows >= 10
}

fn page((cols, rows): (u16, u16)) -> usize {
    let inner = if bordered((cols, rows)) {
        rows - 5
    } else {
        rows
    };
    usize::from(if inner < 6 { inner - 2 } else { inner - 3 })
}

fn shows(frame: &Frame, picker: &Picker, size: (u16, u16)) -> bool {
    let (cols, rows) = size;
    let typed = u16::try_from(picker.query().chars().count()).unwrap();
    let (row, col) = if bordered(size) {
        (2, (cols - (cols - 4).min(110)) / 2 + 3)
    } else {
        (0, 2)
    };
    let footer = &frame.rows[usize::from(if bordered(size) { rows - 3 } else { rows - 1 })];
    let bottom = !bordered(size) || frame.rows[usize::from(rows - 2)].trim().starts_with('╰');
    let selected = picker.selected().map(ToString::to_string);
    let bar = frame
        .bar
        .as_ref()
        .and_then(|bar| bar.split_whitespace().next().map(str::to_owned));
    frame.alternate
        && frame.cursor == (row, col + typed)
        && bottom
        && !footer.trim().is_empty()
        && bar == selected
}

/// Resizes and waits until keyway has read that. The old frame can look like the new one, and
/// crossterm can leave a key that arrives with a resize unread until the next key.
fn resize(session: &Session, from: (u16, u16), to: (u16, u16)) {
    const CLEAR: &[u8] = b"\x1b[J";
    let clears = || {
        let output = session.output();
        output
            .windows(CLEAR.len())
            .filter(|at| *at == CLEAR)
            .count()
    };
    let before = clears();
    session.resize(to.0, to.1);
    let deadline = Instant::now() + Duration::from_secs(10);
    while from != to && clears() == before {
        assert!(
            Instant::now() < deadline,
            "{from:?} to {to:?} cleared nothing"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

fn keys(dice: &mut Dice) -> (String, Vec<Key>) {
    let one = |bytes: &str, key| (bytes.to_owned(), vec![key]);
    match dice.below(14) {
        0 | 1 => one("\x1b[B", Key::Down),
        2 => one("\x1b[A", Key::Up),
        3 => one("\x1b[6~", Key::PageDown),
        4 => one("\x1b[5~", Key::PageUp),
        5 => one("\x1b[H", Key::Home),
        6 => one("\x1b[F", Key::End),
        7 => one("\x0e", Key::Ctrl('n')),
        8 => one("\x7f", Key::Backspace),
        9 => one("\x15", Key::Ctrl('u')),
        10 => one("\x17", Key::Ctrl('w')),
        _ => {
            let text = dice.pick(&["1", "3", "h", "con", "lab ", "-", "zz", "o"]);
            (text.to_owned(), text.chars().map(Key::Char).collect())
        }
    }
}

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

struct Played {
    seed: u64,
    sent: Vec<String>,
}

impl Drop for Played {
    #[expect(
        clippy::print_stderr,
        reason = "a panic inside the harness names no seed"
    )]
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!("KEYWAY_SESSION={} failed after {:?}", self.seed, self.sent);
        }
    }
}

fn play(seed: u64) {
    let mut played = Played {
        seed,
        sent: Vec::new(),
    };
    let mut dice = Dice(seed);
    let mut size = dice.size();
    let mut options = Options::new(dice.pick(&["ui", "many"]));
    (options.cols, options.rows) = size;
    options.shell = SHELL;
    let args = dice.pick(&[
        &[][..],
        &["consul"],
        &["host-1"],
        &["nothing-like-it"],
        &["lab-x"],
        &["ssh -v lab-b"],
    ]);
    let home = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(options.home);
    let entries = keyway_core::load(&home).unwrap().entries;
    let mut picker = Picker::with_fallbacks(entries.clone(), &args.concat(), &Recents::none());
    if matches!(picker.resolve(), Resolution::One(_) | Resolution::Loose(_)) {
        picker = Picker::with_fallbacks(entries, "", &Recents::none());
    } else {
        options.args = args;
    }
    let mut session = Session::start(options);
    session.wait_for(&format!("seed {seed}: the first frame"), |frame| {
        shows(frame, &picker, size)
    });
    picker.drawn();

    for step in 0..dice.below(8) {
        let did = match dice.below(6) {
            0 | 1 => {
                let next = dice.size();
                resize(&session, size, next);
                size = next;
                format!("a resize to {size:?}")
            }
            2 => {
                let text = dice.pick(&[
                    "lab-a\r\n",
                    "host-0",
                    "\t",
                    "1\r",
                    "ssh lab-a -v\n",
                    "lab-q",
                ]);
                session.send(&format!("\x1b[200~{text}\x1b[201~"));
                picker.paste(text);
                format!("the paste {text:?}")
            }
            _ => {
                let mut bytes = String::new();
                for _ in 0..=dice.below(5) {
                    let (typed, pressed) = keys(&mut dice);
                    bytes.push_str(&typed);
                    picker.follow(page(size));
                    for key in pressed {
                        assert_eq!(picker.handle(key), None);
                    }
                }
                session.send(&bytes);
                format!("the keys {bytes:?}")
            }
        };
        played.sent.push(did.clone());
        let want = format!(
            "seed {seed}, step {step}: {:?} selected in {size:?} after {did}",
            picker.selected().map(ToString::to_string)
        );
        session.wait_for(&want, |frame| shows(frame, &picker, size));
        picker.drawn();
    }

    let mut last = String::new();
    if dice.below(2) == 0 {
        let (typed, pressed) = keys(&mut dice);
        last.push_str(&typed);
        picker.follow(page(size));
        for key in pressed {
            picker.handle(key);
        }
        if *picker.found_by() != Reading::Typed {
            session.send(&last);
            session.wait_for(
                &format!("seed {seed}: a frame before the last key"),
                |frame| shows(frame, &picker, size),
            );
            picker.drawn();
            last.clear();
        }
    }
    let mut connects = None;
    let want = match dice.below(6) {
        0 => {
            let signal = dice.pick(&SIGNALS);
            session.send(&last);
            session.signal(signal);
            played.sent.push(format!("{last:?} and {signal}"));
            Exit::Signal(signal)
        }
        1 => {
            last.push('\x03');
            session.send(&last);
            played.sent.push(format!("{last:?}"));
            Exit::Code(130)
        }
        2 => {
            last.push('\x1b');
            session.send(&last);
            played.sent.push(format!("{last:?}"));
            Exit::Code(130)
        }
        _ => {
            last.push('\r');
            session.send(&last);
            played.sent.push(format!("{last:?}"));
            match picker.handle(Key::Enter) {
                Some(Outcome::Pick(entry)) => {
                    connects = Some(entry.host.to_string());
                    Exit::Code(0)
                }
                Some(Outcome::NoMatch) => Exit::Code(1),
                other => panic!("seed {seed}: Enter did {other:?}"),
            }
        }
    };
    assert_eq!(session.exit(), want, "seed {seed}");
    let frame = session.frame();
    assert!(
        !frame.alternate && !frame.cursor_hidden,
        "seed {seed}: {frame}"
    );
    assert!(session.cooked(), "seed {seed}");
    match connects {
        Some(host) => assert_eq!(
            frame.rows[..4],
            [
                "$ keyway",
                &format!("> ssh -- {host}"),
                "COOKED",
                &format!("ssh -- {host}")
            ],
            "seed {seed}"
        ),
        None => assert!(!frame.has("ssh --"), "seed {seed}: {frame}"),
    }
}

#[test]
fn seeded_sessions_restore_the_terminal_and_connect_to_the_selected_host() {
    let sessions = number("KEYWAY_SESSIONS").unwrap_or(SESSIONS);
    if let Some(seed) = number("KEYWAY_SESSION") {
        return play(seed);
    }
    thread::scope(|scope| {
        for hand in 0..4 {
            scope.spawn(move || (hand..sessions).step_by(4).for_each(play));
        }
    });
}

#[test]
fn a_window_dragged_smaller_and_back_is_drawn_again() {
    let session = Session::start(Options::new("ui"));
    let whole = |frame: &Frame| frame.bar.is_some() && frame.has("ubuntu@");
    let before = session.wait_for("the route", whole).rows;
    for _ in 0..5 {
        session.resize(30, 6);
        session.resize(80, 24);
        session.wait_for("the same screen", |frame| frame.rows == before);
    }
}

#[test]
fn a_resize_while_the_picker_opens_is_not_lost() {
    for _ in 0..5 {
        let session = Session::start(Options::new("ui"));
        session.wait_for("the alternate screen", |frame| frame.alternate);
        session.resize(100, 20);
        session.wait_for("a panel of the new size", |frame| {
            frame.rows[18].starts_with("  ╰")
                && frame.rows[18].ends_with('╯')
                && frame.rows[18].chars().count() == 98
        });
    }
}

/// crossterm can read only the key of the two and drop the resize.
#[test]
fn a_resize_that_comes_with_a_key_is_not_lost() {
    let mut session = Session::start(Options::new("many"));
    session.wait_for("the first frame", |frame| frame.bar.is_some());
    for turn in 0..40u16 {
        let rows = 20 + turn % 2;
        session.send(if turn % 4 < 2 { "h" } else { "\x15" });
        thread::sleep(Duration::from_micros(u64::from(turn % 10) * 200));
        session.send("o");
        session.resize(80, rows);
        let bottom = usize::from(rows - 2);
        session.wait_for(&format!("turn {turn}: {rows} rows"), |frame| {
            frame.rows[bottom].trim().starts_with('╰')
        });
    }
}
