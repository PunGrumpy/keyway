use std::ffi::OsString;
use std::io;

use insta::assert_snapshot;
use keyway_core::Refusal;
use keyway_ui::ColorConfig;
use test_case::test_case;

use super::args::{Command, UsageError, parse};
use super::error::{Error, Exit, Reason};
use super::help::{self, MAX_WIDTH, MIN_WIDTH};
use super::spec::{self, COMMANDS, EXIT_STATUS, GLOBAL, Row};
use crate::commands::list::{ListFormat, Order};
use crate::commands::pick::Landing;
use crate::commands::{doctor, inspect, list, pick};

const PLAIN: ColorConfig = ColorConfig::none();

fn argv(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

fn command(args: &[&str]) -> Result<Command, UsageError> {
    parse(argv(args)).command
}

fn pick_for(query: &str) -> Result<Command, UsageError> {
    pick_then(query, Landing::Connect)
}

fn pick_then(query: &str, landing: Landing) -> Result<Command, UsageError> {
    Ok(Command::Pick {
        query: query.to_owned(),
        landing,
    })
}

fn list_as(query: &str, format: ListFormat) -> Result<Command, UsageError> {
    list_in(query, format, Order::Config)
}

fn list_in(query: &str, format: ListFormat, order: Order) -> Result<Command, UsageError> {
    Ok(Command::List {
        query: query.to_owned(),
        format,
        order,
    })
}

fn list_json(query: &str) -> Result<Command, UsageError> {
    list_as(query, ListFormat::Json)
}

fn inspect_for(query: &str, json: bool) -> Result<Command, UsageError> {
    Ok(Command::Inspect {
        query: query.to_owned(),
        json,
    })
}

fn doctor_for(json: bool) -> Result<Command, UsageError> {
    Ok(Command::Doctor { json })
}

fn unexpected(command: &'static str, word: &str) -> Result<Command, UsageError> {
    Err(UsageError::Unexpected {
        command,
        word: word.to_owned(),
    })
}

fn help_for(topic: Option<&'static str>) -> Result<Command, UsageError> {
    Ok(Command::Help { topic })
}

fn unknown_option(option: &str) -> Result<Command, UsageError> {
    unknown_option_of(None, option)
}

fn unknown_option_of(command: Option<&'static str>, option: &str) -> Result<Command, UsageError> {
    Err(UsageError::Option {
        option: option.to_owned(),
        command,
    })
}

fn unknown_command(word: &str) -> Result<Command, UsageError> {
    Err(UsageError::Command(word.to_owned()))
}

#[test_case(&[] => pick_for(""); "no arguments open the picker")]
#[test_case(&["new", "consul"] => pick_for("new consul"); "words join into one query")]
#[test_case(&["pick"] => pick_for(""); "pick by name")]
#[test_case(&["pick", "list"] => pick_for("list"); "pick makes a command word a query")]
#[test_case(&["--", "list"] => pick_for("list"); "after -- a command word is a query")]
#[test_case(&["--", "-h"] => pick_for("-h"); "after -- an option is query text")]
#[test_case(&["a", "--", "-h"] => pick_for("a -h"); "words before and after --")]
#[test_case(&["--", "--", "-l"] => pick_for("-- -l"); "a second -- is query text")]
#[test_case(&["--"] => pick_for(""); "a bare --")]
#[test_case(&["\u{1b}]0;x\u{7}", "zz"] => pick_for(" ]0;x  zz"); "control characters in argv become spaces")]
#[test_case(&["-"] => pick_for("-"); "a lone dash is query text")]
#[test_case(&["db", "list"] => pick_for("db list"); "a command word later on is a query")]
#[test_case(&["lst"] => pick_for("lst"); "a misspelt command is a query")]
#[test_case(&["inspect", "stg-consul1"] => inspect_for("stg-consul1", false); "inspect a host")]
#[test_case(&["inspect", "new", "consul"] => inspect_for("new consul", false); "inspect takes the whole query")]
#[test_case(&["inspect", "--", "-x"] => inspect_for("-x", false); "inspect a dashed query")]
#[test_case(&["inspect", "x", "--json"] => inspect_for("x", true); "inspect as json")]
#[test_case(&["--json", "inspect", "x"] => inspect_for("x", true); "json before the command")]
#[test_case(&["inspect"] => Err(UsageError::MissingQuery("inspect")); "inspect needs a query")]
#[test_case(&["inspekt", "x"] => pick_for("inspekt x"); "a misspelt command is a query")]
#[test_case(&["pick", "inspect"] => pick_for("inspect"); "pick makes inspect a query")]
#[test_case(&["doctor"] => doctor_for(false); "doctor")]
#[test_case(&["doctor", "--json"] => doctor_for(true); "doctor as json")]
#[test_case(&["--json", "doctor"] => doctor_for(true); "json before the command")]
#[test_case(&["doctor", "-l"] => doctor_for(false); "doctor ignores --list like inspect does")]
#[test_case(&["doctor", "extra"] => unexpected("doctor", "extra"); "doctor takes no arguments")]
#[test_case(&["doctor", "a", "b"] => unexpected("doctor", "a"); "the first extra word is named")]
#[test_case(&["doctor", "--", "extra"] => unexpected("doctor", "extra"); "doctor takes no query after -- either")]
#[test_case(&["doctor", "--bogus"] => unknown_option_of(Some("doctor"), "--bogus"); "doctor remembers itself in an unknown option")]
#[test_case(&["pick", "doctor"] => pick_for("doctor"); "pick makes doctor a query")]
#[test_case(&["--", "doctor"] => pick_for("doctor"); "after -- doctor is a query")]
#[test_case(&["db", "doctor"] => pick_for("db doctor"); "a doctor later on is a query")]
#[test_case(&["doctr"] => pick_for("doctr"); "a misspelt doctor is a query")]
#[test_case(&["list", "--json"] => list_json(""); "list as json")]
#[test_case(&["--json", "ls", "new"] => list_json("new"); "ls as json")]
#[test_case(&["list", "--list", "--json"] => list_json(""); "json beats --list on list")]
#[test_case(&["ls", "--json", "-l"] => list_json(""); "json beats -l whichever comes first")]
#[test_case(&["list"] => list_as("", ListFormat::Auto); "list")]
#[test_case(&["ls", "new", "consul"] => list_as("new consul", ListFormat::Auto); "ls with a query")]
#[test_case(&["list", "--", "-x"] => list_as("-x", ListFormat::Auto); "list with a dashed query")]
#[test_case(&["db", "--list"] => list_as("db", ListFormat::Tsv); "long list after a word")]
#[test_case(&["-l", "db"] => list_as("db", ListFormat::Tsv); "short list with a query")]
#[test_case(&["-l"] => list_as("", ListFormat::Tsv); "list with no query")]
#[test_case(&["--list", "--", "-x", "y"] => list_as("-x y", ListFormat::Tsv); "list with a dashed query after --")]
#[test_case(&["ls", "-l"] => list_as("", ListFormat::Tsv); "ls with -l is tab-separated")]
#[test_case(&["pick", "-l", "db"] => list_as("db", ListFormat::Tsv); "pick with -l lists")]
#[test_case(&["ls", "--recent"] => list_in("", ListFormat::Auto, Order::Recent); "ls recent")]
#[test_case(&["list", "db", "--recent"] => list_in("db", ListFormat::Auto, Order::Recent); "list recent after a query")]
#[test_case(&["--recent", "ls", "db"] => list_in("db", ListFormat::Auto, Order::Recent); "recent before the command")]
#[test_case(&["ls", "--recent", "--json"] => list_in("", ListFormat::Json, Order::Recent); "recent as json")]
#[test_case(&["ls", "--recent", "-l"] => list_in("", ListFormat::Tsv, Order::Recent); "recent as tab-separated rows")]
#[test_case(&["ls", "--", "--recent"] => list_as("--recent", ListFormat::Auto); "recent after -- is query text")]
#[test_case(&["--recent"] => unknown_option("--recent"); "recent is not a pick option")]
#[test_case(&["-l", "--recent"] => unknown_option("--recent"); "-l without ls keeps recent unknown")]
#[test_case(&["inspect", "db", "--recent"] => unknown_option_of(Some("inspect"), "--recent"); "inspect does not take recent")]
#[test_case(&["-h"] => help_for(None); "short help")]
#[test_case(&["--help"] => help_for(None); "long help")]
#[test_case(&["db", "-h"] => help_for(None); "help after a word")]
#[test_case(&["ls", "--help"] => help_for(Some("list")); "help for ls")]
#[test_case(&["list", "-h"] => help_for(Some("list")); "help for list")]
#[test_case(&["pick", "--help"] => help_for(Some("pick")); "help for pick")]
#[test_case(&["--help", "ls"] => help_for(Some("list")); "help before the command")]
#[test_case(&["help"] => help_for(None); "the help command")]
#[test_case(&["help", "ls"] => help_for(Some("list")); "help ls")]
#[test_case(&["help", "doctor"] => help_for(Some("doctor")); "help doctor")]
#[test_case(&["doctor", "--help"] => help_for(Some("doctor")); "help for doctor")]
#[test_case(&["doctor", "extra", "-h"] => help_for(Some("doctor")); "help beats an extra argument")]
#[test_case(&["help", "list"] => help_for(Some("list")); "help list")]
#[test_case(&["help", "--help"] => help_for(Some("help")); "help for help")]
#[test_case(&["help", "list", "extra"] => unexpected("help", "extra"); "help takes one command")]
#[test_case(&["help", "lst"] => unknown_command("lst"); "help for an unknown command")]
#[test_case(&["--bogus", "-h"] => help_for(None); "help beats an earlier unknown option")]
#[test_case(&["ls", "--bogus", "--help"] => help_for(Some("list")); "help beats an unknown option")]
#[test_case(&["-h", "--bogus"] => help_for(None); "help first")]
#[test_case(&["--bogus"] => unknown_option("--bogus"); "an unknown long option")]
#[test_case(&["-lh"] => unknown_option("-lh"); "clustered short options are unknown")]
#[test_case(&["-l", "-x"] => unknown_option("-x"); "an unknown option after -l")]
#[test_case(&["--bogus", "-x"] => unknown_option("--bogus"); "the first unknown option is named")]
#[test_case(&["--json"] => Err(UsageError::JsonWithoutPrint); "json alone is pick's, and needs --print")]
#[test_case(&["pick", "--json"] => Err(UsageError::JsonWithoutPrint); "pick json without print")]
#[test_case(&["--print"] => pick_then("", Landing::Print); "print without the pick word")]
#[test_case(&["pick", "--print", "db"] => pick_then("db", Landing::Print); "print after pick")]
#[test_case(&["db", "--print"] => pick_then("db", Landing::Print); "print after a query word")]
#[test_case(&["--print", "--json"] => pick_then("", Landing::PrintJson); "print as json")]
#[test_case(&["--json", "--non-interactive", "--print", "--", "x"] => pick_then("x", Landing::PrintJson); "the order does not matter")]
#[test_case(&["--print", "--", "--json"] => pick_then("--json", Landing::Print); "after -- json is query text")]
#[test_case(&["ls", "--print"] => unknown_option_of(Some("list"), "--print"); "print on ls")]
#[test_case(&["inspect", "x", "--print"] => unknown_option_of(Some("inspect"), "--print"); "print on inspect")]
#[test_case(&["doctor", "--print"] => unknown_option_of(Some("doctor"), "--print"); "print on doctor")]
#[test_case(&["-l", "--print"] => unknown_option("--print"); "-l lists, and list does not print")]
#[test_case(&["-l", "--json"] => unknown_option("--json"); "-l without list keeps json unknown")]
#[test_case(&["pick", "-l", "--print"] => unknown_option_of(Some("list"), "--print"); "pick -l lists, and list does not print")]
#[test_case(&["help", "--json"] => unknown_option_of(Some("help"), "--json"); "help has no json")]
#[test_case(&["pick", "--bogus"] => unknown_option_of(Some("pick"), "--bogus"); "the command is remembered")]
#[test_case(&["--version"] => Ok(Command::Version); "long version")]
#[test_case(&["-V"] => Ok(Command::Version); "short version")]
#[test_case(&["-v"] => Ok(Command::Version); "hidden lowercase version")]
#[test_case(&["db", "-V"] => Ok(Command::Version); "version after a query word")]
#[test_case(&["ls", "-V"] => Ok(Command::Version); "version after ls")]
#[test_case(&["pick", "--version"] => Ok(Command::Version); "version after pick")]
#[test_case(&["doctor", "-V"] => Ok(Command::Version); "version after doctor")]
#[test_case(&["inspect", "-V"] => Ok(Command::Version); "version after inspect without a query")]
#[test_case(&["doctor", "extra", "-V"] => Ok(Command::Version); "version beats an extra argument")]
#[test_case(&["--version", "--jsn"] => Ok(Command::Version); "version beats an unknown option")]
#[test_case(&["--no-color", "db"] => pick_for("db"); "no-color is a flag, not a word")]
#[test_case(&["--non-interactive", "db"] => pick_for("db"); "non-interactive is a flag, not a word")]
fn argv_selects_a_command(args: &[&str]) -> Result<Command, UsageError> {
    command(args)
}

#[test_case(&[] => None; "no command word")]
#[test_case(&["db"] => None; "a query word")]
#[test_case(&["list"] => Some("list".to_owned()); "list as typed")]
#[test_case(&["ls", "x"] => Some("ls".to_owned()); "ls as typed")]
#[test_case(&["inspect", "x"] => Some("inspect".to_owned()); "inspect as typed")]
#[test_case(&["doctor"] => Some("doctor".to_owned()); "doctor as typed")]
#[test_case(&["x", "--", "list"] => None; "after the double dash")]
fn the_command_word_is_kept_as_typed(args: &[&str]) -> Option<String> {
    parse(argv(args)).typed
}

#[test]
fn global_flags_are_read_wherever_they_stand() {
    let global = |args: &[&str]| parse(argv(args)).global;
    assert!(global(&["--non-interactive"]).non_interactive);
    assert!(global(&["ls", "--non-interactive"]).non_interactive);
    assert!(!global(&["--", "--non-interactive"]).non_interactive);
    assert!(!global(&["db"]).non_interactive);
    assert!(global(&["db", "--no-color"]).no_color);
}

#[test_case(&["--no-color"], true; "alone")]
#[test_case(&["ls", "--no-color"], true; "after a command")]
#[test_case(&["--bogus", "--no-color"], true; "beside an unknown option")]
#[test_case(&["--no-color", "--bogus"], true; "before an unknown option")]
#[test_case(&["inspect", "--no-color"], true; "beside a missing query")]
#[test_case(&["--", "--no-color"], false; "after -- it is query text")]
#[test_case(&["--bogus", "--", "--no-color"], false; "after -- on a failed parse")]
#[test_case(&["--no-colour"], false; "only the exact spelling")]
#[test_case(&["db"], false; "absent")]
fn no_color_is_read_whether_or_not_the_command_line_parses(args: &[&str], want: bool) {
    assert_eq!(parse(argv(args)).global.no_color, want, "{args:?}");
}

#[test_case(&["inspect", "x", "--json"], true; "after a command")]
#[test_case(&["--json", "inspect", "x"], true; "before a command")]
#[test_case(&["pick", "--json"], true; "on a command that has no json")]
#[test_case(&["help", "nosuch", "--json"], true; "on a failed help")]
#[test_case(&["--json"], true; "alone")]
#[test_case(&["--bogus", "--json"], true; "beside an unknown option")]
#[test_case(&["--jsn", "ls"], false; "a misspelling was not json")]
#[test_case(&["ls", "--", "--json"], false; "after -- it is query text")]
#[test_case(&["ls"], false; "absent")]
fn json_is_read_whether_or_not_the_command_accepts_it(args: &[&str], want: bool) {
    assert_eq!(parse(argv(args)).global.json, want, "{args:?}");
}

#[test]
fn the_table_has_no_two_commands_with_the_same_name() {
    let mut words: Vec<&str> = COMMANDS
        .iter()
        .flat_map(|spec| spec.aliases.iter().copied().chain([spec.name]))
        .collect();
    let count = words.len();
    words.sort_unstable();
    words.dedup();
    assert_eq!(words.len(), count);
    assert_eq!(COMMANDS.iter().filter(|spec| spec.default).count(), 1);
    assert_eq!(spec::command("ls").map(|spec| spec.name), Some("list"));
    assert!(spec::command("lst").is_none());
}

#[test_case(Error::Usage(UsageError::Command("x".to_owned())), 2; "unknown command")]
#[test_case(Error::Usage(UsageError::Option { option: "--x".to_owned(), command: None }), 2; "usage")]
#[test_case(no_match("x"), 1; "no match")]
#[test_case(Error::Usage(UsageError::MissingQuery("inspect")), 2; "missing query")]
#[test_case(Error::Usage(UsageError::Unexpected { command: "doctor", word: "x".to_owned() }), 2; "unexpected argument")]
#[test_case(Error::Doctor(doctor::Error::Write(io::Error::other("x"))), 2; "doctor write")]
#[test_case(Error::Inspect(inspect::Error::Several { count: 2, query: "x".to_owned(), names: vec![], warnings: vec![] }), 2; "inspect several")]
#[test_case(Error::Inspect(inspect::Error::Resolve(keyway_core::ResolveError::Timeout)), 2; "ssh -G failed")]
#[test_case(Error::Inspect(inspect::Error::Write(io::Error::other("x"))), 2; "inspect write")]
#[test_case(Error::Pick(several(4, Refusal::NoTerminal)), 2; "several matches")]
#[test_case(Error::Pick(several(4, Refusal::DumbTerminal)), 2; "several matches on a dumb terminal")]
#[test_case(Error::Pick(pick::Error::Loose { query: "db-stg".to_owned(), nearest: "db-prod".to_owned() }), 1; "loose match")]
#[test_case(Error::Stdout(io::Error::other("x")), 2; "stdout")]
#[test_case(Error::NoHome, 2; "no home")]
#[test_case(no_hosts(), 2; "no hosts")]
#[test_case(Error::List(list::Error::Write(io::Error::other("x"))), 2; "list write")]
#[test_case(Error::Pick(pick::Error::Previews(io::Error::other("x"))), 2; "previews")]
#[test_case(Error::Pick(pick::Error::Terminal(io::Error::other("x"))), 2; "terminal")]
#[test_case(Error::Pick(pick::Error::Exec(io::Error::other("x"))), 127; "exec failed")]
#[test_case(Error::Pick(pick::Error::Write(io::Error::other("x"))), 2; "print write")]
#[test_case(Error::Usage(UsageError::JsonWithoutPrint), 2; "json without print")]
fn errors_map_to_the_documented_exit_codes(error: Error, code: u8) {
    assert_eq!(error.exit_code(), code);
}

fn usage() -> Error {
    Error::Usage(UsageError::MissingQuery("inspect"))
}

fn inspect_several() -> Error {
    Error::Inspect(inspect::Error::Several {
        count: 2,
        query: "x".to_owned(),
        names: vec![],
        warnings: vec![],
    })
}

fn io_error() -> io::Error {
    io::Error::other("x")
}

#[test_case(usage(), "usage", "action_required"; "usage")]
#[test_case(no_match("x"), "no_match", "action_required"; "no match")]
#[test_case(Error::Pick(several(4, Refusal::NoTerminal)), "several_matches", "action_required"; "pick several")]
#[test_case(Error::Pick(pick::Error::Loose { query: "db-stg".to_owned(), nearest: "db-prod".to_owned() }), "no_match", "action_required"; "loose match")]
#[test_case(inspect_several(), "several_matches", "action_required"; "inspect several")]
#[test_case(no_hosts(), "no_hosts", "error"; "no hosts")]
#[test_case(Error::NoHome, "config_error", "error"; "no home")]
#[test_case(Error::Load(keyway_core::load(std::path::Path::new("/nonexistent-home")).unwrap_err()), "config_error", "error"; "load")]
#[test_case(Error::Inspect(inspect::Error::Resolve(keyway_core::ResolveError::Ssh { code: Some(255), stderr: String::new() })), "ssh_failed", "error"; "ssh -G failed")]
#[test_case(Error::Inspect(inspect::Error::Resolve(keyway_core::ResolveError::Timeout)), "timeout", "error"; "ssh -G timed out")]
#[test_case(Error::Pick(pick::Error::Exec(io_error())), "ssh_failed", "error"; "exec failed")]
#[test_case(Error::Pick(pick::Error::Previews(io_error())), "ssh_failed", "error"; "previews")]
#[test_case(Error::Stdout(io_error()), "write_failed", "error"; "stdout")]
#[test_case(Error::List(list::Error::Write(io_error())), "write_failed", "error"; "list write")]
#[test_case(Error::Inspect(inspect::Error::Write(io_error())), "write_failed", "error"; "inspect write")]
#[test_case(Error::Doctor(doctor::Error::Write(io_error())), "write_failed", "error"; "doctor write")]
#[test_case(Error::Pick(pick::Error::Terminal(io_error())), "write_failed", "error"; "terminal")]
#[test_case(Error::Pick(pick::Error::Write(io_error())), "write_failed", "error"; "print write")]
#[test_case(Error::Usage(UsageError::JsonWithoutPrint), "usage", "action_required"; "json without print")]
fn an_error_has_a_stable_reason_and_a_status_that_follows_from_it(
    error: Error,
    reason: &str,
    status: &str,
) {
    let document: serde_json::Value = serde_json::from_str(&error.document().unwrap()).unwrap();
    assert_eq!(document["reason"], reason);
    assert_eq!(document["status"], status);
    assert_eq!(document["message"], error.to_string());
}

#[test]
fn the_candidates_are_in_the_document_only_for_several_matches() {
    let several = Error::Inspect(inspect::Error::Several {
        count: 2,
        query: "x".to_owned(),
        names: vec!["a".to_owned(), "b".to_owned()],
        warnings: vec![],
    });
    let document: serde_json::Value = serde_json::from_str(&several.document().unwrap()).unwrap();
    assert_eq!(document["candidates"], serde_json::json!(["a", "b"]));
    let pick = Error::Pick(pick::Error::Several {
        count: 1,
        query: "x".to_owned(),
        pasted: None,
        names: vec!["c".to_owned()],
        refusal: Refusal::NoTerminal,
    });
    let document: serde_json::Value = serde_json::from_str(&pick.document().unwrap()).unwrap();
    assert_eq!(document["candidates"], serde_json::json!(["c"]));
    let document: serde_json::Value =
        serde_json::from_str(&no_match("x").document().unwrap()).unwrap();
    assert!(document.get("candidates").is_none());
}

#[test]
fn the_document_is_one_line_with_the_fix_and_warnings_only_when_there_are_some() {
    let bare = no_hosts().document().unwrap();
    assert!(!bare.contains('\n'));
    let bare: serde_json::Value = serde_json::from_str(&bare).unwrap();
    assert!(bare.get("warnings").is_none());
    assert!(no_match("x").fix().is_some());
    let none: serde_json::Value =
        serde_json::from_str(&Error::Stdout(io_error()).document().unwrap()).unwrap();
    assert!(none.get("fix").is_none());

    let error = Error::NoMatch {
        query: "x".to_owned(),
        did_you_mean: None,
        near: Vec::new(),
        warnings: vec![keyway_core::Warning::Cycle {
            path: "/h/a.conf".into(),
        }],
    };
    let document: serde_json::Value = serde_json::from_str(&error.document().unwrap()).unwrap();
    assert_eq!(
        document["warnings"],
        serde_json::json!([{
            "kind": "cycle",
            "path": "/h/a.conf",
            "message": "/h/a.conf: skipped, include cycle",
        }])
    );
}

#[test]
fn exit_codes_are_the_documented_ones() {
    assert_eq!(Exit::Success.code(), 0);
    assert_eq!(Exit::NoMatch.code(), 1);
    assert_eq!(Exit::Error.code(), 2);
    assert_eq!(Exit::ExecFailed.code(), 127);
    assert_eq!(Exit::Cancelled.code(), 130);
    let root = help::render(None, 80, PLAIN);
    for code in ["0 ", "1 ", "2 ", "127 ", "130 "] {
        assert!(
            root.lines().any(|line| line.trim_start().starts_with(code)),
            "the root help lacks exit code {code}"
        );
    }
}

fn json_name(value: impl serde::Serialize) -> String {
    serde_json::to_value(value)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

/// The cells of each row of the markdown table whose header row starts with `header`.
fn table_rows<'a>(docs: &'a str, header: &str) -> Vec<Vec<&'a str>> {
    docs.lines()
        .skip_while(|line| !line.starts_with(header))
        .skip(2)
        .take_while(|line| line.starts_with('|'))
        .map(|row| {
            row.trim_matches('|')
                .split('|')
                .map(|cell| cell.trim().trim_matches('`'))
                .collect()
        })
        .collect()
}

#[test]
fn every_reason_is_in_all() {
    for reason in Reason::ALL {
        match reason {
            Reason::Usage
            | Reason::NoMatch
            | Reason::SeveralMatches
            | Reason::NoHosts
            | Reason::ConfigError
            | Reason::SshFailed
            | Reason::Timeout
            | Reason::WriteFailed => {}
        }
    }
    let names: std::collections::BTreeSet<String> = Reason::ALL.iter().map(json_name).collect();
    assert_eq!(names.len(), Reason::ALL.len());
}

#[test]
fn the_docs_reason_table_is_the_reason_enum() {
    let docs = include_str!("../../../../docs/scripting.md");
    let documented: Vec<(String, String)> = table_rows(docs, "| `reason`")
        .iter()
        .map(|row| (row[0].to_owned(), row[1].to_owned()))
        .collect();
    let coded: Vec<(String, String)> = Reason::ALL
        .iter()
        .map(|reason| (json_name(reason), json_name(reason.status())))
        .collect();
    assert_eq!(documented, coded, "the reason table in docs/scripting.md");
}

#[test]
fn the_docs_name_every_environment_variable() {
    let docs = include_str!("../../../../docs/scripting.md");
    for (name, _) in spec::ENVIRONMENT {
        assert!(
            docs.contains(&format!("`{name}")),
            "docs/scripting.md does not mention `{name}`"
        );
    }
}

/// The `SCREAMING_CASE` string literals passed to an environment lookup in `crates/*/src`.
/// Every lookup is a `var` or `var_os` call, or `set`, `ColorConfig`'s wrapper around `var`.
fn environment_reads() -> std::collections::BTreeMap<String, String> {
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    let mut dirs: Vec<std::path::PathBuf> = std::fs::read_dir(&crates)
        .unwrap()
        .map(|entry| entry.unwrap().path().join("src"))
        .collect();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    let mut reads = std::collections::BTreeMap::new();
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        for lookup in ["var(", "var_os(", "set("] {
            for (at, _) in text.match_indices(lookup) {
                let ident = text[..at].chars().next_back();
                if ident.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let Some(rest) = text[at + lookup.len()..].trim_start().strip_prefix('"') else {
                    continue;
                };
                let Some(name) = rest.split('"').next() else {
                    continue;
                };
                let env_like = !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
                if env_like {
                    let file = path.strip_prefix(&crates).unwrap_or(&path);
                    reads
                        .entry(name.to_owned())
                        .or_insert_with(|| file.display().to_string());
                }
            }
        }
    }
    reads
}

/// Read by keyway but not about keyway, so `--help` leaves them out.
const ENVIRONMENT_NOT_IN_HELP: &[Row] = &[("PATH", "where ssh is found, as for any program")];

#[test]
fn every_environment_variable_keyway_reads_is_in_the_help() {
    let reads = environment_reads();
    for name in ["TERM", "NO_COLOR", "XDG_STATE_HOME"] {
        assert!(
            reads.contains_key(name),
            "the scan missed {name}: {reads:?}"
        );
    }
    let known: Vec<&str> = spec::ENVIRONMENT
        .iter()
        .chain(ENVIRONMENT_NOT_IN_HELP)
        .map(|(name, _)| *name)
        .collect();
    for (name, file) in &reads {
        assert!(
            known.contains(&name.as_str()),
            "{file} reads {name}, which spec::ENVIRONMENT does not list; add a row so --help \
             and docs/scripting.md name it"
        );
    }
}

/// Every way to spell an option that help shows: `--long`, then `-s` when it has one.
fn visible_spellings() -> Vec<String> {
    GLOBAL
        .iter()
        .chain(COMMANDS.iter().flat_map(|spec| spec.options))
        .filter(|option| !option.hidden)
        .flat_map(|option| {
            std::iter::once(format!("--{}", option.long))
                .chain(option.short.map(|short| format!("-{short}")))
        })
        .collect()
}

#[test]
fn the_docs_options_table_is_the_visible_options() {
    let docs = include_str!("../../../../docs/commands.md");
    let spellings = visible_spellings();
    let mut documented = Vec::new();
    for row in table_rows(docs, "| Option") {
        for spelling in row[0].split(',').map(|cell| cell.trim().trim_matches('`')) {
            assert!(
                spellings.iter().any(|known| known == spelling),
                "the options table in docs/commands.md has a row for {spelling}, which spec.rs \
                 does not have: {}",
                row.join(" | ")
            );
            documented.push(spelling);
        }
    }
    for spelling in &spellings {
        assert!(
            documented.contains(&spelling.as_str()),
            "the options table in docs/commands.md lacks {spelling}"
        );
    }
}

/// The indented lines under the `$ ...` line of a shell example.
fn example_output(docs: &str, command: &str) -> String {
    docs.lines()
        .skip_while(|line| line.trim() != format!("$ {command}"))
        .skip(1)
        .map_while(|line| line.strip_prefix("    "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn sorted_keys(value: &serde_json::Value) -> Vec<&str> {
    let mut keys: Vec<&str> = value
        .as_object()
        .map(|object| object.keys().map(String::as_str).collect())
        .unwrap_or_default();
    keys.sort_unstable();
    keys
}

#[test]
fn the_ls_example_in_the_docs_has_the_documented_keys() {
    let docs = include_str!("../../../../docs/scripting.md");
    let text = example_output(docs, "keyway ls consul --json");
    let document: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        sorted_keys(&document),
        ["hosts", "query", "total", "warnings"],
        "the ls --json example in docs/scripting.md"
    );
    let hosts = document["hosts"].as_array().unwrap();
    assert!(!hosts.is_empty());
    for host in hosts {
        assert_eq!(sorted_keys(host), ["env", "host", "names", "what"]);
    }
}

#[test]
fn the_error_example_in_the_docs_has_a_real_reason() {
    let docs = include_str!("../../../../docs/scripting.md");
    let text = example_output(docs, "keyway inspect zzz --json");
    let document: serde_json::Value = serde_json::from_str(&text).unwrap();
    let keys = sorted_keys(&document);
    for key in ["message", "reason", "status"] {
        assert!(keys.contains(&key), "the error example lacks {key}");
    }
    let allowed = [
        "candidates",
        "fix",
        "message",
        "reason",
        "status",
        "warnings",
    ];
    assert!(
        keys.iter().all(|key| allowed.contains(key)),
        "the error example in docs/scripting.md has {keys:?}"
    );
    let reasons: Vec<String> = Reason::ALL.iter().map(json_name).collect();
    assert!(reasons.contains(&document["reason"].as_str().unwrap().to_owned()));
}

#[test]
fn the_docs_command_table_and_words_are_the_commands() {
    let docs = include_str!("../../../../docs/commands.md");
    let sentence: String = docs
        .lines()
        .skip_while(|line| !line.contains("are command words when they come first"))
        .take_while(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    for (word, _) in spec::command_words() {
        assert!(
            sentence.contains(&format!("`{word}`")),
            "the command-words sentence in docs/commands.md lacks `{word}`"
        );
    }
    for row in table_rows(docs, "| Command") {
        for word in row[0]
            .split(',')
            .filter_map(|cell| cell.trim().trim_matches('`').split_whitespace().next())
        {
            assert!(
                spec::command(word).is_some(),
                "the command table in docs/commands.md has a row for `{word}`, which spec.rs \
                 does not have: {}",
                row.join(" | ")
            );
        }
    }
    for spec in COMMANDS {
        let row = docs.lines().any(|line| {
            line.starts_with('|')
                && line
                    .split('|')
                    .nth(1)
                    .is_some_and(|cell| cell.contains(&format!("`{}", spec.name)))
        });
        assert!(
            row,
            "the command table in docs/commands.md lacks {}",
            spec.name
        );
    }
}

#[test]
fn the_docs_exit_table_has_the_codes_of_the_help_and_names_a_failed_doctor_check() {
    let docs = include_str!("../../../../docs/scripting.md");
    let table: Vec<&str> = docs
        .lines()
        .skip_while(|line| !line.starts_with("| Status"))
        .skip(2)
        .take_while(|line| line.starts_with('|'))
        .collect();
    let codes: Vec<&str> = table
        .iter()
        .filter_map(|row| row.split('|').nth(1))
        .map(str::trim)
        .filter(|cell| !cell.is_empty() && cell.chars().all(|c| c.is_ascii_digit()))
        .collect();
    let want: Vec<&str> = EXIT_STATUS.iter().map(|(code, _)| *code).collect();
    assert_eq!(codes, want, "the exit table in docs/scripting.md");
    assert!(table.join("\n").contains("a failed `doctor` check"));
    assert!(root_help().contains("a failed doctor check"));
}

fn for_coding_agents() -> &'static str {
    let readme = include_str!("../../../../README.md");
    let section = readme
        .split("\n## ")
        .find(|section| section.starts_with("For coding agents"));
    section.unwrap_or_else(|| panic!("README.md has no section for coding agents"))
}

fn code_spans(text: &str) -> impl Iterator<Item = &str> {
    text.split('`').skip(1).step_by(2)
}

/// Asserts that a `keyway ...` line names a real command and only options that command takes,
/// and says whether it named a command. With no command word the line is `pick`.
fn names_a_real_command(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    let Some((&"keyway", rest)) = words.split_first() else {
        if let Some(flag) = words.first().filter(|word| word.starts_with("--")) {
            assert!(
                spec::option(flag).is_some() || spec::command_option(flag).is_some(),
                "`{line}` is not an option in the table"
            );
        }
        return false;
    };
    let word = rest.first().filter(|word| !word.starts_with(['-', '<']));
    let spec = match word {
        Some(word) => {
            let spec = spec::command(word);
            assert!(spec.is_some(), "`{line}`: keyway has no command {word}");
            spec
        }
        None => spec::command("pick"),
    };
    let options = rest.iter().take_while(|word| **word != "--");
    for flag in options.filter(|word| word.starts_with("--")) {
        let own = spec.is_some_and(|spec| spec.options.iter().any(|o| o.matches(flag)));
        assert!(
            own || spec::option(flag).is_some(),
            "`{line}`: {} has no option {flag}",
            word.unwrap_or(&"pick")
        );
    }
    word.is_some()
}

/// Checks every `keyway ...` in backticks, and every fenced line that runs `keyway`, and counts
/// those that name a command.
fn spans_name_real_commands_and_flags(text: &str) -> usize {
    let mut prose = String::new();
    let mut fenced = Vec::new();
    let mut in_fence = false;
    for line in text.lines() {
        if line.starts_with("```") {
            in_fence = !in_fence;
        } else if in_fence {
            fenced.push(line);
        } else {
            prose.push_str(line);
            prose.push('\n');
        }
    }
    let commands = fenced
        .into_iter()
        .filter(|line| line.starts_with("keyway "))
        .map(|line| line.split_once(" #").map_or(line, |(command, _)| command))
        .map(|line| line.split_once(" |").map_or(line, |(command, _)| command));
    code_spans(&prose)
        .chain(commands)
        .filter(|line| names_a_real_command(line))
        .count()
}

#[test]
fn the_readme_for_agents_names_only_commands_and_flags_the_table_has() {
    let named = spans_name_real_commands_and_flags(for_coding_agents());
    assert!(named >= 3, "the section names the three read-only commands");
}

#[test]
fn the_readme_for_agents_lists_the_exit_codes_of_the_table() {
    let section = for_coding_agents();
    let sentence = section
        .split("Exit codes:")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .unwrap_or_default();
    let codes: Vec<&str> = sentence
        .split_whitespace()
        .map(|word| word.trim_end_matches([',', '.']))
        .filter(|word| !word.is_empty() && word.chars().all(|c| c.is_ascii_digit()))
        .collect();
    let want: Vec<&str> = EXIT_STATUS.iter().map(|(code, _)| *code).collect();
    assert_eq!(codes, want, "the exit codes in README.md");
    assert!(sentence.contains("a failed `doctor` check"), "{sentence}");
}

const SKILL: &str = include_str!("../../../../skills/keyway/SKILL.md");

#[test]
fn the_skill_names_only_commands_and_flags_the_table_has() {
    let named = spans_name_real_commands_and_flags(SKILL);
    assert!(named >= 3, "the skill names the three read-only commands");
}

#[test]
fn the_skill_has_frontmatter_and_names_every_command() {
    assert!(SKILL.starts_with("---\nname: keyway\n"));
    assert!(SKILL.contains("\ndescription: "));
    for spec in COMMANDS.iter().filter(|spec| spec.name != "help") {
        let named = std::iter::once(spec.name)
            .chain(spec.aliases.iter().copied())
            .any(|word| {
                SKILL.contains(&format!("keyway {word}"))
                    || spec.default && SKILL.contains(&format!("`{word}`"))
            });
        assert!(named, "the skill does not name {}", spec.name);
    }
}

#[test]
fn the_skill_lists_every_reason_and_exit_code() {
    let documented: Vec<&str> = table_rows(SKILL, "| `reason`")
        .iter()
        .map(|row| row[0])
        .collect();
    let coded: Vec<String> = Reason::ALL.iter().map(json_name).collect();
    assert_eq!(documented, coded, "the reason table in the skill");
    let table = table_rows(SKILL, "| Code");
    let codes: Vec<&str> = table.iter().map(|row| row[0]).collect();
    let want: Vec<&str> = EXIT_STATUS.iter().map(|(code, _)| *code).collect();
    assert_eq!(codes, want, "the exit table in the skill");
    let error = table.iter().find(|row| row[0] == "2");
    assert!(error.is_some_and(|row| row[1].contains("a failed `doctor` check")));
}

/// The sorted code spans after `lead` in the sentence of the skill's `- \`{command}\`:` bullet
/// that starts with `lead`.
fn skill_keys(command: &str, lead: &str) -> Vec<String> {
    let start = format!("- `{command}`:");
    let mut lines = SKILL.lines().skip_while(|line| !line.starts_with(&start));
    let first = lines.next().unwrap_or_default();
    let bullet = std::iter::once(first)
        .chain(lines.map_while(|line| line.strip_prefix("  ")))
        .collect::<Vec<_>>()
        .join(" ");
    let sentence = bullet
        .split(". ")
        .find_map(|sentence| sentence.trim().strip_prefix(lead))
        .unwrap_or_else(|| panic!("the skill's {command} bullet has no sentence {lead:?}"));
    let mut keys: Vec<String> = code_spans(sentence).map(str::to_owned).collect();
    keys.sort_unstable();
    keys
}

fn owned(keys: &[&str]) -> Vec<String> {
    let mut keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
    keys.sort_unstable();
    keys
}

#[test]
fn the_skill_lists_the_keys_of_each_json_document() {
    let docs = include_str!("../../../../docs/scripting.md");

    let ls: serde_json::Value =
        serde_json::from_str(&example_output(docs, "keyway ls consul --json")).unwrap();
    assert_eq!(skill_keys("ls", "- `ls`:"), owned(&sorted_keys(&ls)));
    let host = serde_json::to_value(crate::commands::HostView {
        host: "web",
        env: "",
        what: "",
        names: vec!["web"],
    })
    .unwrap();
    assert_eq!(
        skill_keys("ls", "Each entry of `hosts` has"),
        owned(&sorted_keys(&host))
    );

    let between = |open: &str, close: char| -> Vec<String> {
        let list = docs
            .split(open)
            .nth(1)
            .and_then(|rest| rest.split(close).next())
            .unwrap_or_default();
        let keys: Vec<&str> = list
            .split(',')
            .map(|key| key.trim().trim_matches('`'))
            .collect();
        owned(&keys)
    };
    assert_eq!(
        skill_keys("inspect", "- `inspect`:"),
        between("`inspect --json` is `{", '}')
    );
    assert_eq!(
        skill_keys("inspect", "`resolved` has ssh's own keys"),
        between("`resolved` has ssh's own keys (", ')')
    );

    let doctor: serde_json::Value =
        serde_json::from_str(&example_output(docs, "keyway doctor --json")).unwrap();
    assert_eq!(
        skill_keys("doctor", "- `doctor`:"),
        owned(&sorted_keys(&doctor))
    );
    assert_eq!(
        skill_keys("doctor", "`summary` counts"),
        owned(&sorted_keys(&doctor["summary"]))
    );
    let mut check: Vec<&str> = doctor["checks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(sorted_keys)
        .collect();
    check.sort_unstable();
    check.dedup();
    assert_eq!(
        skill_keys("doctor", "Each entry of `checks` has"),
        owned(&check)
    );

    let warning = serde_json::to_value(crate::commands::WarningView::of(
        &keyway_core::Warning::Cycle {
            path: "/home/me/.ssh/config.d/a".into(),
        },
    ))
    .unwrap();
    let listed = SKILL
        .split("A warning is `{")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .unwrap_or_default();
    let listed: Vec<&str> = listed
        .split(',')
        .map(|key| key.trim().trim_matches('"'))
        .collect();
    assert_eq!(
        owned(&listed),
        owned(&sorted_keys(&warning)),
        "the skill's warning keys"
    );
}

#[test]
fn the_troubleshooting_page_is_linked_and_quotes_every_check_by_its_real_name() {
    let page = include_str!("../../../../docs/troubleshooting.md");
    assert!(include_str!("../../../../README.md").contains("docs/troubleshooting.md"));
    assert!(include_str!("../../../../docs/README.md").contains("(troubleshooting.md)"));
    let mut quoted = Vec::new();
    for line in page.lines().filter(|line| line.starts_with('[')) {
        let (token, rest) = line.split_once("] ").unwrap_or_default();
        assert!(
            ["[ok", "[warn", "[fail"].contains(&token),
            "{line}: not a doctor status"
        );
        let name = rest.split(':').next().unwrap_or_default();
        assert!(
            keyway_core::Name::ALL
                .iter()
                .any(|check| check.as_str() == name),
            "{line}: {name} is not a check"
        );
        quoted.push(name);
    }
    for check in keyway_core::Name::ALL {
        assert!(
            quoted.contains(&check.as_str()),
            "no symptom on docs/troubleshooting.md quotes the {} check",
            check.as_str()
        );
    }
}

fn root_help() -> String {
    help::render(None, 100, PLAIN)
}

fn page(topic: &str, width: usize) -> String {
    help::render(spec::command(topic), width, PLAIN)
}

fn versionless(text: String) -> String {
    text.replace(
        concat!("keyway ", env!("CARGO_PKG_VERSION")),
        "keyway [version]",
    )
}

#[test]
fn the_root_help() {
    assert_snapshot!("help_root", versionless(help::render(None, 80, PLAIN)));
}

#[test_case("pick")]
#[test_case("list")]
#[test_case("inspect")]
#[test_case("doctor")]
#[test_case("help")]
fn each_commands_help(topic: &str) {
    assert_snapshot!(format!("help_{topic}"), page(topic, 80));
}

#[test_case(40)]
#[test_case(100)]
fn the_root_help_wraps_to_the_width(width: usize) {
    assert_snapshot!(
        format!("help_root_{width}"),
        versionless(help::render(None, width, PLAIN))
    );
}

#[test]
fn every_page_has_at_most_three_examples_and_no_prompt() {
    let pages = COMMANDS
        .iter()
        .map(|spec| spec.examples)
        .chain([spec::ROOT_EXAMPLES]);
    for examples in pages {
        assert!(examples.len() <= 3, "{} examples", examples.len());
        for example in examples {
            assert!(!example.command.starts_with('$'), "{}", example.command);
        }
    }
}

#[test]
fn help_for_ls_and_list_is_the_same_page() {
    assert_eq!(page("ls", 80), page("list", 80));
}

#[test]
fn help_leads_with_the_banner_that_version_prints() {
    let banner = format!("keyway {}\n\n", env!("CARGO_PKG_VERSION"));
    assert!(help::render(None, 80, PLAIN).starts_with(&banner));
}

#[test]
fn no_help_line_ends_in_a_space_at_any_width() {
    let topics = std::iter::once(None).chain(COMMANDS.iter().copied().map(Some));
    for topic in topics {
        for width in 0..=140 {
            let text = help::render(topic, width, PLAIN);
            for line in text.lines() {
                assert!(!line.ends_with(' '), "{width}: {line:?}");
            }
            assert!(text.ends_with('\n'));
            assert!(!text.ends_with("\n\n"), "{width}: one newline at the end");
        }
    }
}

#[test]
fn colour_paints_what_to_type_in_help_and_keeps_its_words() {
    let colors = ColorConfig::new(true, false, &|_| None);
    let cyan = |text: &str| format!("\x1b[36m{text}\x1b[39m");
    let topics = std::iter::once(None).chain(COMMANDS.iter().copied().map(Some));
    for topic in topics {
        for width in [MIN_WIDTH, 80, MAX_WIDTH] {
            let painted = help::render(topic, width, colors);
            assert_eq!(strip_escapes(&painted), help::render(topic, width, PLAIN));
        }
    }
    let root = help::render(None, 80, colors);
    assert!(
        root.contains(&format!("    {} | {}  List", cyan("ls"), cyan("list"))),
        "{root}"
    );
    assert!(root.contains(&format!("  {},  {}  ", cyan("-h"), cyan("--help"))));
    assert!(root.contains(&format!("       {}  ", cyan("--no-color"))));
    assert!(root.contains(&format!("    {}\n", cyan("keyway new consul"))));
}

#[test]
fn help_fits_a_100_column_terminal() {
    let topics = std::iter::once(None).chain(COMMANDS.iter().copied().map(Some));
    for topic in topics {
        for width in [80, MAX_WIDTH, 300] {
            for line in help::render(topic, width, PLAIN).lines() {
                assert!(line.chars().count() <= MAX_WIDTH, "{line}");
            }
        }
    }
}

#[test]
fn hidden_options_parse_but_stay_out_of_help() {
    let hidden: Vec<&str> = GLOBAL
        .iter()
        .filter(|option| option.hidden)
        .map(|option| option.long)
        .collect();
    assert_eq!(hidden, ["list"]);
    let topics = std::iter::once(None).chain(COMMANDS.iter().copied().map(Some));
    for topic in topics {
        let text = help::render(topic, 80, PLAIN);
        assert!(!text.contains("--list"), "{text}");
        assert_eq!(
            text.contains("--json"),
            topic.is_none_or(|spec| !spec.options.is_empty()),
            "the root page names --json once, in the line for scripts and agents"
        );
        assert!(!text.contains(" -v"), "{text}");
    }
}

/// An option with a row in `spec.rs` and no arm in `args.rs` is accepted and then ignored, so
/// each spelling must parse and must change what runs.
#[test]
fn every_option_in_the_table_parses_and_does_something() {
    let spellings = |option: &spec::OptionSpec| {
        let mut words = vec![format!("--{}", option.long)];
        words.extend(option.short.map(|short| format!("-{short}")));
        words.extend(option.aliases.iter().map(|alias| (*alias).to_owned()));
        words
    };
    for word in GLOBAL.iter().flat_map(spellings) {
        let with = parse(argv(&[word.as_str()]));
        assert!(
            !matches!(with.command, Err(UsageError::Option { .. })),
            "{word} is in spec.rs but does not parse: {with:?}"
        );
        assert_ne!(
            with,
            parse(argv(&[])),
            "{word} parses but changes nothing; give it an arm in args.rs"
        );
    }
    for spec in COMMANDS {
        let mut base = vec![spec.name];
        if spec.arguments.iter().any(|argument| argument.required) {
            base.push("consul");
        }
        for word in spec.options.iter().flat_map(spellings) {
            let args: Vec<&str> = base.iter().copied().chain([word.as_str()]).collect();
            let with = command(&args);
            assert!(
                !matches!(with, Err(UsageError::Option { .. })),
                "{args:?} is in spec.rs but does not parse: {with:?}"
            );
            assert_ne!(
                with,
                command(&base),
                "{args:?} parses but changes nothing; give it an arm in args.rs"
            );
        }
    }
}

fn strip_escapes(text: &str) -> String {
    let mut plain = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for end in chars.by_ref() {
                if end == 'm' {
                    break;
                }
            }
        } else {
            plain.push(c);
        }
    }
    plain
}

#[test]
fn colour_changes_the_styling_and_nothing_else() {
    let colors = ColorConfig::new(true, false, &|_| None);
    for topic in [None, spec::command("pick"), spec::command("list")] {
        let styled = help::render(topic, 80, colors);
        assert_eq!(strip_escapes(&styled), help::render(topic, 80, PLAIN));
        assert!(styled.contains("\x1b[1mExamples\x1b[22m:"));
        assert!(styled.contains("\x1b[36mkeyway"));
        assert!(styled.contains("\x1b[1mkeyway\x1b[22m"));
    }
    let root = help::render(None, 80, colors);
    assert!(root.contains("\x1b[1m(default)\x1b[22m"));
    let pick = help::render(spec::command("pick"), 80, colors);
    assert!(pick.contains("\x1b[1mkeyway\x1b[22m \x1b[1mpick\x1b[22m"));
}

#[test]
fn a_stream_without_colour_gets_no_escape_bytes() {
    let no_hue = ColorConfig::new(false, true, &|_| None);
    for topic in [None, spec::command("list")] {
        assert!(!help::render(topic, 80, no_hue).contains('\x1b'));
    }
}

fn no_match(query: &str) -> Error {
    Error::NoMatch {
        query: query.to_owned(),
        did_you_mean: None,
        near: Vec::new(),
        warnings: Vec::new(),
    }
}

fn no_hosts() -> Error {
    Error::NoHosts {
        warnings: Vec::new(),
    }
}

fn several(count: usize, refusal: Refusal) -> pick::Error {
    pick::Error::Several {
        count,
        query: "consul".to_owned(),
        pasted: None,
        names: Vec::new(),
        refusal,
    }
}

fn shown(error: &Error) -> String {
    keyway_ui::error_text(PLAIN, error, error.fix().as_deref(), error.docs())
}

fn loose(query: &str, nearest: &str) -> Error {
    Error::Pick(pick::Error::Loose {
        query: query.to_owned(),
        nearest: nearest.to_owned(),
    })
}

fn inspect_several_for(query: &str) -> Error {
    Error::Inspect(inspect::Error::Several {
        count: 2,
        query: query.to_owned(),
        names: vec!["a".to_owned(), "b".to_owned()],
        warnings: Vec::new(),
    })
}

#[test_case(loose("db-stg", "db-prod"), "connect with `keyway --non-interactive db-prod`, or list candidates with `keyway ls db-stg`."; "plain names read as typed")]
#[test_case(loose("we", "we$b"), "connect with `keyway --non-interactive 'we$b'`, or list candidates with `keyway ls we`."; "a host with a dollar")]
#[test_case(loose("dash", "-dash"), "connect with `keyway --non-interactive -- -dash`, or list candidates with `keyway ls dash`."; "a host that starts with a dash")]
#[test_case(loose("$(id)", "a;b"), "connect with `keyway --non-interactive 'a;b'`, or list candidates with `keyway ls '$(id)'`."; "shell syntax in both")]
#[test_case(loose("docto", "doctor"), "connect with `keyway --non-interactive pick doctor`, or list candidates with `keyway ls docto`."; "a host named like a command")]
#[test_case(loose("=w", "=web"), "connect with `keyway --non-interactive '=web'`, or list candidates with `keyway ls '=w'`."; "a leading equals sign")]
#[test_case(Error::Pick(several(4, Refusal::NoTerminal)), "narrow the query to one host, or list them with `keyway ls consul`."; "pick several")]
#[test_case(inspect_several_for("-x $y"), "name one of a, b, or list them with `keyway ls -- -x '$y'`."; "inspect several with a dashed query")]
#[test_case(Error::NoMatch { query: "lst -x".to_owned(), did_you_mean: crate::commands::did_you_mean("lst -x"), near: Vec::new(), warnings: Vec::new() }, "did you mean `keyway list -- -x`?"; "a misspelt command keeps its dashed query")]
#[test_case(Error::NoMatch { query: "lsst".to_owned(), did_you_mean: Some("list".to_owned()), near: vec!["we$b".to_owned(), "-x".to_owned(), "list".to_owned()], warnings: Vec::new() }, "did you mean `keyway list`, `keyway 'we$b'`, `keyway -- -x` or `keyway pick list`?"; "near hosts after the command, each as it connects")]
fn a_suggested_command_pastes_as_the_words_it_shows(error: Error, fix: &str) {
    assert_eq!(error.fix().as_deref(), Some(fix));
}

#[test_case("--jsn", Some("list"), Some("--json"); "a visible option")]
#[test_case("--prnt", None, Some("--print"); "a visible option of pick")]
#[test_case("--lsit", Some("list"), None; "a hidden option is never suggested")]
#[test_case("--lst", None, None; "nor at the top level")]
fn a_typo_suggests_only_an_option_the_fix_lists(
    option: &str,
    command: Option<&'static str>,
    want: Option<&str>,
) {
    let error = Error::Usage(UsageError::Option {
        option: option.to_owned(),
        command,
    });
    let fix = error.fix().unwrap_or_default();
    let suggested = fix
        .split(" Did you mean ")
        .nth(1)
        .map(|rest| rest.trim_end_matches('?'));
    assert_eq!(suggested, want);
}

fn load_error(home: &str) -> Error {
    Error::Load(keyway_core::load(std::path::Path::new(home)).unwrap_err())
}

/// A home that is a file, so `<home>/.ssh/config` cannot be read for a reason other than its
/// absence.
const FILE_AS_HOME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");

fn resolve_error(error: keyway_core::ResolveError) -> Error {
    Error::Inspect(inspect::Error::Resolve(error))
}

fn ssh_said(stderr: &str) -> Error {
    resolve_error(keyway_core::ResolveError::Ssh {
        code: Some(255),
        stderr: stderr.to_owned(),
    })
}

fn denied() -> io::Error {
    io::Error::from(io::ErrorKind::PermissionDenied)
}

const NOT_EXECUTABLE: &str =
    "check that the `ssh` on your PATH is executable; `command -v ssh` names the file.";
const BAD_LINE: &str = "correct the line ssh names, then run `keyway doctor`.";

#[test_case(Error::NoHome, Some("set `HOME` to your home directory."); "no home")]
#[test_case(load_error("/nonexistent-home"), Some("create `~/.ssh/config` with a `Host` line."); "no config")]
#[test_case(load_error(FILE_AS_HOME), None; "a config that cannot be read for another reason")]
#[test_case(Error::Pick(pick::Error::Exec(denied())), Some(NOT_EXECUTABLE); "ssh is not executable")]
#[test_case(resolve_error(keyway_core::ResolveError::Spawn(denied())), Some(NOT_EXECUTABLE); "ssh -G is not executable")]
#[test_case(Error::Pick(pick::Error::Exec(io_error())), None; "ssh cannot run for another reason")]
#[test_case(ssh_said("/home/me/.ssh/config: line 12: Bad configuration option: foo\n/home/me/.ssh/config: terminating, 1 bad configuration options"), Some(BAD_LINE); "ssh names a line")]
#[test_case(ssh_said("/home/me/.ssh/config: terminating, 1 bad configuration options"), None; "ssh names no line")]
#[test_case(ssh_said(""), None; "ssh said nothing")]
fn a_first_run_or_config_error_names_the_next_step(error: Error, fix: Option<&str>) {
    assert_eq!(error.fix().as_deref(), fix);
}

#[test]
fn only_a_missing_config_links_the_config_docs() {
    assert!(load_error("/nonexistent-home").docs().is_some());
    assert_eq!(load_error(FILE_AS_HOME).docs(), None);
    assert_eq!(Error::NoHome.docs(), None);
}

#[test]
fn every_error_is_an_error_line_then_an_optional_fix_and_learn_more() {
    let option = |option: &str, command| {
        Error::Usage(UsageError::Option {
            option: option.to_owned(),
            command,
        })
    };
    let load = keyway_core::load(std::path::Path::new("/nonexistent-home")).unwrap_err();
    let errors = [
        ("keyway --prnt", option("--prnt", None)),
        ("keyway list --lsit", option("--lsit", Some("list"))),
        ("keyway --bogus", option("--bogus", None)),
        (
            "keyway help lst",
            Error::Usage(UsageError::Command("lst".to_owned())),
        ),
        (
            "keyway help bogus",
            Error::Usage(UsageError::Command("bogus".to_owned())),
        ),
        (
            "keyway consul < /dev/null",
            Error::Pick(several(4, Refusal::NoTerminal)),
        ),
        (
            "TERM=dumb keyway consul",
            Error::Pick(several(4, Refusal::DumbTerminal)),
        ),
        (
            "keyway --non-interactive",
            Error::Pick(pick::Error::Several {
                count: 12,
                query: String::new(),
                pasted: None,
                names: Vec::new(),
                refusal: Refusal::NonInteractive,
            }),
        ),
        (
            "keyway lst new < /dev/null",
            Error::NoMatch {
                query: "lst new".to_owned(),
                did_you_mean: Some("list new".to_owned()),
                near: Vec::new(),
                warnings: Vec::new(),
            },
        ),
        ("keyway nope < /dev/null", no_match("nope")),
        (
            "keyway inspekt stg-consul1 < /dev/null",
            Error::NoMatch {
                query: "inspekt stg-consul1".to_owned(),
                did_you_mean: Some("inspect stg-consul1".to_owned()),
                near: Vec::new(),
                warnings: Vec::new(),
            },
        ),
        (
            "keyway inspect",
            Error::Usage(UsageError::MissingQuery("inspect")),
        ),
        ("keyway --json", Error::Usage(UsageError::JsonWithoutPrint)),
        (
            "keyway ls --print",
            Error::Usage(UsageError::Option {
                option: "--print".to_owned(),
                command: Some("list"),
            }),
        ),
        (
            "keyway --print  # stdout is full",
            Error::Pick(pick::Error::Write(io::Error::from_raw_os_error(28))),
        ),
        (
            "keyway doctor extra",
            Error::Usage(UsageError::Unexpected {
                command: "doctor",
                word: "extra".to_owned(),
            }),
        ),
        (
            "keyway inspect consul",
            Error::Inspect(inspect::Error::Several {
                count: 3,
                query: "consul".to_owned(),
                names: ["stg-consul1", "stg-consul2", "stg-consul3"]
                    .map(str::to_owned)
                    .to_vec(),
                warnings: Vec::new(),
            }),
        ),
        (
            "keyway inspect web",
            Error::Inspect(inspect::Error::Several {
                count: 8,
                query: "web".to_owned(),
                names: (1..=8).map(|n| format!("web{n}")).collect(),
                warnings: Vec::new(),
            }),
        ),
        (
            "keyway inspect stg-broken",
            Error::Inspect(inspect::Error::Resolve(keyway_core::ResolveError::Ssh {
                code: Some(255),
                stderr: "/home/me/.ssh/config: line 12: Bad configuration option: foo\n\
                         /home/me/.ssh/config: terminating, 1 bad configuration options"
                    .to_owned(),
            })),
        ),
        (
            "keyway inspect stg-slow",
            Error::Inspect(inspect::Error::Resolve(keyway_core::ResolveError::Timeout)),
        ),
        ("keyway  # no Host lines", no_hosts()),
        ("keyway  # no ~/.ssh/config", Error::Load(load)),
        ("keyway  # no HOME", Error::NoHome),
        (
            "keyway stg-consul1  # no ssh",
            Error::Pick(pick::Error::Exec(io::Error::from_raw_os_error(2))),
        ),
        (
            "keyway stg-consul1  # ssh refused",
            Error::Pick(pick::Error::Exec(io::Error::from_raw_os_error(13))),
        ),
        (
            "keyway ls  # stdout is full",
            Error::List(list::Error::Write(io::Error::from_raw_os_error(28))),
        ),
    ];
    let mut text = String::new();
    for (command, error) in &errors {
        let block = shown(error);
        assert!(!block.contains("keyway:"), "{block}");
        assert!(block.starts_with("Error: "), "{block}");
        text.push_str(&format!("$ {command}\n{block}\n"));
    }
    assert_snapshot!("errors", text);
}

#[test]
fn colour_paints_the_labels_and_what_to_type() {
    let colors = ColorConfig::new(true, false, &|_| None);
    let error = no_hosts();
    let text = keyway_ui::error_text(colors, &error, error.fix().as_deref(), error.docs());
    assert_eq!(strip_escapes(&text), shown(&error));
    assert!(text.starts_with("\x1b[1m\x1b[31mError:\x1b[39m\x1b[22m no hosts found"));
    assert!(text.contains("\x1b[1mFix:\x1b[22m add `\x1b[36mHost\x1b[39m` lines"));
    assert!(text.contains("\x1b[1mLearn More:\x1b[22m https://"));
}

#[test]
fn the_picker_page_lists_the_keys_the_picker_acts_on() {
    let text = page("pick", 100);
    for binding in keyway_core::BINDINGS {
        let listed = text
            .lines()
            .any(|line| line.contains(binding.keys) && line.contains(binding.does));
        assert!(listed, "pick --help lacks: {binding:?}");
    }
    assert!(text.contains("?, f1"));
    assert!(!page("list", 100).contains("Keys:"));
}
