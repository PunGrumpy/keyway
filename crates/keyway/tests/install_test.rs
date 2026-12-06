//! `install.sh` at the repository root, run with `sh` against a fake release in a temporary
//! directory: the archive layout and `.sha256` the release workflow publishes, served from a
//! `file://` URL, with two tiny scripts standing in for `keyway` and `kw`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const VERSION: &str = "9.9.9";
const BINARIES: [&str; 2] = ["keyway", "kw"];

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh")
}

/// The release target `install.sh` picks on this machine.
fn target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        other => panic!("no release target for {other:?}"),
    }
}

/// A fake release under `releases/v9.9.9`, and an install directory that does not exist yet.
/// Removed when the test ends.
struct Release {
    root: PathBuf,
}

impl Release {
    fn new() -> Release {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "keyway-install-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        let name = format!("keyway-{VERSION}-{}", target());
        let unpacked = root.join("build").join(&name);
        fs::create_dir_all(&unpacked).or_panic();
        for binary in BINARIES {
            let path = unpacked.join(binary);
            fs::write(&path, format!("#!/bin/sh\necho {binary} {VERSION}\n")).or_panic();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).or_panic();
        }
        let release = root.join("releases").join(format!("v{VERSION}"));
        fs::create_dir_all(&release).or_panic();
        let archive = format!("{name}.tar.gz");
        run(Command::new("tar")
            .arg("-C")
            .arg(root.join("build"))
            .arg("-czf")
            .arg(release.join(&archive))
            .arg(&name));
        // The release workflow writes `shasum -a 256` output; sha256sum writes the same line.
        let sum = run(Command::new("sh")
            .arg("-c")
            .arg(r#"shasum -a 256 "$1" 2>/dev/null || sha256sum "$1""#)
            .arg("sh")
            .arg(&archive)
            .current_dir(&release));
        fs::write(release.join(format!("{archive}.sha256")), sum.stdout).or_panic();
        Release { root }
    }

    fn archive(&self) -> PathBuf {
        self.root
            .join("releases")
            .join(format!("v{VERSION}"))
            .join(format!("keyway-{VERSION}-{}.tar.gz", target()))
    }

    fn bin(&self) -> PathBuf {
        self.root.join("bin")
    }

    fn install(&self, args: &[&str]) -> Output {
        let mut command = Command::new("sh");
        command
            .arg(script())
            .args(args)
            .env("HOME", self.root.join("home"))
            .env("KEYWAY_BIN", self.bin())
            .env(
                "KEYWAY_BASE_URL",
                format!("file://{}", self.root.join("releases").display()),
            );
        for name in ["NO_COLOR", "CLICOLOR_FORCE", "XDG_STATE_HOME", "TMPDIR"] {
            command.env_remove(name);
        }
        command.output().or_panic()
    }

    fn installed(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.bin()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|entry| entry.or_panic().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Release {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// `unwrap`, for the helpers here, which are not `#[test]` functions.
trait OrPanic<T> {
    fn or_panic(self) -> T;
}

impl<T, E: std::fmt::Display> OrPanic<T> for Result<T, E> {
    #[track_caller]
    fn or_panic(self) -> T {
        match self {
            Ok(value) => value,
            Err(error) => panic!("{error}"),
        }
    }
}

fn run(command: &mut Command) -> Output {
    let output = command.output().or_panic();
    assert!(output.status.success(), "{command:?}: {output:?}");
    output
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).or_panic()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).or_panic()
}

#[test]
fn installs_keyway_and_kw_into_keyway_bin() {
    let release = Release::new();
    let output = release.install(&["--version", VERSION]);
    assert!(output.status.success(), "{output:?}");

    assert_eq!(
        release.installed(),
        ["keyway", "kw"],
        "no staging file is left"
    );
    for binary in BINARIES {
        let path = release.bin().join(binary);
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755, "{binary} is executable");
        let ran = run(&mut Command::new(&path));
        assert_eq!(stdout(&ran), format!("{binary} {VERSION}\n"));
    }

    let out = stdout(&output);
    assert!(out.ends_with("Run keyway to pick a host.\n"), "{out}");
    assert!(!out.contains('\x1b'), "a pipe gets no escapes: {out:?}");
    assert!(
        stderr(&output).starts_with(&format!(
            "! {} is not on your PATH.",
            release.bin().display()
        )),
        "{}",
        stderr(&output)
    );
}

#[test]
fn running_it_again_replaces_the_binaries() {
    let release = Release::new();
    fs::create_dir_all(release.bin()).unwrap();
    fs::write(release.bin().join("keyway"), "old").unwrap();
    let output = release.install(&["--version", VERSION]);
    assert!(output.status.success(), "{output:?}");
    let keyway = fs::read_to_string(release.bin().join("keyway")).unwrap();
    assert!(keyway.contains(VERSION), "{keyway}");
}

#[test]
fn dry_run_prints_every_step_and_installs_nothing() {
    let release = Release::new();
    let output = release.install(&["--version", VERSION, "--dry-run"]);
    assert!(output.status.success(), "{output:?}");

    let name = format!("keyway-{VERSION}-{}", target());
    let bin = release.bin().display().to_string();
    let base = format!(
        "file://{}/v{VERSION}",
        release.root.join("releases").display()
    );
    let steps = [
        format!("› Install keyway {VERSION} for {} into {bin}", target()),
        format!("› Download {base}/{name}.tar.gz"),
        format!("› Download {base}/{name}.tar.gz.sha256"),
        format!("› Check {name}.tar.gz against its SHA-256"),
        format!("› Unpack {name}.tar.gz"),
        format!("› Move keyway to {bin}/keyway"),
        format!("› Move kw to {bin}/kw"),
        "Dry run: nothing was downloaded or changed.".to_owned(),
    ];
    assert_eq!(stdout(&output), format!("{}\n", steps.join("\n")));
    assert!(
        !release.bin().exists(),
        "the install directory is not created"
    );
}

#[test]
fn a_corrupted_archive_fails_and_installs_nothing() {
    let release = Release::new();
    let mut archive = fs::read(release.archive()).unwrap();
    archive.push(0);
    fs::write(release.archive(), archive).unwrap();

    let output = release.install(&["--version", VERSION]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let err = stderr(&output);
    assert!(
        err.starts_with(&format!(
            "Error: keyway-{VERSION}-{}.tar.gz does not match its SHA-256",
            target()
        )),
        "{err}"
    );
    assert!(err.contains("\nFix: "), "{err}");
    assert!(release.installed().is_empty(), "{:?}", release.installed());
}

#[test]
fn uninstall_removes_both_and_keeps_the_history() {
    let release = Release::new();
    assert!(release.install(&["--version", VERSION]).status.success());

    let dry = release.install(&["--uninstall", "--dry-run"]);
    assert!(dry.status.success(), "{dry:?}");
    assert_eq!(
        release.installed(),
        ["keyway", "kw"],
        "a dry run removes nothing"
    );

    let output = release.install(&["--uninstall"]);
    assert!(output.status.success(), "{output:?}");
    assert!(release.installed().is_empty(), "{:?}", release.installed());
    let bin = release.bin().display().to_string();
    let state = release.root.join("home/.local/state/keyway");
    assert_eq!(
        stdout(&output),
        format!(
            "› Remove {bin}/keyway\n› Remove {bin}/kw\nYour history in {} stays; remove it \
             yourself if you want it gone.\n",
            state.display()
        )
    );
}

#[test]
fn an_unknown_option_is_a_usage_error() {
    let release = Release::new();
    let output = release.install(&["--nope"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        stderr(&output),
        "Error: unknown option \"--nope\"\nFix: run install.sh --help for the options.\n"
    );
}
