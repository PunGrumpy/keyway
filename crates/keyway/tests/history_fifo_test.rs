//! A history that is a FIFO, which an ordinary open waits on until another process opens the other
//! end. No command may wait: it goes on without the history.

#[allow(dead_code)]
mod common;
#[path = "common/pty.rs"]
#[allow(dead_code)]
mod pty;

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use common::keyway;
use pty::{Exit, Options, Session};

struct State(PathBuf);

impl State {
    fn new(name: &str) -> State {
        let dir = std::env::temp_dir().join(format!("keyway-fifo-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("keyway")).unwrap_or_else(|error| panic!("{error}"));
        let made = Command::new("mkfifo")
            .arg(dir.join("keyway/history"))
            .status();
        assert!(
            made.is_ok_and(|status| status.success()),
            "mkfifo makes one"
        );
        State(dir)
    }

    fn start(&self, args: &'static [&'static str]) -> Session {
        let mut options = Options::new("ui");
        options.args = args;
        options.cols = 200;
        let state = self.0.display().to_string();
        options.env = vec![("XDG_STATE_HOME".to_owned(), state)];
        Session::start(options)
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn ls_recent_lists_the_hosts_in_the_order_of_the_config() {
    let state = State::new("ls");
    let ls = |args: &[&str]| {
        let mut command = keyway("ui");
        command.env("XDG_STATE_HOME", &state.0).args(args);
        let out = command
            .timeout(Duration::from_secs(5))
            .assert()
            .code(0)
            .stderr("");
        out.get_output().stdout.clone()
    };
    assert_eq!(ls(&["ls", "--recent"]), ls(&["ls"]));
}

#[test]
fn a_connection_is_made_with_one_warning() {
    let state = State::new("connect");
    let mut session = state.start(&["lab-a"]);
    assert_eq!(session.exit(), Exit::Code(0));
    let frame = session.frame();
    let warned = |row: &&String| row.starts_with("! cannot save recent hosts to ");
    assert_eq!(frame.rows.iter().filter(warned).count(), 1, "{frame}");
    assert!(frame.has("ssh -- lab-a"), "{frame}");
}

#[test]
fn the_picker_opens() {
    let state = State::new("picker");
    let mut session = state.start(&[]);
    let frame = session.wait_for("the first frame", |frame| frame.has("Connect ↵"));
    assert!(frame.has("lab-a") && frame.has("5 hosts"), "{frame}");
    session.send("\x1b");
    assert_eq!(session.exit(), Exit::Code(130));
}
