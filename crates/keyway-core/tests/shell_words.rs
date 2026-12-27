use std::io::Write;
use std::process::{Command, Stdio};

use keyway_core::{shell_command, shell_line};

fn read_back(shell: &str, locale: &str, words: &[String]) -> Option<Vec<String>> {
    let mut child = Command::new(shell)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", locale)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut script = Vec::new();
    for chunk in words.chunks(500) {
        let line = shell_line(chunk.iter().map(String::as_str));
        script.extend(format!("printf '%s\\0' {line}\n").bytes());
    }
    let mut stdin = child.stdin.take()?;
    let writer = std::thread::spawn(move || stdin.write_all(&script));
    let output = child.wait_with_output().ok()?;
    assert!(
        matches!(writer.join(), Ok(Ok(()))),
        "{shell} stopped reading"
    );
    assert!(output.status.success(), "{shell}: {output:?}");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    Some(text.split_terminator('\0').map(str::to_owned).collect())
}

fn same_in_every_shell(words: &[String]) {
    for (shell, locale) in [
        ("/bin/sh", "C"),
        ("/bin/sh", "en_US.UTF-8"),
        ("bash", "en_US.UTF-8"),
        ("zsh", "en_US.UTF-8"),
    ] {
        let Some(got) = read_back(shell, locale, words) else {
            assert_ne!(shell, "/bin/sh", "/bin/sh runs");
            continue;
        };
        let wrong = words.iter().zip(&got).find(|(word, read)| word != read);
        assert_eq!(wrong, None, "{shell} {locale}");
        assert_eq!(got.len(), words.len(), "{shell} {locale}");
    }
}

/// The whole domain: every word of one or two ASCII characters. NUL cannot be in an argument.
#[test]
fn every_ascii_word_up_to_two_characters_survives_the_shell() {
    let ascii = || (1..=127u8).map(char::from);
    let ones = ascii().map(String::from);
    let twos = ascii().flat_map(|a| ascii().map(move |b| format!("{a}{b}")));
    let words: Vec<String> = std::iter::once(String::new())
        .chain(ones)
        .chain(twos)
        .collect();
    assert_eq!(words.len(), 1 + 127 + 127 * 127);
    same_in_every_shell(&words);
}

#[test]
fn every_letter_and_digit_survives_the_shell_bare() {
    let bare = ('\u{80}'..=char::MAX).filter(|c| c.is_alphanumeric());
    let words: Vec<String> = bare.map(|c| format!("{c}a{c}b")).collect();
    assert!(words.len() > 100_000, "{}", words.len());
    same_in_every_shell(&words);
}

#[test]
fn hostile_words_stay_one_argument() {
    let words = [
        "$(touch /tmp/x)",
        "`id`",
        "a;b",
        "a\nb",
        "it's",
        "'",
        "''",
        "\\",
        "\\'",
        "-n",
        "--",
        "=ls",
        "~root",
        "!!",
        "{a,b}",
        "*",
        "[a-z]",
        "#x",
        "a#b",
        "%1",
        "a=b",
        "&",
        "|",
        "\u{1b}[31m",
    ];
    same_in_every_shell(&words.map(str::to_owned));
}

#[test]
fn a_dashed_argument_never_reaches_the_command_as_an_option() {
    for word in ["-x", "--", "--help", "-", "-$x"] {
        assert!(
            shell_command("keyway ls", [word]).starts_with("keyway ls -- "),
            "{word}"
        );
    }
}
