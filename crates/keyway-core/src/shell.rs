/// `word` as a person can paste it into sh, bash or zsh and have it read back unchanged: left bare
/// when it is only letters, digits and `-_.,:@%+/`, and single-quoted otherwise, with `'` written
/// as `'\''`. `=` is quoted because zsh expands a word that starts with it. An empty word is `''`,
/// so it stays an argument.
fn shell_word(word: &str) -> String {
    let bare = |c: char| c.is_alphanumeric() || "-_.,:@%+/".contains(c);
    if !word.is_empty() && word.chars().all(bare) {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// A command line from its words, each quoted by [`shell_word`].
pub fn shell_line<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    words
        .into_iter()
        .map(shell_word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// `command` with `arguments` after it, each quoted by [`shell_word`]. `--` goes before them only
/// when one starts with `-`, so a plain name reads as a person types it and a dashed one is still
/// not taken for an option. With no arguments, `command` alone.
pub fn shell_command<'a>(command: &str, arguments: impl IntoIterator<Item = &'a str>) -> String {
    let arguments: Vec<&str> = arguments.into_iter().collect();
    if arguments.is_empty() {
        return command.to_owned();
    }
    let dashes = if arguments.iter().any(|word| word.starts_with('-')) {
        " --"
    } else {
        ""
    };
    format!("{command}{dashes} {}", shell_line(arguments))
}

#[cfg(test)]
mod tests {
    use test_case::test_case;

    use super::*;

    #[test_case("stg-consul1", "stg-consul1"; "a plain name stays bare")]
    #[test_case("user@db.internal:22", "user@db.internal:22"; "every safe sign stays bare")]
    #[test_case("-x", "-x"; "a leading dash is safe to the shell")]
    #[test_case("we$b", "'we$b'"; "a dollar is quoted")]
    #[test_case("a;reboot", "'a;reboot'"; "a semicolon is quoted")]
    #[test_case("it's", "'it'\\''s'"; "a single quote is escaped")]
    #[test_case("`id`", "'`id`'"; "a backtick is quoted")]
    #[test_case("~web", "'~web'"; "a tilde is quoted")]
    #[test_case("=web", "'=web'"; "zsh expands a leading equals sign")]
    #[test_case("café-1", "café-1"; "letters of any script stay bare")]
    #[test_case("", "''"; "the empty string is an argument")]
    fn a_word_is_bare_only_when_the_shell_reads_it_back_unchanged(word: &str, want: &str) {
        assert_eq!(shell_word(word), want);
    }

    #[test]
    fn a_line_quotes_each_word() {
        assert_eq!(shell_line(["ssh", "--", "we$b"]), "ssh -- 'we$b'");
        assert_eq!(shell_line(["ssh", "--", "-x"]), "ssh -- -x");
        assert_eq!(shell_line(std::iter::empty()), "");
    }

    #[test_case(&["consul"], "keyway ls consul"; "a plain word needs no dashes")]
    #[test_case(&["we$b"], "keyway ls 'we$b'"; "a quoted word needs no dashes")]
    #[test_case(&["-x"], "keyway ls -- -x"; "a dashed word follows the dashes")]
    #[test_case(&["new", "-x", "$y"], "keyway ls -- new -x '$y'"; "one dashed word puts the dashes before them all")]
    #[test_case(&[], "keyway ls"; "no arguments, no dashes")]
    fn a_command_puts_dashes_before_arguments_only_when_one_is_dashed(
        arguments: &[&str],
        want: &str,
    ) {
        assert_eq!(shell_command("keyway ls", arguments.iter().copied()), want);
    }
}
