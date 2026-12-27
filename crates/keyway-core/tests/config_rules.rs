//! The shrunk inputs `config_vs_ssh.rs` found, each with the answer real ssh gives, so they are
//! checked where no OpenSSH is installed too.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use keyway_core::{Loaded, Picker, Recents, Resolution, load};
use test_case::test_case;

struct Home(PathBuf);

impl Home {
    fn new(files: &[(&str, &[u8])]) -> Home {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("keyway-rules-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (name, text) in files {
            let path = dir.join(".ssh").join(name);
            let parent = path.parent().unwrap_or(&dir);
            fs::create_dir_all(parent)
                .and_then(|()| fs::write(&path, text))
                .unwrap_or_else(|error| panic!("cannot write {path:?}: {error}"));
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

fn rows(loaded: &Loaded) -> Vec<String> {
    let entries = loaded.entries.iter();
    entries
        .map(|entry| entry.names().collect::<Vec<_>>().join(" "))
        .collect()
}

fn root(text: &[u8]) -> Loaded {
    Home::new(&[("config", text)]).load()
}

#[test_case(b"Host web !web\n" => Vec::<String>::new(); "a negated name")]
#[test_case(b"Host !web web db\n" => vec!["db"]; "the negation comes first")]
#[test_case(b"Host web-1 db !web*\n" => vec!["db"]; "a negated star")]
#[test_case(b"Host web db !w?b\n" => vec!["db"]; "a negated question mark")]
#[test_case(b"Host web !WEB !we !webs\n" => vec!["web"]; "a negation of another name")]
#[test_case(b"Host 'web'\n" => vec!["web"]; "single quotes")]
#[test_case(b"Host 'it\"s' \"it's\"\n" => vec!["it\"s it's"]; "a quote inside the other kind")]
#[test_case(b"Host a\\\"b\n" => vec!["a\"b"]; "an escaped quote")]
#[test_case(b"Host a\\b\n" => vec!["a\\b"]; "a backslash that escapes nothing")]
#[test_case(b"Host a\\ b\n" => Vec::<String>::new(); "an escaped space is in the name")]
#[test_case(b"Host =eq\nHost==eq\n" => vec!["eq", "=eq"]; "one equals sign is skipped")]
#[test_case(b"\"Host\" web\n" => vec!["web"]; "a quoted keyword")]
#[test_case(b"Host web\x0c\n" => vec!["web"]; "a form feed at the end")]
#[test_case(b"Host web\xc2\xa0db\n" => Vec::<String>::new(); "a no-break space separates nothing")]
#[test_case(b"Host caf\xe9 web\n" => vec!["web"]; "a name that is not UTF-8")]
#[test_case(b"Host w\xe2\x80\x8beb db\n" => vec!["db"]; "a name with a zero-width space")]
#[test_case(b"Host w\xe2\x80\xaeeb db\n" => vec!["db"]; "a name with a bidi override")]
fn a_host_line_names_what_ssh_matches(text: &[u8]) -> Vec<String> {
    rows(&root(text))
}

#[test_case("\"HostName\" h1.test"; "a quoted keyword")]
#[test_case("HostName 'h1.test'"; "single quotes")]
#[test_case("HostName h1.test\u{c}"; "a form feed at the end")]
fn a_hostname_is_searched_as_ssh_reads_it(line: &str) {
    let loaded = root(format!("Host web\n{line}\n").as_bytes());
    let picker = Picker::new(loaded.entries, "h1.test", &Recents::none());
    assert!(matches!(
        picker.resolve(),
        Resolution::One(_) | Resolution::Loose(_)
    ));
}

#[test_case("Host a" => (vec!["a".to_owned()], 1); "inside another host")]
#[test_case("Host a !web w*" => (vec!["a".to_owned()], 1); "inside a pattern that excludes it")]
#[test_case("Host w*" => (vec!["web".to_owned()], 0); "inside a pattern that matches it")]
#[test_case("Match all" => (vec!["web".to_owned()], 0); "inside a Match block")]
#[test_case("Match host x" => (vec!["web".to_owned()], 0); "a Match keyway cannot judge")]
fn an_include_inside_a_block_applies_only_where_the_block_does(
    block: &str,
) -> (Vec<String>, usize) {
    let config = format!("{block}\n  Include inner\n");
    let home = Home::new(&[
        ("config", config.as_bytes()),
        ("inner", b"Include deeper\n"),
        ("deeper", b"Host web\n"),
    ]);
    let loaded = home.load();
    (rows(&loaded), loaded.warnings.len())
}

#[test]
fn an_include_that_a_block_disables_says_so_once() {
    let home = Home::new(&[
        ("config", b"Host a\nInclude inner\n"),
        ("inner", b"Host web\nHost db\n"),
    ]);
    let warnings: Vec<String> = home
        .load()
        .warnings
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        warnings,
        [
            "Include inner: skipped, ssh reads it only for the Host line above it, so web never matches; move it above the first Host"
        ]
    );
}

#[test]
fn an_include_that_only_sets_options_inside_a_block_is_silent() {
    let home = Home::new(&[
        ("config", b"Host a\nInclude inner\n"),
        ("inner", b"User ops\nHost *\nUser x\n"),
    ]);
    assert!(home.load().warnings.is_empty());
}

#[test]
fn a_file_included_uselessly_and_then_properly_lists_its_hosts() {
    let home = Home::new(&[
        (
            "config",
            b"Host a\nInclude inner\nMatch all\nInclude inner\n",
        ),
        ("inner", b"Host web\n"),
    ]);
    assert_eq!(rows(&home.load()), ["a", "web"]);
}

#[test_case("Include sub*/x\n" => vec!["hyphen", "plain", "star"]; "a star before a slash sorts whole paths")]
#[test_case("Include su**/x\n" => vec!["hyphen", "plain", "star"]; "two stars are one star")]
#[test_case("Include sub\\*/x\n" => vec!["star"]; "an escaped star is a star")]
#[test_case("Include 'sub/x'\n" => vec!["plain"]; "single quotes")]
fn an_include_finds_the_files_ssh_does_in_its_order(config: &str) -> Vec<String> {
    let home = Home::new(&[
        ("config", config.as_bytes()),
        ("sub/x", b"Host plain\n"),
        ("sub-2/x", b"Host hyphen\n"),
        ("sub*/x", b"Host star\n"),
    ]);
    let mut rows = rows(&home.load());
    // `*` is 0x2a, before `-` and `/`: ssh reads `sub*` first.
    if rows.len() == 3 {
        assert_eq!(rows.remove(0), "star");
        rows.push("star".to_owned());
    }
    rows
}

#[test_case("d/*" => vec!["seen"]; "a star skips hidden files")]
#[test_case("d/.h*" => vec!["hidden"]; "a written dot finds them")]
#[test_case("d/[.]h*" => Vec::<String>::new(); "a dot in brackets does not")]
#[test_case(".d/*" => vec!["inside"]; "a written hidden directory")]
#[test_case("*/x" => vec!["seen"]; "a star skips hidden directories")]
fn a_wildcard_matches_no_leading_dot(include: &str) -> Vec<String> {
    let config = format!("Include {include}\n");
    let home = Home::new(&[
        ("config", config.as_bytes()),
        ("d/x", b"Host seen\n"),
        ("d/.h", b"Host hidden\n"),
        (".d/x", b"Host inside\n"),
    ]);
    rows(&home.load())
}

/// The glob crate skips a file name it cannot read as UTF-8. The other files still count. macOS
/// refuses such a name, so only Linux can have one.
#[cfg(target_os = "linux")]
#[test]
fn a_file_name_that_is_not_utf8_costs_only_that_file() {
    use std::os::unix::ffi::OsStrExt;
    let home = Home::new(&[("config", b"Include d/*\n"), ("d/x", b"Host web\n")]);
    let name = std::ffi::OsStr::from_bytes(b"caf\xe9");
    fs::write(home.0.join(".ssh/d").join(name), "Host db\n").unwrap();
    assert_eq!(rows(&home.load()), ["web"]);
}

#[test]
fn files_that_all_include_each_other_are_each_read_once() {
    let names: Vec<String> = (0..12).map(|n| format!("d/{n:02}")).collect();
    let texts: Vec<String> = (0..12)
        .map(|n| format!("Host h{n:02}\nMatch all\nInclude d/*\n"))
        .collect();
    let mut files: Vec<(&str, &[u8])> = vec![("config", b"Include d/*\n")];
    files.extend(
        names
            .iter()
            .map(String::as_str)
            .zip(texts.iter().map(String::as_bytes)),
    );
    let home = Home::new(&files);
    let (sender, done) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let loaded = home.load();
        drop(home);
        let _ = sender.send((loaded.entries.len(), loaded.included));
    });
    let answer = done.recv_timeout(std::time::Duration::from_secs(10));
    assert_eq!(answer, Ok((12, 12)));
}
