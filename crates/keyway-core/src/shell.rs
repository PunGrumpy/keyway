/// `word` as a person can paste it into a POSIX shell and have it read back unchanged: left bare
/// when it is only letters, digits and `-_.,:@%+=/`, and single-quoted otherwise, with `'` written
/// as `'\''`. An empty word is `''`, so it stays an argument.
pub fn shell_word(word: &str) -> String {
    let bare = |c: char| c.is_ascii_alphanumeric() || "-_.,:@%+=/".contains(c);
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
}
