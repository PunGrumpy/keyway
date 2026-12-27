use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};

use keyway_core::{History, Host, Interaction, load};

const LIMIT: usize = 64 * 1024;
const WRITERS: usize = 12;
const EACH: usize = 10;
const ROUNDS: usize = 8;

const TERMINAL: Interaction = Interaction {
    non_interactive: false,
    stdin_is_terminal: true,
    surface_is_terminal: true,
    dumb: false,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new(test: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("keyway-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let scratch = Scratch(dir);
        let names =
            (0..WRITERS).flat_map(|w| (0..EACH).map(move |n| format!("Host w{w:02}-{n}\n")));
        let config = scratch.0.join(".ssh/config");
        for dir in [scratch.0.join(".ssh"), scratch.0.join("state/keyway")] {
            fs::create_dir_all(dir).unwrap_or_else(|error| panic!("{error}"));
        }
        fs::write(config, names.collect::<String>()).unwrap_or_else(|error| panic!("{error}"));
        scratch
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join("state/keyway").join(name)
    }

    fn writer(&self, which: usize) -> Child {
        let program = std::env::current_exe().unwrap_or_else(|error| panic!("{error}"));
        Command::new(program)
            .args(["--exact", "writer", "--nocapture"])
            .env("HOME", &self.0)
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("KEYWAY_TEST_WRITER", which.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|error| panic!("{error}"))
    }

    fn recorded(&self) -> BTreeMap<String, usize> {
        let mut count = BTreeMap::new();
        for name in ["history", "history.old"] {
            let text = fs::read_to_string(self.file(name)).unwrap_or_default();
            assert!(
                text.is_empty() || text.ends_with('\n'),
                "{name} ends in a whole line"
            );
            for line in text.lines() {
                let (_, host) = line.split_once('\t').unwrap_or_else(|| panic!("{line:?}"));
                *count.entry(host.to_owned()).or_default() += 1;
            }
        }
        count
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn writer() {
    let Ok(which) = std::env::var("KEYWAY_TEST_WRITER") else {
        return;
    };
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let history = History::open(&home, &TERMINAL);
    let prefix = format!("w{:0>2}-", which);
    let entries = load(&home).unwrap().entries;
    let own = entries
        .iter()
        .filter(|entry| entry.host.as_str().starts_with(&prefix));
    let hosts: Vec<&Host> = own.map(|entry| &entry.host).collect();
    let gate = home.join("go");
    while !gate.exists() {
        std::hint::spin_loop();
    }
    for host in hosts {
        history
            .record(host, UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
    }
}

#[test]
fn writers_that_all_see_a_full_file_rotate_it_once() {
    let extra = std::env::var("KEYWAY_TEST_CASES").ok();
    let rounds = extra.and_then(|n| n.parse().ok()).unwrap_or(ROUNDS);
    for round in 0..rounds {
        let scratch = Scratch::new("rotate");
        let line = "1\tseed\n";
        let seeds = LIMIT / line.len();
        fs::write(scratch.file("history"), line.repeat(seeds)).unwrap();
        let writers: Vec<Child> = (0..WRITERS).map(|which| scratch.writer(which)).collect();
        std::thread::sleep(Duration::from_millis(60));
        fs::write(scratch.0.join("go"), "").unwrap();
        for mut writer in writers {
            assert!(writer.wait().unwrap().success());
        }
        let recorded = scratch.recorded();
        assert_eq!(
            recorded.get("seed"),
            Some(&seeds),
            "round {round}: old lines are lost"
        );
        assert_eq!(
            recorded.len(),
            1 + WRITERS * EACH,
            "round {round}: new lines are lost"
        );
        assert!(
            recorded
                .iter()
                .all(|(name, count)| name == "seed" || *count == 1),
            "round {round}: a line is there twice: {recorded:?}"
        );
        assert!(
            scratch.file("history.old").exists(),
            "round {round}: no rotation"
        );
    }
}

#[test]
fn a_killed_writer_leaves_whole_lines() {
    let scratch = Scratch::new("killed");
    fs::write(scratch.0.join("go"), "").unwrap();
    for delay in 0..20 {
        let mut writer = scratch.writer(delay % WRITERS);
        std::thread::sleep(Duration::from_millis(u64::try_from(delay).unwrap()));
        let _ = writer.kill();
        writer.wait().unwrap();
        scratch.recorded();
    }
}
