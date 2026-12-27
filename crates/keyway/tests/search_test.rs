mod common;
#[path = "common/pty.rs"]
#[allow(dead_code)]
mod pty;

use common::{fixtures, keyway, stderr};
use pty::{Exit, Options, Session};
use test_case::test_case;

fn run(home: &str, args: &[&str]) -> (i32, String) {
    let out = keyway(home).args(args).assert();
    let output = out.get_output();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let code = output.status.code().unwrap_or(-1);
    assert!(code != 0 || stderr(&out).is_empty(), "{args:?}");
    (code, text)
}

#[test_case("names")]
#[test_case("aliased")]
#[test_case("words"; "hosts named like commands")]
#[test_case("ui")]
fn connecting_printing_and_listing_agree(home: &str) {
    let loaded = keyway_core::load(&fixtures().join(home));
    let entries = loaded
        .unwrap_or_else(|error| panic!("{home}: {error}"))
        .entries;
    let mut queries: Vec<String> = Vec::new();
    for entry in &entries {
        for name in entry.names() {
            let half: String = name
                .chars()
                .take(name.chars().count().div_ceil(2))
                .collect();
            queries.extend([name.to_owned(), format!("root@{name}"), half]);
        }
    }
    queries.sort();
    queries.dedup();
    let mut connected = 0;
    for query in &queries {
        let (code, ssh) = run(home, &["pick", "--", query]);
        let (print_code, printed) = run(home, &["--print", "pick", "--", query]);
        assert_eq!(code, print_code, "{query:?}");
        if code != 0 {
            continue;
        }
        connected += 1;
        assert_eq!(ssh, format!("ssh -- {printed}"), "{query:?}");
        let (_, listed) = run(home, &["ls", "--", query]);
        let first = listed.lines().next().and_then(|row| row.split('\t').nth(1));
        assert_eq!(first, Some(printed.trim_end()), "{query:?}");
    }
    assert!(connected >= entries.len(), "{connected} queries connected");
}

#[test_case("web\r"; "the name")]
#[test_case("root@web\r"; "user at the name")]
fn enter_on_a_whole_name_connects_to_it_not_to_a_longer_name_used_last(keys: &str) {
    let mut options = Options::new("names");
    options.history = &[("web-2", 60)];
    let mut session = Session::start(options);
    session.wait_for("the first frame", |frame| frame.has("web-2"));
    session.send(keys);
    assert_eq!(session.exit(), Exit::Code(0));
    let frame = session.frame();
    assert_eq!(frame.rows[..3], ["> ssh -- web", "COOKED", "ssh -- web"]);
}
