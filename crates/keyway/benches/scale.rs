//! How long load, ranking and `ls` take on a config of thousands of hosts. `make bench` runs it.
//!
//! Prints one tab-separated row per metric and size. The numbers compare two commits on one
//! machine; they are not an absolute claim. `KEYWAY_BENCH_SIZES=500,2000` picks other sizes.

use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use keyway_core::{Key, Picker, Recents};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const SIZES: [usize; 3] = [2_000, 10_000, 50_000];
/// Runs of each in-process measurement.
const RUNS: usize = 7;
/// Runs of each command, which costs a process spawn and a full load every time.
const COMMAND_RUNS: usize = 5;
/// Files under `config.d`, so the loader follows an `Include` glob as it does on a real config.
const FILES: usize = 10;
/// Picker rows drawn after each key, about a short terminal's worth.
const ROOM: usize = 20;
/// The prefix of a host's name and the ENV label line of the files it lives in.
const ENVS: [(&str, &str); 4] = [
    ("prod", "PROD — production, VPN only"),
    ("stg", "STAGING — shared test environment"),
    ("lab", "LAB — personal VMs"),
    ("dev", "DEV: developer sandboxes"),
];
const SERVICES: [&str; 6] = ["consul", "db", "web", "api", "cache", "bastion"];
/// The RFC 5737 documentation ranges, so no generated address is anyone's real host.
const NETWORKS: [&str; 3] = ["192.0.2", "198.51.100", "203.0.113"];
const USERS: [&str; 3] = ["ops", "deploy", "postgres"];
/// Typed a key at a time: a substring, initials, nothing, an address and two words.
const QUERIES: [&str; 5] = ["consul", "pdb", "zzz", "192.0", "prod db"];
const COMMANDS: [&[&str]; 3] = [
    &["ls", "--json"],
    &["ls"],
    &["ls", "--recent", "--json", "--", "consul"],
];
/// Hosts in the generated history, so `ls --recent` has uses to rank by.
const RECENT: usize = 200;

#[expect(
    clippy::print_stdout,
    reason = "the bench's result is a TSV table on stdout"
)]
fn main() -> Result<()> {
    let sizes = sizes()?;
    let keyway = Path::new(env!("CARGO_BIN_EXE_keyway"));
    println!("metric\tn\tmedian_ms\tmin_ms\tmax_ms\truns");
    for n in sizes {
        let home = Home::generate(n)?;
        measure(&home, n, keyway)?;
    }
    Ok(())
}

fn sizes() -> Result<Vec<usize>> {
    let Ok(list) = std::env::var("KEYWAY_BENCH_SIZES") else {
        return Ok(SIZES.to_vec());
    };
    let sizes = list
        .split(',')
        .map(|size| {
            size.trim()
                .replace('_', "")
                .parse::<usize>()
                .ok()
                .filter(|&size| size > 0)
                .ok_or_else(|| format!("KEYWAY_BENCH_SIZES: {size:?} is not a host count"))
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(sizes)
}

fn measure(home: &Home, n: usize, keyway: &Path) -> Result<()> {
    let loaded = keyway_core::load(&home.home())?;
    if loaded.entries.len() != n || !loaded.warnings.is_empty() {
        return Err(format!(
            "the generated config loaded {} hosts and {} warnings, expected {n} and none",
            loaded.entries.len(),
            loaded.warnings.len()
        )
        .into());
    }

    let mut samples = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let start = Instant::now();
        let loaded = black_box(keyway_core::load(black_box(&home.home()))?);
        samples.push(start.elapsed());
        drop(loaded);
    }
    report("load", n, &samples);

    let recents = Recents::none();
    let mut samples = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let entries = loaded.entries.clone();
        let start = Instant::now();
        let picker = black_box(Picker::new(black_box(entries), "", &recents));
        samples.push(start.elapsed());
        drop(picker);
    }
    report("picker_new", n, &samples);

    for query in QUERIES {
        let mut samples = Vec::with_capacity(RUNS * query.len());
        for _ in 0..RUNS {
            let mut picker = Picker::new(loaded.entries.clone(), "", &recents);
            for c in query.chars() {
                let start = Instant::now();
                let outcome = picker.handle(black_box(Key::Char(c)));
                black_box(&picker.view(ROOM));
                samples.push(start.elapsed());
                if outcome.is_some() {
                    return Err(format!("typing {c:?} of {query:?} ended the picker").into());
                }
            }
            let matched = picker.view(ROOM).matched;
            if (matched == 0) != (query == "zzz") {
                return Err(format!("{query:?} matched {matched} of {n} hosts").into());
            }
        }
        report(&format!("key {query}"), n, &samples);
    }

    for args in COMMANDS {
        let mut samples = Vec::with_capacity(COMMAND_RUNS);
        for _ in 0..COMMAND_RUNS {
            samples.push(run(keyway, home, args)?);
        }
        report(&format!("keyway {}", args.join(" ")), n, &samples);
    }
    Ok(())
}

/// The wall time of one command, from spawn until stdout is read to its end and the process exits.
fn run(keyway: &Path, home: &Home, args: &[&str]) -> Result<Duration> {
    let mut command = Command::new(keyway);
    command
        .args(args)
        .env("HOME", home.home())
        .env("XDG_STATE_HOME", home.state());
    for name in ["NO_COLOR", "CLICOLOR_FORCE", "COLUMNS", "TERM"] {
        command.env_remove(name);
    }
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("KEYWAY_") {
            command.env_remove(name);
        }
    }
    let start = Instant::now();
    let output = command.output()?;
    let elapsed = start.elapsed();
    if !output.status.success() || output.stdout.is_empty() {
        return Err(format!(
            "keyway {} {} with {} bytes of stdout: {}",
            args.join(" "),
            output.status,
            output.stdout.len(),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    black_box(output.stdout);
    Ok(elapsed)
}

/// Print one row. For a `key` metric the samples are single keystrokes, so `max_ms` is the
/// slowest key and `runs` counts keys.
#[expect(
    clippy::print_stdout,
    reason = "the bench's result is a TSV table on stdout"
)]
fn report(metric: &str, n: usize, samples: &[Duration]) {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let (Some(min), Some(max)) = (sorted.first(), sorted.last()) else {
        return;
    };
    let middle = sorted.len() / 2;
    let median = if sorted.len().is_multiple_of(2) {
        (sorted[middle - 1] + sorted[middle]) / 2
    } else {
        sorted[middle]
    };
    println!(
        "{metric}\t{n}\t{:.3}\t{:.3}\t{:.3}\t{}",
        ms(median),
        ms(*min),
        ms(*max),
        sorted.len()
    );
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

/// A temporary directory with a generated `HOME` and state directory, removed on drop. Nothing
/// here reads the real `~/.ssh`.
struct Home {
    root: PathBuf,
}

impl Home {
    fn generate(n: usize) -> Result<Home> {
        let root = std::env::temp_dir().join(format!("keyway-bench-{}-{n}", process::id()));
        fs::create_dir(&root)?;
        let home = Home { root };
        let ssh = home.home().join(".ssh");
        fs::create_dir_all(ssh.join("config.d"))?;
        fs::write(ssh.join("config"), "Include config.d/*.conf\n")?;
        for file in 0..FILES {
            let text = config_file(ENVS[file % ENVS.len()], hosts(file, n))?;
            fs::write(ssh.join("config.d").join(format!("{file:02}.conf")), text)?;
        }
        let state = home.state().join("keyway");
        fs::create_dir_all(&state)?;
        fs::write(state.join("history"), history(n)?)?;
        Ok(home)
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // Ignored: a leftover directory in the temp dir costs nothing but space.
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The hosts of file `file` out of `n`: ten even, contiguous slices.
fn hosts(file: usize, n: usize) -> std::ops::Range<usize> {
    file * n / FILES..(file + 1) * n / FILES
}

/// One included file: the ENV label on line 1, a section heading every twelve hosts, a WHAT
/// comment of its own on every third host and an alias on every fifth.
fn config_file((env, label): (&str, &str), hosts: std::ops::Range<usize>) -> Result<String> {
    let mut text = format!("# {label}\n");
    for (place, i) in hosts.enumerate() {
        let service = SERVICES[i % SERVICES.len()];
        if place % 12 == 0 {
            write!(text, "\n# {service} tier\n")?;
        } else if i % 3 == 0 {
            writeln!(text, "# {service} node {i} — mgmt")?;
        }
        write!(text, "Host {env}-{service}{i}")?;
        if i % 5 == 0 {
            write!(text, " {service}{i}.{env}")?;
        }
        writeln!(
            text,
            "\n  HostName {}.{}\n  User {}",
            NETWORKS[i % NETWORKS.len()],
            i % 254 + 1,
            USERS[i % USERS.len()]
        )?;
    }
    Ok(text)
}

/// Connections to `RECENT` hosts spread over the config, an hour apart, the latest first.
fn history(n: usize) -> Result<String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut text = String::new();
    let step = (n / RECENT).max(1);
    for (k, i) in (0..n).step_by(step).take(RECENT).enumerate() {
        let file = (0..FILES)
            .find(|&file| hosts(file, n).contains(&i))
            .unwrap_or(0);
        let (env, _) = ENVS[file % ENVS.len()];
        let service = SERVICES[i % SERVICES.len()];
        let at = now.saturating_sub(3_600 * k as u64);
        writeln!(text, "{at}\t{env}-{service}{i}")?;
    }
    Ok(text)
}
