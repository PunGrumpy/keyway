use std::io;

use keyway_core::Warning;
use serde::Serialize;

use super::args::UsageError;
use super::spec;
use super::suggest;
use crate::commands::{WarningView, doctor, inspect, list, pick, to_connect};

const CONFIG_DOCS: &str =
    "https://github.com/PunGrumpy/keyway/blob/main/docs/configuration.md#config-conventions";
const NEAR_NAMED: usize = 5;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Exit {
    Success = 0,
    NoMatch = 1,
    Error = 2,
    ExecFailed = 127,
    Cancelled = 130,
}

impl Exit {
    pub(crate) fn code(self) -> u8 {
        self as u8
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Usage(#[from] UsageError),
    #[error(transparent)]
    Load(#[from] keyway_core::LoadError),
    #[error(transparent)]
    Pick(#[from] pick::Error),
    #[error(transparent)]
    List(#[from] list::Error),
    #[error(transparent)]
    Inspect(#[from] inspect::Error),
    #[error(transparent)]
    Doctor(#[from] doctor::Error),
    #[error("no host matches \"{query}\"")]
    NoMatch {
        query: String,
        did_you_mean: Option<String>,
        near: Vec<String>,
        warnings: Vec<Warning>,
    },
    #[error("cannot write to stdout: {0}")]
    Stdout(#[source] io::Error),
    #[error("cannot find the home directory")]
    NoHome,
    #[error("no hosts found in ~/.ssh/config or the files it Includes")]
    NoHosts { warnings: Vec<Warning> },
}

/// Why a command failed, for scripts. Add freely, never rename.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reason {
    Usage,
    NoMatch,
    SeveralMatches,
    NoHosts,
    ConfigError,
    SshFailed,
    Timeout,
    WriteFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    ActionRequired,
    Error,
}

impl Reason {
    /// Every reason, in the order the docs table lists them.
    #[cfg(test)]
    pub(crate) const ALL: [Reason; 8] = [
        Reason::Usage,
        Reason::NoMatch,
        Reason::SeveralMatches,
        Reason::NoHosts,
        Reason::ConfigError,
        Reason::SshFailed,
        Reason::Timeout,
        Reason::WriteFailed,
    ];

    pub(crate) fn status(self) -> Status {
        match self {
            Reason::Usage | Reason::NoMatch | Reason::SeveralMatches => Status::ActionRequired,
            Reason::NoHosts
            | Reason::ConfigError
            | Reason::SshFailed
            | Reason::Timeout
            | Reason::WriteFailed => Status::Error,
        }
    }
}

#[derive(Serialize)]
struct Document {
    status: Status,
    reason: Reason,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    fix: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<WarningView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    candidates: Vec<String>,
}

impl Error {
    pub(crate) fn exit_code(&self) -> u8 {
        match self {
            Error::NoMatch { .. } | Error::Pick(pick::Error::Loose { .. }) => Exit::NoMatch,
            Error::Pick(pick::Error::Exec(_)) => Exit::ExecFailed,
            Error::Usage(_)
            | Error::Load(_)
            | Error::Pick(_)
            | Error::List(_)
            | Error::Inspect(_)
            | Error::Doctor(_)
            | Error::Stdout(_)
            | Error::NoHome
            | Error::NoHosts { .. } => Exit::Error,
        }
        .code()
    }

    pub(crate) fn reason(&self) -> Reason {
        match self {
            Error::Usage(_) => Reason::Usage,
            Error::NoMatch { .. } | Error::Pick(pick::Error::Loose { .. }) => Reason::NoMatch,
            Error::Pick(pick::Error::Several { .. })
            | Error::Inspect(inspect::Error::Several { .. }) => Reason::SeveralMatches,
            Error::NoHosts { .. } => Reason::NoHosts,
            Error::Load(_) | Error::NoHome => Reason::ConfigError,
            Error::Inspect(inspect::Error::Resolve(error)) if error.is_transient() => {
                Reason::Timeout
            }
            Error::Inspect(inspect::Error::Resolve(_))
            | Error::Pick(pick::Error::Exec(_) | pick::Error::Previews(_)) => Reason::SshFailed,
            Error::Stdout(_)
            | Error::List(list::Error::Write(_))
            | Error::Inspect(inspect::Error::Write(_))
            | Error::Doctor(doctor::Error::Write(_))
            | Error::Pick(pick::Error::Terminal(_) | pick::Error::Write(_)) => Reason::WriteFailed,
        }
    }

    fn warnings(&self) -> &[Warning] {
        match self {
            Error::NoMatch { warnings, .. }
            | Error::NoHosts { warnings }
            | Error::Inspect(inspect::Error::Several { warnings, .. }) => warnings,
            _ => &[],
        }
    }

    /// The hosts a query matched when one was needed, best first. Each resolves on its own.
    fn candidates(&self) -> &[String] {
        match self {
            Error::Pick(pick::Error::Several { names, .. })
            | Error::Inspect(inspect::Error::Several { names, .. }) => names,
            _ => &[],
        }
    }

    /// The failure as one line of JSON, for stderr under `--json`.
    pub(crate) fn document(&self) -> Result<String, serde_json::Error> {
        let reason = self.reason();
        serde_json::to_string(&Document {
            status: reason.status(),
            reason,
            message: self.to_string(),
            fix: self.fix(),
            warnings: self.warnings().iter().map(WarningView::of).collect(),
            candidates: self.candidates().to_vec(),
        })
    }

    pub(crate) fn fix(&self) -> Option<String> {
        match self {
            Error::Usage(UsageError::Option { option, command }) => {
                Some(accepted_options(option, *command))
            }
            Error::Usage(UsageError::Unexpected { command, word }) => {
                Some(accepted_options(word, Some(command)))
            }
            Error::Usage(UsageError::JsonWithoutPrint) => Some(
                "print the picked host as JSON with `keyway --print --json`, or list hosts with \
                 `keyway ls --json`."
                    .to_owned(),
            ),
            Error::Usage(UsageError::MissingQuery(command)) => Some(format!(
                "name a host, as in `keyway {command} stg-consul1`, or list them with `keyway ls`."
            )),
            Error::Usage(UsageError::Command(word)) => {
                Some(match suggest::closest(word, &spec::command_words()) {
                    Some(command) => format!(
                        "did you mean `keyway help {command}`? See all commands with `keyway --help`."
                    ),
                    None => "see all commands with `keyway --help`.".to_owned(),
                })
            }
            Error::NoMatch {
                did_you_mean, near, ..
            } => Some(meant(did_you_mean.as_deref(), near)),
            Error::Pick(error) => error.fix(),
            Error::Inspect(error) => error.fix(),
            Error::NoHosts { .. } => {
                Some("add `Host` lines; ENV and WHAT come from comments.".to_owned())
            }
            Error::Load(error) if missing(error) => {
                Some("create `~/.ssh/config` with a `Host` line.".to_owned())
            }
            Error::NoHome => Some("set `HOME` to your home directory.".to_owned()),
            Error::Load(_) | Error::List(_) | Error::Doctor(_) | Error::Stdout(_) => None,
        }
    }

    pub(crate) fn docs(&self) -> Option<&'static str> {
        match self {
            Error::NoHosts { .. } => Some(CONFIG_DOCS),
            Error::Load(error) if missing(error) => Some(CONFIG_DOCS),
            _ => None,
        }
    }
}

fn meant(command: Option<&str>, near: &[String]) -> String {
    let command = command.map(|command| format!("`keyway {command}`"));
    let hosts = near.iter().take(NEAR_NAMED);
    let hosts = hosts.map(|host| format!("`{}`", to_connect("keyway", host)));
    let more = near.len().saturating_sub(NEAR_NAMED);
    let more = (more > 0).then(|| format!("one of {more} more near names"));
    let mut choices: Vec<String> = command.into_iter().chain(hosts).chain(more).collect();
    let Some(last) = choices.pop() else {
        return "list every host with `keyway ls`.".to_owned();
    };
    if choices.is_empty() {
        format!("did you mean {last}?")
    } else {
        format!("did you mean {} or {last}?", choices.join(", "))
    }
}

/// The root config does not exist, as on a machine that has never had one.
fn missing(error: &keyway_core::LoadError) -> bool {
    std::error::Error::source(error)
        .and_then(|source| source.downcast_ref::<io::Error>())
        .is_some_and(|source| source.kind() == io::ErrorKind::NotFound)
}

fn accepted_options(option: &str, command: Option<&'static str>) -> String {
    let options = spec::options_of(command);
    let mut visible: Vec<String> = options
        .iter()
        .filter(|option| !option.hidden)
        .map(|option| format!("--{}", option.long))
        .collect();
    visible.sort_unstable();
    let who = command.map_or_else(|| "keyway".to_owned(), |name| format!("keyway {name}"));
    let mut fix = format!("{who} accepts {}.", visible.join(", "));
    let spellings: Vec<(String, String)> = visible
        .iter()
        .map(|option| (option.clone(), option.clone()))
        .collect();
    let candidates: Vec<(&str, &str)> = spellings
        .iter()
        .map(|(word, answer)| (word.as_str(), answer.as_str()))
        .collect();
    if let Some(suggestion) = suggest::closest(option, &candidates) {
        fix.push_str(&format!(" Did you mean {suggestion}?"));
    }
    fix
}
