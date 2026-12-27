use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use keyway_core::{Entry, Key, Outcome, Picker, Reading, Recents, Resolution, load};

const CASES: u64 = 6_000;
const HOSTS_CHANGE_EVERY: u64 = 50;
const COMMANDS: u64 = 400;
const THREADS: u64 = 4;

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        usize::try_from((z ^ (z >> 31)) % n as u64).unwrap_or(0)
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    fn name(&mut self) -> String {
        const PIECES: [&str; 12] = [
            "web", "db", "prod", "stg", "a", "b", "1", "2", "10", "X", "né", "ssh",
        ];
        let pieces: Vec<&str> = (0..=self.below(3)).map(|_| self.pick(&PIECES)).collect();
        pieces.join(self.pick(&["-", ".", ""]))
    }

    fn slip(&mut self, word: &str) -> String {
        let mut word: Vec<char> = word.chars().collect();
        for _ in 0..1 + self.below(5) / 4 {
            let at = self.below(word.len().max(1)).min(word.len());
            let letter = self.pick(&["a", "e", "z", "1", "-"]).chars().next();
            match self.below(4) {
                0 => word.splice(at..at, letter).for_each(drop),
                1 if at < word.len() => drop(word.remove(at)),
                2 if at + 1 < word.len() => word.swap(at, at + 1),
                _ if at < word.len() => word.splice(at..=at, letter).for_each(drop),
                _ => {}
            }
        }
        word.into_iter().collect()
    }

    fn command(&mut self, host: &str) -> String {
        const OPTIONS: [&str; 16] = [
            "-p 2222",
            "-p2222",
            "-tp 2222",
            "-l bob",
            "-J a,b",
            "-v",
            "-4",
            "-tt",
            "-AC",
            "-o ConnectTimeout=3",
            "-oUser=eve",
            "-L 1:h:1",
            "-D 1080",
            "-i /nowhere",
            "-l -v",
            "-e none",
        ];
        let mut words = vec!["ssh"];
        for _ in 0..self.below(3) {
            words.push(self.pick(&OPTIONS));
        }
        if self.below(6) == 0 {
            words.push("--");
        }
        let host = match self.below(6) {
            0 => format!("bob@{host}"),
            1 => format!("ssh://{host}"),
            2 => format!("ssh://bob@{host}:2222/"),
            _ => host.to_owned(),
        };
        words.push(&host);
        for _ in 0..self.below(3) {
            words.push(self.pick(&OPTIONS));
        }
        for _ in 0..self.below(3) {
            words.push(self.pick(&["uptime", "-v", "--", "ls", "-p"]));
        }
        words.join(" ")
    }
}

fn setting(name: &str, default: u64) -> u64 {
    let value = std::env::var(name).ok();
    value.and_then(|v| v.parse().ok()).unwrap_or(default)
}

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let home =
            std::env::temp_dir().join(format!("keyway-fallbacks-{}-{name}", std::process::id()));
        fs::create_dir_all(home.join(".ssh")).unwrap_or_else(|error| panic!("{error}"));
        Home(home)
    }

    fn hosts(&self, lines: &[String]) -> Vec<Entry> {
        let config: String = lines.iter().map(|line| format!("Host {line}\n")).collect();
        fs::write(self.0.join(".ssh/config"), config).unwrap_or_else(|error| panic!("{error}"));
        let loaded = load(&self.0).unwrap_or_else(|error| panic!("{error}"));
        loaded.entries
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn names(picker: &Picker) -> Vec<String> {
    let listing = picker.listing();
    listing.iter().map(|entry| entry.host.to_string()).collect()
}

fn one_slip(typed: &str, name: &str) -> bool {
    let typed: Vec<char> = typed.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let mut made = Vec::new();
    for at in 0..=typed.len() {
        let (before, after) = typed.split_at(at);
        for &letter in &name {
            made.push([before, &[letter], after].concat());
            if let [_, rest @ ..] = after {
                made.push([before, &[letter], rest].concat());
            }
        }
        if let [_, rest @ ..] = after {
            made.push([before, rest].concat());
        }
        if let [a, b, rest @ ..] = after {
            made.push([before, &[*b, *a], rest].concat());
        }
    }
    typed.len() >= 3 && typed != name && made.contains(&name)
}

fn shape(picker: &Picker) -> String {
    format!("{:?}", picker.resolve())
}

fn check(entries: &[Entry], query: &str) -> Result<&'static str, String> {
    let as_typed = Picker::new(entries.to_vec(), query, &Recents::none());
    let mut picker = Picker::with_fallbacks(entries.to_vec(), query, &Recents::none());
    let listed = names(&picker);
    if *as_typed.found_by() != Reading::Typed {
        return Err("a picker without fallbacks used one".to_owned());
    }

    let mut typed = Picker::with_fallbacks(entries.to_vec(), "", &Recents::none());
    let mut ended = None;
    for c in query.chars() {
        ended = ended.or(typed.handle(Key::Char(c)));
    }
    if ended.is_some() || names(&typed) != listed || typed.found_by() != picker.found_by() {
        return Err("typed and given find different hosts".to_owned());
    }

    let how = if !names(&as_typed).is_empty() {
        if *picker.found_by() != Reading::Typed
            || listed != names(&as_typed)
            || shape(&picker) != shape(&as_typed)
        {
            return Err(format!("{:?}, but {listed:?}", names(&as_typed)));
        }
        "typed"
    } else {
        match (picker.found_by(), picker.resolve()) {
            _ if listed.is_empty() => "nothing",
            (Reading::Typed, _) => return Err(format!("{listed:?} as typed")),
            (Reading::Pasted(command), Resolution::One(entry)) => {
                if !command.ignored.is_empty()
                    || !entry.names().any(|name| name == command.destination)
                {
                    return Err(format!("{command:?} connects at once to {}", entry.host));
                }
                "a command that connects"
            }
            (Reading::Pasted(_), Resolution::Many(count)) if count == listed.len() => "a command",
            (Reading::Near(command), Resolution::NoMatch) => {
                let near = command.as_ref().map_or(query, |c| c.destination.as_str());
                let want: BTreeSet<String> = entries
                    .iter()
                    .filter(|entry| {
                        entry.names().any(|name| {
                            one_slip(near, name)
                                || near == near.to_lowercase()
                                    && one_slip(near, &name.to_lowercase())
                        })
                    })
                    .map(|entry| entry.host.to_string())
                    .collect();
                if want != listed.iter().cloned().collect() {
                    return Err(format!("near {listed:?}, not {want:?}"));
                }
                "near"
            }
            (reading, resolution) => return Err(format!("{reading:?} is {resolution:?}")),
        }
    };

    let at_once = match picker.resolve() {
        Resolution::One(entry) | Resolution::Loose(entry) => Some(entry.host.clone()),
        Resolution::NoMatch | Resolution::Many(_) => None,
    };
    let selected = picker.selected().cloned();
    let guess = *picker.found_by() != Reading::Typed;
    match picker.handle(Key::Enter) {
        None if guess && at_once.is_none() => {}
        Some(Outcome::Pick(entry)) if !guess || at_once.as_ref() == Some(&entry.host) => {}
        Some(Outcome::NoMatch) if listed.is_empty() => {}
        other => return Err(format!("Enter ahead of the frame did {other:?}")),
    }
    picker.drawn();
    match picker.handle(Key::Enter) {
        Some(Outcome::Pick(entry)) if Some(&entry.host) == selected.as_ref() => {}
        Some(Outcome::NoMatch) if selected.is_none() => {}
        other => return Err(format!("Enter did {other:?}, not {selected:?}")),
    }
    Ok(how)
}

#[test]
fn a_fallback_never_changes_what_matches_and_never_settles_on_a_guess() {
    let first = setting("KEYWAY_TEST_SEED", 0x6b77);
    let cases = setting("KEYWAY_TEST_CASES", CASES);
    let run = |share: u64| {
        let home = Home::new(&share.to_string());
        let mut seen: Vec<&'static str> = Vec::new();
        let mut hosts = Vec::new();
        let mut entries = Vec::new();
        for (at, seed) in (first..first + cases)
            .filter(|seed| seed % THREADS == share)
            .enumerate()
        {
            let mut rng = Rng(seed);
            if (at as u64).is_multiple_of(HOSTS_CHANGE_EVERY) {
                hosts = (0..=rng.below(12))
                    .map(|_| match rng.below(4) {
                        0 => format!("{} {}", rng.name(), rng.name()),
                        _ => rng.name(),
                    })
                    .collect::<Vec<String>>();
                entries = home.hosts(&hosts);
            }
            let line = &hosts[rng.below(hosts.len())];
            let name = line.split(' ').next().unwrap_or_default();
            let query = match rng.below(7) {
                0 => rng.name(),
                1 | 2 => rng.slip(name),
                3 => rng.command(name),
                5 => format!("ssh {name}"),
                4 => {
                    let slipped = rng.slip(name);
                    rng.command(&slipped)
                }
                _ => format!("{}{}", rng.pick(&["!", "^", "'", "bob@", "db "]), name),
            };
            match check(&entries, &query) {
                Ok(how) => seen.push(how),
                Err(why) => panic!("KEYWAY_TEST_SEED={seed}, {query:?} on {hosts:?}: {why}"),
            }
        }
        seen
    };
    let seen: Vec<&str> = std::thread::scope(|scope| {
        let run = &run;
        let shares: Vec<_> = (0..THREADS)
            .map(|share| scope.spawn(move || run(share)))
            .collect();
        shares
            .into_iter()
            .flat_map(|share| {
                share
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    for how in [
        "typed",
        "nothing",
        "a command that connects",
        "a command",
        "near",
    ] {
        let count = seen.iter().filter(|other| **other == how).count();
        println!("{count:>6} {how}");
        assert!(count * 100 > seen.len(), "only {count} queries were {how}");
    }
}

fn ssh_reads(home: &Home, command: &str) -> Option<[String; 3]> {
    let config = home.0.join(".ssh/config");
    let output = Command::new("ssh")
        .arg("-G")
        .arg("-F")
        .arg(&config)
        .args(command.split(' ').skip(1))
        .env("HOME", &home.0)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let get = |key: &str| {
        let mut lines = text.lines();
        lines.find_map(|line| Some(line.strip_prefix(key)?.strip_prefix(' ')?.to_owned()))
    };
    Some([get("hostname")?, get("user")?, get("port")?])
}

#[test]
fn a_pasted_command_is_read_as_the_real_ssh_reads_it() {
    let empty = Home::new("ssh");
    let _ = empty.hosts(&[]);
    if ssh_reads(&empty, "ssh web").is_none() {
        return;
    }
    let home = Home::new("ssh-hosts");
    let pool = ["web", "db", "web-1"].map(str::to_owned);
    let entries = home.hosts(&pool);
    let first = setting("KEYWAY_TEST_SEED", 0x6b77);
    let run = |share: u64| {
        let mut read = 0;
        for seed in (first..first + COMMANDS).filter(|seed| seed % THREADS == share) {
            let mut rng = Rng(seed);
            let host = rng.pick(&["web", "db", "web-1"]);
            let command = rng.command(host);
            let picker = Picker::with_fallbacks(entries.clone(), &command, &Recents::none());
            let ours = match picker.found_by() {
                Reading::Pasted(command) => Some(command),
                _ => None,
            };
            let Some([hostname, user, port]) = ssh_reads(&empty, &command) else {
                continue;
            };
            read += 1;
            let ours = ours.unwrap_or_else(|| panic!("seed {seed}: {command:?} was not read"));
            assert_eq!(ours.destination, hostname, "seed {seed}: {command:?}");
            let options: Vec<&str> = ours
                .ignored
                .iter()
                .map(String::as_str)
                .filter(|part| !part.starts_with("command "))
                .collect();
            let options = options.join(" ");
            assert_eq!(options.contains("2222"), port == "2222", "{command:?}");
            for name in ["bob", "eve"] {
                assert!(user != name || options.contains(name), "{command:?}");
            }
        }
        read
    };
    let read: u64 = std::thread::scope(|scope| {
        let run = &run;
        let shares: Vec<_> = (0..THREADS)
            .map(|share| scope.spawn(move || run(share)))
            .collect();
        shares
            .into_iter()
            .map(|share| {
                share
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .sum()
    });
    println!("ssh read {read} of {COMMANDS} commands");
    assert!(read * 2 > COMMANDS, "ssh read only {read} of {COMMANDS}");
}
