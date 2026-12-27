//! keyway's config reader against the real `ssh -G`, on generated config trees.
//!
//! Each tree is written twice: once under a temporary home for keyway, with relative and `~`
//! Includes, and once for ssh with every Include absolute, because ssh takes `~` from the password
//! database and would leave the fixture. ssh only ever runs as `ssh -G -F <fixture>`, and no tree
//! holds `Match exec`, `ProxyCommand` or `KnownHostsCommand`.
//!
//! Every `Host` block carries the WHAT comment `b<n>` and `SendEnv BLK<n>`. `SendEnv` adds up over
//! all the blocks that apply, so ssh says which blocks a name reaches, and WHAT says which block a
//! row came from.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use keyway_core::{Entry, Loaded, Picker, Recents, Resolution, load};

const CASES: u64 = 16;
const THREADS: u64 = 4;
const SEED: u64 = 0x6b77;
/// Names a generated `Host` line may use, and every name ssh is asked about. None holds `@`, a
/// scheme or a character ssh refuses in a host name: `docs/configuration.md` covers those.
const POOL: [&str; 8] = ["web", "web-1", "db", "db.corp", "a#b", "a=b", "café", "a+b"];
const PATTERNS: [&str; 6] = ["*", "web*", "db?corp", "*.corp", "w?b", "zz*"];

const HERE: &str = "{HERE}";

#[derive(Clone, Debug)]
struct Tree {
    files: Vec<(String, Vec<String>)>,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap_or(0)
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    fn spelled(&mut self, word: &str) -> String {
        match self.below(8) {
            0 => format!("\"{word}\""),
            1 => format!("'{word}'"),
            2 => {
                let mut chars = word.chars();
                let first = chars.next().map(String::from).unwrap_or_default();
                format!("{first}\"{}\"", chars.as_str())
            }
            _ => word.to_owned(),
        }
    }

    fn keyword(&mut self, word: &str) -> String {
        let word = match self.below(5) {
            0 => word.to_uppercase(),
            1 => word.to_lowercase(),
            2 => format!("\"{word}\""),
            _ => word.to_owned(),
        };
        // ssh skips an `=` only after a bare keyword.
        let joins: &[&str] = if word.starts_with('"') {
            &[" ", "\t", "  "]
        } else {
            &[" ", " ", "\t", "=", " = ", "  "]
        };
        format!(
            "{}{word}{}",
            self.pick(&["", "", "  ", "\t"]),
            self.pick(joins)
        )
    }

    fn end(&mut self) -> &'static str {
        self.pick(&["", "", "", "\r", " ", "\t\r", " # note web", "\u{c}"])
    }

    fn tree(&mut self) -> Tree {
        let names = [
            "config",
            "config.d/10-a.conf",
            "config.d/9-b.conf",
            "config.d/.hidden.conf",
            "sub/x.conf",
            "sub-2/x.conf",
            "with space/c.conf",
            "st*r.conf",
        ];
        let includes = [
            "config.d/*.conf",
            "config.d/*",
            "config.d/10-a.conf",
            "config.d/[!9]*.conf",
            "config.d/.h*",
            "sub*/x.conf",
            "sub**/x.conf",
            "\"with space/c.conf\"",
            "with\\ space/*.conf",
            "'with space/c.conf'",
            "st\\*r.conf",
            "missing.conf",
            "missing.conf sub/x.conf",
            "config.d",
        ];
        let mut block = 0;
        let files = names.iter().enumerate().map(|(at, name)| {
            let mut lines = vec!["# LABEL".to_owned(), String::new()];
            for _ in 0..1 + self.below(4) {
                match self.below(10) {
                    0..=5 => {
                        block += 1;
                        lines.push(self.host(block));
                    }
                    6..=8 if at == 0 || (at == 4 && self.one_in(2)) => {
                        let args = self.pick(&includes);
                        let args = args
                            .split_inclusive(' ')
                            .map(|arg| arg.to_owned())
                            .collect::<String>();
                        let keyword = self.keyword("Include");
                        lines.push(format!("{keyword}{}", here(&args)));
                    }
                    9 => lines.push("Match all".to_owned()),
                    _ => lines.push(
                        self.pick(&["", "# aside", "ServerAliveInterval 30"])
                            .to_owned(),
                    ),
                }
            }
            ((*name).to_owned(), lines)
        });
        Tree {
            files: files.collect(),
        }
    }

    fn host(&mut self, n: usize) -> String {
        let mut line = self.keyword("Host");
        for at in 0..1 + self.below(3) {
            if at > 0 {
                line.push_str(self.pick(&[" ", "\t", "  "]));
            }
            match self.below(8) {
                0 => line.push_str(self.pick(&PATTERNS)),
                1 => {
                    let _ = write!(line, "!{}", self.pick(&PATTERNS[1..]));
                }
                2 => {
                    let _ = write!(line, "!{}", self.pick(&POOL));
                }
                _ => {
                    let name = self.pick(&POOL);
                    line.push_str(&self.spelled(name));
                }
            }
        }
        let value = self.spelled(&format!("h{n}.test"));
        format!(
            "# b{n}\n{line}{}\n{}{value}{}\n  SendEnv BLK{n}",
            self.end(),
            self.keyword("HostName"),
            self.end()
        )
    }
}

fn here(args: &str) -> String {
    let mut out = String::new();
    let (mut start, mut quote, mut escaped) = (true, None, false);
    for c in args.chars() {
        let opens = quote.is_none() && (c == '"' || c == '\'');
        if start && c != ' ' && !opens {
            out.push_str(HERE);
            start = false;
        }
        if opens {
            quote = Some(c);
        } else if quote == Some(c) {
            quote = None;
        } else if c == ' ' && quote.is_none() && !escaped {
            start = true;
        }
        escaped = c == '\\' && !escaped;
        out.push(c);
    }
    out
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("keyway-vs-ssh-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Scratch(dir)
    }

    fn home(&self) -> PathBuf {
        self.0.join("keyway")
    }

    fn ssh_root(&self) -> PathBuf {
        self.0.join("ssh")
    }

    fn write(&self, tree: &Tree) {
        let dot_ssh = self.home().join(".ssh");
        let ssh_root = self.ssh_root();
        let absolute = format!("{}/", ssh_root.display());
        for (at, (name, lines)) in tree.files.iter().enumerate() {
            let text = lines.join("\n") + "\n";
            let tilde = if at % 2 == 0 { "" } else { "~/.ssh/" };
            // A quoted `~` is still expanded by ssh, so the prefix is safe inside quotes.
            put(&dot_ssh.join(name), &text.replace(HERE, tilde));
            put(&ssh_root.join(name), &text.replace(HERE, &absolute));
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn put(path: &Path, text: &str) {
    let write = || {
        fs::create_dir_all(path.parent().unwrap_or(path))?;
        fs::write(path, text)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
    };
    write().unwrap_or_else(|error| panic!("cannot write {path:?}: {error}"));
}

struct Answer {
    hostname: String,
    blocks: Vec<usize>,
}

fn ask(config: &Path, name: &str) -> Result<Answer, String> {
    let output = Command::new("ssh")
        .env("LC_ALL", "C")
        .args(["-G", "-F"])
        .arg(config)
        .args(["--", name])
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|error| panic!("cannot run ssh -G: {error}"));
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let values = |key: &str| {
        let key = format!("{key} ");
        let found = text
            .lines()
            .filter_map(move |line| line.strip_prefix(key.as_str()).map(str::to_owned));
        found.collect::<Vec<_>>()
    };
    // A file included twice sends its blocks twice, and keyway lists the first.
    let mut blocks: Vec<usize> = Vec::new();
    for value in values("sendenv") {
        let block = value.strip_prefix("BLK").and_then(|n| n.parse().ok());
        blocks.extend(block.filter(|block| !blocks.contains(block)));
    }
    Ok(Answer {
        hostname: values("hostname").concat(),
        blocks,
    })
}

/// Whether an OpenSSH new enough to split arguments as keyway does is installed (9.0 or later).
/// Without one there is nothing to compare with, and `config_rules.rs` still holds.
fn has_ssh() -> bool {
    let output = Command::new("ssh").arg("-V").stdin(Stdio::null()).output();
    let said = output.map(|output| String::from_utf8_lossy(&output.stderr).into_owned());
    let major = said.ok().and_then(|text| {
        let (_, version) = text.split_once("OpenSSH_")?;
        version.split('.').next()?.parse::<u32>().ok()
    });
    major.is_some_and(|major| major >= 9)
}

fn block_of(entry: &Entry) -> usize {
    let number = entry.what.strip_prefix('b').and_then(|n| n.parse().ok());
    number.unwrap_or_else(|| panic!("{:?} has no block number", entry.what))
}

fn check(tree: &Tree) -> Result<bool, String> {
    let scratch = Scratch::new();
    scratch.write(tree);
    let loaded = load(&scratch.home()).map_err(|error| error.to_string())?;
    let config = scratch.ssh_root().join("config");
    let mut answers = BTreeMap::new();
    for name in POOL {
        match ask(&config, name) {
            Ok(answer) => answers.insert(name, answer),
            Err(said) if said.contains("recursive") || said.contains("open user config") => {
                return if loaded.warnings.is_empty() {
                    Err(format!(
                        "ssh refuses the tree and keyway says nothing: {said}"
                    ))
                } else {
                    Ok(false)
                };
            }
            Err(said) => return Err(format!("the generator wrote a bad config: {said}")),
        };
    }
    agree(&loaded, &answers)?;
    complete(tree, &loaded, &answers).map(|()| true)
}

fn agree(loaded: &Loaded, answers: &BTreeMap<&str, Answer>) -> Result<(), String> {
    let mut listed = BTreeSet::new();
    let mut order = Vec::new();
    for entry in &loaded.entries {
        let block = block_of(entry);
        order.push(block);
        for name in entry.names() {
            let answer = answers
                .get(name)
                .ok_or_else(|| format!("{name:?} is not a name in the config"))?;
            if !answer.blocks.contains(&block) {
                return Err(format!(
                    "keyway lists {name:?} from block {block}, which ssh does not apply to it"
                ));
            }
            listed.insert(name.to_owned());
        }
        let own = format!("h{block}.test");
        if answers[entry.host.as_str()].hostname == own {
            let picker = Picker::new(vec![entry.clone()], &own, &Recents::none());
            if matches!(picker.resolve(), Resolution::NoMatch) {
                return Err(format!(
                    "{:?} is not found by its HostName {own}",
                    entry.host
                ));
            }
        }
    }
    for (name, answer) in answers {
        let rows: Vec<usize> = order
            .iter()
            .copied()
            .filter(|block| answer.blocks.contains(block))
            .collect();
        let read: Vec<usize> = answer
            .blocks
            .iter()
            .copied()
            .filter(|block| rows.contains(block))
            .collect();
        if rows != read {
            return Err(format!(
                "for {name:?} ssh reads blocks {read:?}, keyway {rows:?}"
            ));
        }
    }
    Ok(())
}

fn complete(tree: &Tree, loaded: &Loaded, answers: &BTreeMap<&str, Answer>) -> Result<(), String> {
    let listed: BTreeSet<&str> = loaded.entries.iter().flat_map(Entry::names).collect();
    for (name, answer) in answers.iter().filter(|(name, _)| !listed.contains(**name)) {
        for &block in &answer.blocks {
            if written(tree, block, name) {
                return Err(format!(
                    "ssh applies block {block} to {name:?}; keyway omits it"
                ));
            }
        }
    }
    Ok(())
}

fn written(tree: &Tree, n: usize, name: &str) -> bool {
    let start = format!("# b{n}\n");
    let blocks = tree.files.iter().flat_map(|(_, lines)| lines);
    let line = blocks
        .filter_map(|item| item.strip_prefix(&start)?.lines().next())
        .next()
        .unwrap_or_default();
    let line = line
        .split(" #")
        .next()
        .unwrap_or_default()
        .replace(['"', '\''], "");
    let line = line.trim_start();
    let rest = line.get(4..).unwrap_or_default().trim_start();
    let mut words = rest.strip_prefix('=').unwrap_or(rest).split_whitespace();
    words.any(|word| word == name)
}

fn shrink(mut tree: Tree) -> Tree {
    loop {
        let mut smaller = None;
        'search: for file in 0..tree.files.len() {
            for line in 0..tree.files[file].1.len() {
                let mut next = tree.clone();
                next.files[file].1.remove(line);
                if matches!(&check(&next), Err(why) if !why.contains("generator")) {
                    smaller = Some(next);
                    break 'search;
                }
            }
        }
        match smaller {
            Some(next) => tree = next,
            None => {
                tree.files.retain(|(_, lines)| !lines.is_empty());
                return tree;
            }
        }
    }
}

fn setting(name: &str, default: u64) -> u64 {
    let value = std::env::var(name).ok();
    value
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[test]
fn keyway_lists_what_ssh_applies_on_generated_trees() {
    if !has_ssh() {
        return;
    }
    let (cases, first) = (
        setting("KEYWAY_TEST_CASES", CASES),
        setting("KEYWAY_TEST_SEED", SEED),
    );
    let run = |share: u64| {
        let seeds = (first..first + cases).filter(move |seed| seed % THREADS == share);
        let mut read = 0;
        for seed in seeds {
            let tree = Rng(seed).tree();
            match check(&tree) {
                Ok(agreed) => read += u64::from(agreed),
                Err(why) => {
                    let small = shrink(tree);
                    let still = check(&small).err().unwrap_or_default();
                    panic!("seed {seed}: {why}\nshrunk: {still}\n{small:#?}");
                }
            }
        }
        read
    };
    let read: u64 = std::thread::scope(|scope| {
        let run = &run;
        let shares: Vec<_> = (0..THREADS)
            .map(|share| scope.spawn(move || run(share)))
            .collect();
        let reads = shares.into_iter().map(|share| {
            share
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        });
        reads.sum()
    });
    assert!(read * 2 > cases, "ssh read only {read} of {cases} trees");
}
