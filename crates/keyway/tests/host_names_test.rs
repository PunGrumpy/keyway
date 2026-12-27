mod common;

use common::{keyway, stderr};
use serde_json::{Value, json};
use test_case::test_case;

const DOLLAR: &str = "Host we$b: OpenSSH 9.6 and later refuse a host name with $ in it";
const DASH: &str = "Host -dash: OpenSSH 9.6 and later refuse a host name that starts with -";
const FIX: &str = "give it another name";

fn lines() -> String {
    format!("! {DOLLAR}; {FIX}\n! {DASH}; {FIX}\n")
}

#[test_case(&["ls"], "\twe$b\t\n\t-dash\t\n"; "ls keeps the rows")]
#[test_case(&["--non-interactive", "we$b"], "ssh -- we$b\n"; "pick still tries the connection")]
#[test_case(&["--print", "--non-interactive", "we$b"], "we$b\n"; "print")]
fn a_name_ssh_refuses_is_one_warning_and_still_a_host(args: &[&str], stdout: &str) {
    let out = keyway("shell")
        .args(args)
        .assert()
        .code(0)
        .stdout(stdout.to_owned());
    let said = stderr(&out);
    let warnings: String = said
        .split_inclusive('\n')
        .filter(|l| l.starts_with('!'))
        .collect();
    assert_eq!(warnings, lines());
}

#[test]
fn json_has_the_warnings_in_the_document_and_nothing_on_stderr() {
    let out = keyway("shell")
        .args(["ls", "--json"])
        .assert()
        .code(0)
        .stderr("");
    let document: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(document["total"], 2);
    assert_eq!(
        document["warnings"],
        json!([
            {"kind": "bad_host", "message": format!("{DOLLAR}; {FIX}")},
            {"kind": "bad_host", "message": format!("{DASH}; {FIX}")},
        ])
    );
}

#[test]
fn doctor_has_one_warn_for_each_with_its_fix() {
    let out = keyway("shell").arg("doctor").assert().code(0);
    let text = String::from_utf8_lossy(&out.get_output().stdout).into_owned();
    let warns: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("[warn] include"))
        .collect();
    let line = |detail: &str| format!("[warn] include: {detail}; {FIX}");
    assert_eq!(warns, [line(DOLLAR), line(DASH)]);

    let out = keyway("shell").args(["doctor", "--json"]).assert().code(0);
    let report: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    let checks = report["checks"].as_array().unwrap();
    let check = checks
        .iter()
        .find(|check| check["name"] == "include")
        .unwrap();
    assert_eq!(
        (&check["detail"], &check["fix"]),
        (&json!(DOLLAR), &json!(FIX))
    );
}
