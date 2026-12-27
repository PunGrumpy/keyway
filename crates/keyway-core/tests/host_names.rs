//! `Host` names ssh does not use as written. Each answer in the tables is what `ssh -G -- <name>`
//! says; [`the_warnings_agree_with_the_ssh_installed_here`] asks it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use keyway_core::{Loaded, Picker, Recents, Resolution, load};
use test_case::test_case;

struct Home(PathBuf);

impl Home {
    fn new(files: &[(&str, &str)]) -> Home {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("keyway-names-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let dot_ssh = dir.join(".ssh");
        fs::create_dir_all(&dot_ssh).unwrap_or_else(|error| panic!("{error}"));
        for (name, text) in files {
            fs::write(dot_ssh.join(name), text).unwrap_or_else(|error| panic!("{error}"));
        }
        Home(dir)
    }

    fn load(&self) -> Loaded {
        load(&self.0).unwrap_or_else(|error| panic!("{error}"))
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read(config: &str) -> Loaded {
    Home::new(&[("config", config)]).load()
}

fn warnings(loaded: &Loaded) -> Vec<String> {
    loaded.warnings.iter().map(ToString::to_string).collect()
}

const LOOKS_UP_WEB: &str = "ssh looks up web instead, so the settings under this name are not used; name it web, and set User and Port under it";
const NO_HOST: &str = "ssh finds no host to connect to in it; give it another name";

#[test_case("ops@web", LOOKS_UP_WEB; "a user")]
#[test_case("a@b@web", LOOKS_UP_WEB; "the last at sign counts")]
#[test_case("ssh://web", LOOKS_UP_WEB; "a scheme")]
#[test_case("ssh://ops@web:22/", LOOKS_UP_WEB; "a scheme with a user and a port")]
#[test_case("ssh://web.", LOOKS_UP_WEB; "a scheme with a dot at the end")]
#[test_case("we$b", "OpenSSH 9.6 and later refuse a host name with $ in it; give it another name"; "a dollar sign")]
#[test_case("ops@we$b", "OpenSSH 9.6 and later refuse a host name with $ in it; give it another name"; "a dollar sign after a user")]
#[test_case("a,$b", "OpenSSH 9.6 and later refuse a host name with $ in it; give it another name"; "a comma and a dollar sign")]
#[test_case("a,b", "OpenSSH 10.0 and later refuse a host name with , in it; give it another name"; "a comma")]
#[test_case("-x", "OpenSSH 9.6 and later refuse a host name that starts with -; give it another name"; "a dash first")]
#[test_case("@web", NO_HOST; "no user before the at sign")]
#[test_case("ops@", NO_HOST; "no host after the at sign")]
#[test_case("ssh://", NO_HOST; "a scheme alone")]
#[test_case("ssh://web/x", NO_HOST; "a scheme with a path")]
#[test_case("ssh://web:0", NO_HOST; "a scheme with a port that is none")]
fn a_name_ssh_does_not_use_keeps_its_row_and_gets_one_warning(name: &str, said: &str) {
    let loaded = read(&format!("Host \"{name}\"\nUser x\nHost \"{name}\"\n"));
    assert_eq!(warnings(&loaded), [format!("Host {name}: {said}")]);
    let picker = Picker::new(loaded.entries, name, &Recents::none());
    let settled = picker.resolve();
    assert!(
        matches!(settled, Resolution::One(entry) if entry.host.as_str() == name),
        "{settled:?}"
    );
}

#[test_case("Host web web-1 db.corp a#b a=b a+b a_b café ^web db$ob\n" => 1; "only the dollar sign")]
#[test_case("Host web a%b ::1 [::1] a:b a/b ~x SSH://web sftp://web ssh:web .\n" => 0; "odd names ssh takes")]
#[test_case("Host web ops@web\n" => 0; "ssh finds the same block by the name it looks up")]
#[test_case("Host ops@web w*\n" => 0; "ssh finds the same block by a pattern")]
#[test_case("Host ops@web w* !web\n" => 1; "a pattern that excludes the name it looks up")]
#[test_case("Host ops@*\n" => 0; "a pattern has no row")]
#[test_case("Host ops@web ops@db\n" => 2; "each name")]
fn only_a_name_ssh_does_not_use_is_a_warning(config: &str) -> usize {
    read(config).warnings.len()
}

#[test]
fn a_block_that_scopes_the_file_counts_too() {
    let home = Home::new(&[
        ("config", "Host ops@*\nInclude inner\n"),
        ("inner", "Host ops@web we*\n"),
    ]);
    let said = warnings(&home.load());
    assert_eq!(said, [format!("Host ops@web: {LOOKS_UP_WEB}")]);
}

/// The installed OpenSSH, when it is 10.0 or later: the first that refuses a comma.
fn has_ssh() -> bool {
    let output = Command::new("ssh").arg("-V").stdin(Stdio::null()).output();
    let said = output.map(|output| String::from_utf8_lossy(&output.stderr).into_owned());
    let major = said.ok().and_then(|text| {
        let (_, version) = text.split_once("OpenSSH_")?;
        version.split('.').next()?.parse::<u32>().ok()
    });
    major.is_some_and(|major| major >= 10)
}

fn uses(config: &Path, name: &str) -> bool {
    let output = Command::new("ssh")
        .args(["-G", "-F"])
        .arg(config)
        .args(["--", name])
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|error| panic!("cannot run ssh -G: {error}"));
    let text = String::from_utf8_lossy(&output.stdout);
    output.status.success() && text.lines().any(|line| line == "hostname used.test")
}

#[test]
fn the_warnings_agree_with_the_ssh_installed_here() {
    if !has_ssh() {
        return;
    }
    let ascii = ('!'..='~').filter(|c| !matches!(c, '*' | '?'));
    let mut names: Vec<String> = ascii
        .flat_map(|c| [format!("{c}b"), format!("a{c}b"), format!("ops@a{c}b")])
        .filter(|name| !name.starts_with('!'))
        .collect();
    let schemes = [
        "",
        "web",
        "web/",
        "web/x",
        "web:22",
        "web:22/",
        "web:22/x",
        "web:",
        "web:/",
        "web:0",
        "web:65536",
        "ops@web",
        "@web",
        "a@b@web",
        "web.",
        ".web",
        "a..b",
        "-x",
        "a_b",
        "a,b",
        "::1",
        "[::1]",
        "café",
        "WEB",
    ];
    names.extend(schemes.map(|rest| format!("ssh://{rest}")));
    names.extend(
        [
            "a@b@c",
            "ops@",
            "SSH://web",
            "sftp://web",
            "x@ssh://web",
            "café",
        ]
        .map(String::from),
    );
    let wrong: Vec<String> = thread::scope(|scope| {
        let checks: Vec<_> = names
            .chunks(names.len().div_ceil(8))
            .map(|names| scope.spawn(|| names.iter().filter_map(|name| disagree(name)).collect()))
            .collect();
        let found = checks.into_iter().map(|check| check.join());
        found
            .flat_map(|found: thread::Result<Vec<String>>| {
                found.unwrap_or_else(|_| vec!["a panic".to_owned()])
            })
            .collect()
    });
    assert_eq!(wrong, Vec::<String>::new());
}

fn disagree(name: &str) -> Option<String> {
    let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
    let home = Home::new(&[(
        "config",
        &format!("Host \"{escaped}\"\nHostName used.test\n"),
    )]);
    let loaded = home.load();
    assert_eq!(loaded.entries.len(), 1, "{name}");
    let used = uses(&home.0.join(".ssh/config"), name);
    (used == !loaded.warnings.is_empty())
        .then(|| format!("{name}: ssh uses it: {used}, {:?}", warnings(&loaded)))
}
