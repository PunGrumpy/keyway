use std::io::{self, Write};
use std::time::SystemTime;

use keyway_core::{
    Entry, Finish, History, Host, Outcome, Picker, Previews, Reading, Refusal, Resolution, Ssh,
    SshCommand,
};
use keyway_ui::Screen;

use super::{
    CommandBase, HostView, did_you_mean, interaction, spawn_fix, to_connect, with_query, write_json,
};
use crate::cli;
use crate::cli::Exit;

/// How a pick ends, from argv: `--print` and `--json`. `--json` alone is a usage error, so
/// there is no JSON without printing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Landing {
    /// Exec `ssh -- <host>`.
    Connect,
    /// `host` and a newline on stdout.
    Print,
    /// The host's `{host, env, what, names}`, one element of `ls --json`'s `hosts`.
    PrintJson,
}

impl Landing {
    fn finish(self) -> Finish {
        match self {
            Landing::Connect => Finish::Connect,
            Landing::Print | Landing::PrintJson => Finish::Print,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("{}", several(.count, .query, .pasted, .refusal))]
    Several {
        count: usize,
        query: String,
        pasted: Option<SshCommand>,
        names: Vec<String>,
        refusal: Refusal,
    },
    #[error("no host is named \"{query}\"; \"{nearest}\" matches loosely")]
    Loose { query: String, nearest: String },
    #[error("cannot start previews: {0}")]
    Previews(#[source] io::Error),
    #[error(transparent)]
    Terminal(io::Error),
    #[error("cannot run ssh: {0}")]
    Exec(#[source] io::Error),
    #[error("cannot print the host: {0}")]
    Write(#[source] io::Error),
}

impl Error {
    pub(crate) fn fix(&self) -> Option<String> {
        match self {
            Error::Several { query, names, .. }
                if matches!(&names[..], [_]) || names.first() == Some(query) =>
            {
                names.first().map(|host| {
                    format!(
                        "connect with `{}`, or list candidates with `{}`.",
                        to_connect("keyway", host),
                        with_query("keyway ls", query)
                    )
                })
            }
            Error::Several { query, .. } => Some(format!(
                "narrow the query to one host, or list them with `{}`.",
                with_query("keyway ls", query)
            )),
            Error::Loose { query, nearest } => Some(format!(
                "connect with `{}`, or list candidates with `{}`.",
                to_connect("keyway --non-interactive", nearest),
                with_query("keyway ls", query)
            )),
            Error::Exec(error) => spawn_fix(error),
            Error::Previews(_) | Error::Terminal(_) | Error::Write(_) => None,
        }
    }
}

fn several(count: &usize, query: &str, pasted: &Option<SshCommand>, refusal: &Refusal) -> String {
    let mut text = match count {
        _ if query.is_empty() => format!("{count} hosts to choose from"),
        1 => format!("1 host matches \"{query}\""),
        _ => format!("{count} hosts match \"{query}\""),
    };
    if let Some(SshCommand { ignored, .. }) = pasted {
        text.push_str(" in the ssh command");
        if !ignored.is_empty() {
            text.push_str(&format!(", keyway would ignore {}", ignored.join(", ")));
        }
    }
    format!("{text}, and {}", refusal.why())
}

/// Under `--print --json` the warnings, a history that cannot be saved among them, are dropped:
/// the document is one host, and stderr stays empty. `keyway ls --json` reports the config ones.
pub(crate) fn run(base: &CommandBase, query: &str, landing: Landing) -> Result<Exit, cli::Error> {
    let loaded = base.load()?;
    base.warn_all(&loaded.warnings);
    let surface = landing.finish().surface();
    let interaction = interaction(base.non_interactive, surface);
    let history = History::open(&base.home, &interaction);
    let screen = Screen::new(&loaded.entries, base.output.picker_colors(surface));
    let recents = history.recents(SystemTime::now());
    let mut picker = Picker::with_fallbacks(loaded.entries, query, &recents);
    let suggestion = did_you_mean(query);
    if let Some(command) = &suggestion {
        picker.suggest(format!("keyway {command}"));
    }
    let refusal = keyway_core::refusal(&interaction);
    match (picker.resolve(), refusal) {
        (Resolution::One(entry), _) => return land(base, &history, entry, landing),
        (Resolution::Loose(entry), Some(Refusal::NonInteractive)) => {
            return Err(Error::Loose {
                query: query.to_owned(),
                nearest: entry.host.to_string(),
            }
            .into());
        }
        (Resolution::Loose(entry), _) => return land(base, &history, entry, landing),
        (Resolution::NoMatch, Some(_)) => {
            return Err(cli::Error::NoMatch {
                query: query.to_owned(),
                did_you_mean: suggestion,
                near: names(&picker),
                warnings: Vec::new(),
            });
        }
        (Resolution::Many(count), Some(refusal)) => {
            let pasted = match picker.found_by() {
                Reading::Pasted(command) => Some(command.clone()),
                Reading::Typed | Reading::Near(_) => None,
            };
            let searched = pasted.as_ref().map(|command| command.destination.as_str());
            return Err(Error::Several {
                count,
                query: searched.unwrap_or(query).to_owned(),
                pasted,
                names: names(&picker),
                refusal,
            }
            .into());
        }
        (Resolution::NoMatch | Resolution::Many(_), None) => {}
    }
    let mut previews = Previews::spawn().map_err(Error::Previews)?;
    if let Some(host) = picker.selected() {
        previews.prefetch(host);
    }

    match keyway_ui::run(&screen, &mut picker, &mut previews, surface) {
        Ok(Outcome::Pick(entry)) => land(base, &history, &entry, landing),
        Ok(Outcome::Cancel) => Ok(Exit::Cancelled),
        Ok(Outcome::NoMatch) => Err(cli::Error::NoMatch {
            query: picker.query().to_owned(),
            did_you_mean: did_you_mean(picker.query()),
            near: Vec::new(),
            warnings: Vec::new(),
        }),
        Err(error) => Err(Error::Terminal(error).into()),
    }
}

fn names(picker: &Picker) -> Vec<String> {
    let listing = picker.listing();
    listing.iter().map(|entry| entry.host.to_string()).collect()
}

/// The one place a pick ends: ssh, or the host on stdout and exit 0. Either way a person chose
/// it, so it goes in the history, which is closed unless the picker could open.
fn land(
    base: &CommandBase,
    history: &History,
    entry: &Entry,
    landing: Landing,
) -> Result<Exit, cli::Error> {
    let printed = match landing {
        Landing::Connect => return connect(base, history, &entry.host),
        Landing::Print => {
            remember(base, history, &entry.host);
            let mut out = base.output.result();
            writeln!(out, "{}", entry.host).and_then(|()| out.flush())
        }
        Landing::PrintJson => {
            remember(base, history, &entry.host);
            write_json(base.output.result(), &HostView::of(entry))
        }
    };
    printed.map_err(Error::Write)?;
    Ok(Exit::Success)
}

fn remember(base: &CommandBase, history: &History, host: &Host) {
    if let Err(error) = history.record(host, SystemTime::now()) {
        base.warn(&error);
    }
}

/// A fuzzy query or a single match hides which host it chose, so the command is said first.
/// The host is recorded once ssh is found: exec does not return when it works, and a host
/// ssh never started for is not a recent one.
fn connect(base: &CommandBase, history: &History, host: &Host) -> Result<Exit, cli::Error> {
    let command = keyway_core::shell_line(keyway_core::command(host));
    base.output.log(&keyway_core::printable(&command));
    let ssh = Ssh::find().map_err(Error::Exec)?;
    remember(base, history, host);
    Err(Error::Exec(ssh.exec(host)).into())
}
