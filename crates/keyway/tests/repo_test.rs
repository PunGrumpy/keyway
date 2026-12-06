//! Rules about the repository's shape that no compiler or lint checks.

use std::fs;
use std::path::{Path, PathBuf};

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn crates() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(crates_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("Cargo.toml").is_file())
        .collect();
    dirs.sort();
    dirs
}

/// Every file under `dir` whose extension is `extension`, at any depth.
fn files(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == extension) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn shown(path: &Path) -> String {
    path.strip_prefix(crates_dir()).map_or_else(
        |_| path.display().to_string(),
        |path| format!("crates/{}", path.display()),
    )
}

#[test]
fn the_two_binaries_are_the_same_few_lines() {
    let main = include_str!("../src/main.rs");
    let kw = include_str!("../src/bin/kw.rs");
    assert_eq!(
        main, kw,
        "crates/keyway/src/main.rs and src/bin/kw.rs differ; new logic goes to keyway_cli::main"
    );
    assert!(
        main.lines().count() <= 5,
        "crates/keyway/src/main.rs has {} lines; new logic goes to keyway_cli::main",
        main.lines().count()
    );
}

#[test]
fn every_crate_inherits_the_workspace_lints() {
    let crates = crates();
    assert!(crates.len() >= 4, "found only {crates:?}");
    for dir in crates {
        let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        let inherits = manifest
            .lines()
            .map(str::trim)
            .skip_while(|line| *line != "[lints]")
            .skip(1)
            .take_while(|line| !line.starts_with('['))
            .any(|line| line.replace(' ', "") == "workspace=true");
        assert!(
            inherits,
            "{} lacks `[lints]` with `workspace = true`",
            shown(&dir.join("Cargo.toml"))
        );
    }
}

#[test]
fn no_snapshot_holds_an_escape_byte() {
    let snapshots = files(&crates_dir(), "snap");
    assert!(!snapshots.is_empty());
    for path in snapshots {
        let bytes = fs::read(&path).unwrap();
        assert!(
            !bytes.contains(&0x1b),
            "{} holds an escape byte; a snapshot holds text, and styles are asserted cell by cell",
            shown(&path)
        );
    }
}

/// The names a `process::` path brings in: the one after it, or each in the `{...}` group after
/// it. Whitespace and line breaks between tokens do not matter.
fn process_names(source: &str) -> Vec<&str> {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut names = Vec::new();
    for (at, word) in source.match_indices("process::") {
        if source[..at].chars().next_back().is_some_and(ident) {
            continue;
        }
        let rest = source[at + word.len()..].trim_start();
        match rest.strip_prefix('{') {
            Some(group) => {
                let group = group.split('}').next().unwrap_or_default();
                names.extend(
                    group
                        .split(',')
                        .filter_map(|item| item.split_whitespace().next()),
                );
            }
            None => names.extend(rest.split(|c: char| !ident(c) && c != '*').next()),
        }
    }
    names
}

#[test]
fn only_keyway_core_ssh_runs_a_process() {
    let ssh = crates_dir().join("keyway-core/src/ssh.rs");
    let sources: Vec<PathBuf> = crates()
        .iter()
        .flat_map(|dir| files(&dir.join("src"), "rs"))
        .collect();
    assert!(sources.contains(&ssh), "found only {sources:?}");
    let runners: Vec<String> = sources
        .iter()
        .filter(|path| {
            let source = fs::read_to_string(path).unwrap();
            process_names(&source)
                .iter()
                .any(|name| *name == "Command" || *name == "*")
        })
        .map(|path| shown(path))
        .collect();
    assert_eq!(
        runners,
        [shown(&ssh)],
        "only keyway_core::ssh runs a process: pass a `Host` to `keyway_core::ssh` instead of \
         using std::process::Command"
    );
}
