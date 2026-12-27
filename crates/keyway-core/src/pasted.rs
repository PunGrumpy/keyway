/// ssh's options that stand alone, and those that take a value: OpenSSH 10.2's own `getopt` list.
const FLAGS: &str = "1246afgknqstvxyACGKMNTVXY";
const VALUED: &str = "bceilmopBDEFIJLOPQRSwW";

/// `ssh [options] destination [options] [command]`, read as ssh reads it. keyway searches for the
/// destination and connects with `ssh -- <host>`, so the rest is only good for saying it is gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshCommand {
    /// The host alone: no user, no `ssh://`, no port.
    pub destination: String,
    /// What else the command says, in its order, each as a person would name it: `-p 22`,
    /// `user deploy`, `command uptime`.
    pub ignored: Vec<String>,
}

impl SshCommand {
    pub(crate) fn read(line: &str) -> Option<SshCommand> {
        let mut words = words(line).into_iter().peekable();
        words.next_if(|word| word == "ssh")?;
        let mut ignored = Vec::new();
        let ended = options(&mut words, &mut ignored)?;
        let destination = destination(&words.next()?, &mut ignored)?;
        if !ended {
            options(&mut words, &mut ignored)?;
        }
        let command: Vec<String> = words.collect();
        if !command.is_empty() {
            ignored.push(format!("command {}", command.join(" ")));
        }
        Some(SshCommand {
            destination,
            ignored,
        })
    }
}

fn options(
    words: &mut std::iter::Peekable<impl Iterator<Item = String>>,
    ignored: &mut Vec<String>,
) -> Option<bool> {
    while let Some(word) = words.next_if(|word| word.starts_with('-') && word.len() > 1) {
        if word == "--" {
            return Some(true);
        }
        let letters = word[1..].trim_start_matches(|letter| FLAGS.contains(letter));
        let mut after = letters.chars();
        let value = match after.next() {
            None => None,
            Some(letter) if !VALUED.contains(letter) => return None,
            Some(_) if after.as_str().is_empty() => words.next(),
            Some(_) => None,
        };
        ignored.push(match value {
            Some(value) => format!("{word} {value}"),
            None => word,
        });
    }
    Some(false)
}

fn destination(word: &str, ignored: &mut Vec<String>) -> Option<String> {
    let uri = word.strip_prefix("ssh://");
    let place = uri.map_or(word, |rest| rest.strip_suffix('/').unwrap_or(rest));
    let (user, host) = match place.rsplit_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, place),
    };
    let (host, port) = match uri.and_then(|_| host.rsplit_once(':')) {
        Some((host, port)) => (host, Some(port)),
        None => (host, None),
    };
    let bad_port = port.is_some_and(|port| !matches!(port.parse::<u16>(), Ok(1..)));
    if host.is_empty() || user == Some("") || bad_port || uri.is_some() && host.contains('/') {
        return None;
    }
    ignored.extend(user.map(|user| format!("user {user}")));
    ignored.extend(port.map(|port| format!("port {port}")));
    Some(host.to_owned())
}

fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => words.extend(word.take()),
            '\'' => {
                let quoted = chars.by_ref().take_while(|&c| c != '\'');
                word.get_or_insert_default().extend(quoted);
            }
            '"' => quoted(&mut chars, word.get_or_insert_default()),
            '\\' => match chars.next() {
                Some(c) if c.is_whitespace() && word.is_none() => {}
                Some(c) => word.get_or_insert_default().push(c),
                None => {}
            },
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// The rest of a `"` quote, in which a backslash escapes only `"`, `\`, `$` and a backquote.
fn quoted(chars: &mut std::str::Chars<'_>, word: &mut String) {
    while let Some(c) = chars.next() {
        match c {
            '"' => return,
            '\\' => match chars.next() {
                Some(c @ ('"' | '\\' | '$' | '`')) => word.push(c),
                Some(c) => word.extend(['\\', c]),
                None => {}
            },
            c => word.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use test_case::test_case;

    use super::*;

    fn read(line: &str) -> String {
        match SshCommand::read(line) {
            Some(SshCommand {
                destination,
                ignored,
            }) => format!("{destination} | {}", ignored.join(", ")),
            None => "none".to_owned(),
        }
    }

    #[test_case("ssh web" => "web | "; "a host")]
    #[test_case("  ssh   web " => "web | "; "spaces around")]
    #[test_case("ssh web -p 22" => "web | -p 22"; "an option after the host")]
    #[test_case("ssh -p 22 user@web" => "web | -p 22, user user"; "an option and a user")]
    #[test_case("ssh -J a,b web uptime" => "web | -J a,b, command uptime"; "a jump and a command")]
    #[test_case("ssh -p22 web" => "web | -p22"; "the value in the same word")]
    #[test_case("ssh -tp 22 web" => "web | -tp 22"; "flags before the letter with a value")]
    #[test_case("ssh -tt -A web" => "web | -tt, -A"; "flags alone")]
    #[test_case("ssh -o p web" => "web | -o p"; "a value that looks like nothing")]
    #[test_case("ssh -l -v web" => "web | -l -v"; "a value with a dash")]
    #[test_case("ssh web ls -la" => "web | command ls -la"; "options of the command are not ssh's")]
    #[test_case("ssh web -v ls -p 1" => "web | -v, command ls -p 1"; "options then a command")]
    #[test_case("ssh -- web" => "web | "; "dashes before the host")]
    #[test_case("ssh -- web -p 22" => "web | command -p 22"; "after dashes nothing is an option")]
    #[test_case("ssh web -- -p 22" => "web | command -p 22"; "dashes before the command")]
    #[test_case("ssh a@b@web" => "web | user a@b"; "the last at sign parts them")]
    #[test_case("ssh ssh://bob@web:2200/" => "web | user bob, port 2200"; "a uri")]
    #[test_case("ssh web:2200" => "web:2200 | "; "a port only in a uri")]
    #[test_case("ssh -o 'ProxyJump none' \"web\"" => "web | -o ProxyJump none"; "quotes")]
    #[test_case(r#"ssh web "echo \"a\" \n" 'b"'"# => r#"web | command echo "a" \n b""#; "quotes in quotes")]
    #[test_case("ssh web 'echo hi" => "web | command echo hi"; "an open quote")]
    #[test_case("ssh -p 22 \\ \\   web" => "web | -p 22"; "continued lines")]
    #[test_case("ssh web -p" => "web | -p"; "a value still to come")]
    #[test_case("ssh -" => "- | "; "a dash alone is a word")]
    #[test_case("ssh" => "none"; "ssh alone")]
    #[test_case("ssh -p 22" => "none"; "no host")]
    #[test_case("ssh -p" => "none"; "no value and no host")]
    #[test_case("ssh -Z web" => "none"; "an option ssh does not have")]
    #[test_case("ssh --verbose web" => "none"; "a long option")]
    #[test_case("ssh @web" => "none"; "an empty user")]
    #[test_case("ssh user@" => "none"; "an empty host")]
    #[test_case("ssh ssh://web:x" => "none"; "a port that is no number")]
    #[test_case("ssh ssh://web/x" => "none"; "a path")]
    #[test_case("sshd web" => "none"; "another command")]
    #[test_case("web ssh" => "none"; "ssh is not first")]
    #[test_case("" => "none"; "nothing")]
    fn a_line_is_read_as_ssh_reads_it(line: &str) -> String {
        read(line)
    }

    #[test]
    fn every_option_letter_is_known_once() {
        let mut letters: Vec<char> = FLAGS.chars().chain(VALUED.chars()).collect();
        letters.sort_unstable();
        letters.dedup();
        assert_eq!(letters.len(), FLAGS.len() + VALUED.len());
    }
}
