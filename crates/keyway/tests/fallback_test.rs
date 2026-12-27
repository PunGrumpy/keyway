mod common;
#[path = "common/pty.rs"]
#[allow(dead_code)]
mod pty;

use common::{keyway, stderr};
use insta::assert_snapshot;
use pty::{Exit, Options, Session};
use test_case::test_case;

#[test_case("ui", "ssh lab-a", "lab-a"; "a name")]
#[test_case("ui", "ssh -- lab-a", "lab-a"; "after the dashes")]
#[test_case("ui", "ssh ssh://lab-a", "lab-a"; "a uri")]
#[test_case("names", "ssh web", "web"; "a name that starts others")]
#[test_case("names", "ssh pg-primary", "db-prod"; "another name on the host line")]
fn a_pasted_command_that_is_only_a_host_connects(home: &str, query: &str, host: &str) {
    for flags in [&[][..], &["--non-interactive"]] {
        keyway(home)
            .args(flags)
            .arg(query)
            .assert()
            .success()
            .stdout(format!("ssh -- {host}\n"))
            .stderr("");
    }
    keyway(home)
        .args(["--print", query])
        .assert()
        .success()
        .stdout(format!("{host}\n"));
}

#[test_case("ssh lab-a -p 22", "-p 22"; "an option after the host")]
#[test_case("ssh -p 22 deploy@lab-a", "-p 22, user deploy"; "an option and a user")]
#[test_case("ssh deploy@lab-a", "user deploy"; "a user")]
#[test_case("ssh -J a,b lab-a uptime", "-J a,b, command uptime"; "a jump and a command")]
#[test_case("ssh ssh://lab-a:2200", "port 2200"; "the port of a uri")]
#[test_case("ssh -v lab-a", "-v"; "a flag")]
fn a_pasted_command_with_more_in_it_never_connects_at_once(query: &str, ignored: &str) {
    for flags in [
        &[][..],
        &["--non-interactive"],
        &["--print"],
        &["--print", "--json"],
    ] {
        let out = keyway("ui")
            .args(flags)
            .arg(query)
            .assert()
            .code(2)
            .stdout("");
        let said = stderr(&out);
        assert!(said.contains(ignored), "{flags:?}: {said}");
        assert!(said.contains("`keyway lab-a`"), "{flags:?}: {said}");
    }
}

#[test]
fn a_pasted_command_that_names_no_host_exactly_never_connects_at_once() {
    keyway("names")
        .arg("postgres")
        .assert()
        .success()
        .stdout("ssh -- db-prod\n");
    let out = keyway("names")
        .arg("ssh postgres")
        .assert()
        .code(2)
        .stdout("");
    assert_snapshot!("pasted_loose", stderr(&out));
    let out = keyway("ui").arg("ssh -v lab").assert().code(2).stdout("");
    assert_snapshot!("pasted_several", stderr(&out));
}

#[test]
fn the_error_for_a_pasted_command_names_what_was_ignored() {
    let query = "ssh -p 22 deploy@lab-a uptime";
    let out = keyway("ui").arg(query).assert().code(2);
    assert_snapshot!("pasted_ignored", stderr(&out));
    let out = keyway("ui")
        .args(["--print", "--json", query])
        .assert()
        .code(2);
    assert_snapshot!("pasted_ignored_json", stderr(&out));
}

#[test_case("newstg-consl1"; "one near host")]
#[test_case("newstg-consul9"; "two near hosts")]
#[test_case("ssh newstg-consl1"; "in a pasted command")]
#[test_case("deploy@newstg-consl1"; "after a user")]
fn a_near_name_is_never_connected_to_without_the_picker(query: &str) {
    for flags in [
        &[][..],
        &["--non-interactive"],
        &["--print"],
        &["--print", "--json"],
    ] {
        let out = keyway("ui")
            .args(flags)
            .arg(query)
            .assert()
            .code(1)
            .stdout("");
        let said = stderr(&out);
        assert!(said.contains("no host matches"), "{flags:?}: {said}");
        assert!(
            said.contains("`keyway newstg-consul1`"),
            "{flags:?}: {said}"
        );
    }
    for command in ["ls", "inspect"] {
        keyway("ui")
            .args([command, query])
            .assert()
            .code(1)
            .stdout("");
    }
}

#[test]
fn the_error_for_a_typo_names_the_near_hosts() {
    let out = keyway("ui").arg("newstg-consul9").assert().code(1);
    assert_snapshot!("near_two", stderr(&out));
    let out = keyway("many").arg("host-1x").assert().code(1);
    assert_snapshot!("near_many", stderr(&out));
    let out = keyway("ui")
        .args(["--print", "--json", "newstg-consl1"])
        .assert()
        .code(1);
    assert_snapshot!("near_json", stderr(&out));
}

fn opened(home: &'static str, args: &'static [&'static str]) -> Session {
    let mut options = Options::new(home);
    options.args = args;
    Session::start(options)
}

#[test]
fn one_near_name_opens_the_picker_and_enter_connects_to_it() {
    let mut session = opened("ui", &["newstg-consl1"]);
    session.wait_for("the near name", |frame| {
        frame.has("Near names: no host matches \"newstg-consl1\"")
            && frame.has("1 near")
            && frame
                .bar
                .as_ref()
                .is_some_and(|bar| bar.starts_with("newstg-consul1"))
    });
    session.send("\r");
    assert_eq!(session.exit(), Exit::Code(0));
    assert_eq!(
        session.frame().rows[..3],
        ["> ssh -- newstg-consul1", "COOKED", "ssh -- newstg-consul1"]
    );
}

#[test]
fn a_pasted_command_opens_the_picker_and_enter_connects_without_what_it_ignores() {
    let mut session = opened("names", &["ssh -p 22 deploy@web uptime"]);
    session.wait_for("the note", |frame| {
        frame.has("Ignoring -p 22, user deploy, command uptime from the ssh command")
            && frame
                .bar
                .as_ref()
                .is_some_and(|bar| bar.split_whitespace().next() == Some("web"))
    });
    session.send("\r");
    assert_eq!(session.exit(), Exit::Code(0));
    assert_eq!(
        session.frame().rows[..3],
        ["> ssh -- web", "COOKED", "ssh -- web"]
    );
}

#[test]
fn a_near_name_picked_with_print_goes_to_stdout() {
    let file = std::env::temp_dir().join(format!("keyway-near-{}", std::process::id()));
    let mut options = Options::new("ui");
    options.args = &["--print", "lab-q"];
    options.stdout_file = Some(file.clone());
    let mut session = Session::start(options);
    session.wait_for("the near names", |frame| frame.has("2 near"));
    session.send("\x1b[B\r");
    assert_eq!(session.exit(), Exit::Code(0));
    let printed = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    assert_eq!(printed, "lab-b\n");
}
