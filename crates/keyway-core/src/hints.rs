//! The footer's keys. The row keeps columns for the route at its left — [`ROUTE_RESERVE`] of them
//! beside the full rung, [`ROUTE_RESERVE_MIN`] beside the shorter one — so the caps never move
//! with the selection. `Quit esc` is the first cap a narrow row loses; the narrowest rung is the
//! keys of what is left, without their labels. `?` is offered only while the filter is empty; it
//! is a filter character otherwise.

use crate::pasted::SshCommand;
use crate::picker::{Reading, View};

/// Columns between one cap and the next.
pub const HINT_GAP: usize = 3;
/// The columns the route's side keeps beside the full rung, its indent and the gap before the
/// keys among them.
pub const ROUTE_RESERVE: usize = 45;
/// The columns the route's side keeps beside the short rung, so `Keys` and `Connect` keep their
/// labels on a narrow row.
const ROUTE_RESERVE_MIN: usize = 24;
/// A key sits in a keycap, one space either side.
const CAP_PADDING: usize = 2;

/// A label, then its key in a keycap. The keycap's left space is all that parts them, so a cap
/// reads `Quit esc` and is the label, the key and two more columns wide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cap {
    /// Empty on the narrowest rung, which is the keys alone.
    pub label: &'static str,
    pub key: &'static str,
}

impl Cap {
    pub fn width(self) -> usize {
        width(self.label) + width(self.key) + CAP_PADDING
    }
}

/// What the footer says, left to right, at its right end, each cap as wide as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    pub caps: Vec<Cap>,
}

/// `room` is the columns of the row, margins left out. The route at the row's left keeps
/// [`ROUTE_RESERVE`] of them beside the full rung and [`ROUTE_RESERVE_MIN`] beside the shorter
/// one; the widest rung that fits beside its share is the one drawn, and when not even the
/// narrowest fits it is the keys alone.
pub fn hint(view: &View<'_>, room: usize) -> Hint {
    let [help, leave, accept] = caps(view);
    let full = present([help, leave, accept]);
    // Without a help cap (the help is open) the shorter rung is the same as the full one.
    let short = if help.is_some() {
        present([help, accept])
    } else {
        full.clone()
    };
    let caps = [(full, ROUTE_RESERVE), (short.clone(), ROUTE_RESERVE_MIN)]
        .into_iter()
        .find(|(rung, reserve)| spread(rung) + reserve <= room)
        .map(|(rung, _)| rung)
        .unwrap_or_else(|| bare(&short));
    Hint { caps }
}

/// The columns `caps` take, with the gaps between them.
pub fn spread(caps: &[Cap]) -> usize {
    let gaps = caps.len().saturating_sub(1) * HINT_GAP;
    caps.iter().map(|cap| cap.width()).sum::<usize>() + gaps
}

/// What the prompt strip says at its right: every host while the filter is empty, the matches of
/// the whole while it is not, and how many near names there are when nothing matches.
pub fn counter(view: &View<'_>) -> String {
    if let Reading::Near(_) = view.reading {
        return format!("{} near", view.matched);
    }
    if view.query.is_empty() {
        match view.total {
            1 => "1 host".to_owned(),
            total => format!("{total} hosts"),
        }
    } else {
        format!("{} / {}", view.matched, view.total)
    }
}

/// The row between the prompt and the hosts: how a fallback found them, and what Enter leaves
/// out. What matters most is first, because a narrow panel cuts the end.
pub fn note(view: &View<'_>) -> Option<String> {
    let (command, searched) = match view.reading {
        Reading::Typed => return None,
        Reading::Pasted(command) => {
            return Some(match ignoring(command) {
                Some(ignoring) => format!("Ignoring {ignoring} from the ssh command"),
                None => format!("Hosts for \"{}\" in the ssh command", command.destination),
            });
        }
        Reading::Near(Some(command)) => (Some(command), command.destination.as_str()),
        Reading::Near(None) => (None, view.query),
    };
    let mut note = format!("Near names: no host matches \"{searched}\"");
    if let Some(ignoring) = command.and_then(ignoring) {
        note.push_str(&format!(" \u{b7} ignoring {ignoring}"));
    }
    if let Some(command) = view.suggestion {
        note.push_str(&format!(" \u{b7} did you mean {command}?"));
    }
    Some(note)
}

/// What the prompt strip says instead of the counter in a panel too short for the note or for a
/// row of the selected `host`. `None` leaves the counter.
pub fn aside(view: &View<'_>, host: Option<&str>) -> Option<String> {
    let (near, command) = match view.reading {
        Reading::Typed => (false, None),
        Reading::Pasted(command) => (false, Some(command)),
        Reading::Near(command) => (true, command.as_ref()),
    };
    let listed = match host {
        Some(host) if near => Some(format!("near {host}")),
        Some(host) => Some(host.to_owned()),
        None => near.then(|| counter(view)),
    };
    let ignoring = command.and_then(ignoring);
    let ignoring = ignoring.map(|ignoring| format!("ignoring {ignoring}"));
    let parts: Vec<String> = listed.into_iter().chain(ignoring).collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn ignoring(command: &SshCommand) -> Option<String> {
    (!command.ignored.is_empty()).then(|| command.ignored.join(", "))
}

/// Left to right: help, leave and accept, so the key that drops first is at the left.
fn caps(view: &View<'_>) -> [Option<Cap>; 3] {
    [
        (!view.help).then_some(Cap {
            label: "Keys",
            key: if view.query.is_empty() { "?" } else { "f1" },
        }),
        Some(Cap {
            label: if view.help { "Close" } else { "Quit" },
            key: "esc",
        }),
        (view.matched > 0).then_some(Cap {
            label: "Connect",
            key: "\u{21b5}",
        }),
    ]
}

fn present<const N: usize>(caps: [Option<Cap>; N]) -> Vec<Cap> {
    caps.into_iter().flatten().collect()
}

fn bare(rung: &[Cap]) -> Vec<Cap> {
    rung.iter()
        .map(|cap| Cap {
            label: "",
            key: cap.key,
        })
        .collect()
}

fn width(text: &str) -> usize {
    text.chars().count()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use test_case::test_case;

    use super::*;
    use crate::keymap::BINDINGS;

    fn view(matched: usize, query: &str, help: bool) -> View<'_> {
        View {
            query,
            reading: &Reading::Typed,
            matched,
            total: matched.max(5),
            rows: Vec::new(),
            help,
            help_page: None,
            recents: false,
            suggestion: None,
        }
    }

    fn spell(caps: &[Cap]) -> String {
        caps.iter()
            .map(|cap| {
                if cap.label.is_empty() {
                    cap.key.to_owned()
                } else {
                    format!("{} {}", cap.label, cap.key)
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    #[test_case(5, "", false, 78, "Keys ?, Quit esc, Connect \u{21b5}"; "the whole ladder")]
    #[test_case(2, "consul", false, 78, "Keys f1, Quit esc, Connect \u{21b5}"; "? is a character once there is a query")]
    #[test_case(1, "lab-a", false, 78, "Keys f1, Quit esc, Connect \u{21b5}"; "one match is the same ladder")]
    #[test_case(0, "zzzz", false, 78, "Keys f1, Quit esc"; "no connect when nothing matches")]
    #[test_case(5, "", true, 78, "Close esc, Connect \u{21b5}"; "esc closes the help first, and the help key is not offered")]
    #[test_case(0, "zzzz", true, 78, "Close esc"; "esc closes the help with nothing matched")]
    #[test_case(5, "", false, 77, "Keys ?, Quit esc, Connect \u{21b5}"; "every key beside the route's room")]
    #[test_case(5, "", false, 76, "Keys ?, Connect \u{21b5}"; "Quit goes first")]
    #[test_case(5, "", false, 65, "Keys ?, Connect \u{21b5}"; "the second rung to the column")]
    #[test_case(5, "", false, 52, "Keys ?, Connect \u{21b5}"; "the labels keep their smaller reserve")]
    #[test_case(5, "", false, 44, "Keys ?, Connect \u{21b5}"; "the labels to the column")]
    #[test_case(5, "", false, 43, "?, \u{21b5}"; "the keys alone")]
    #[test_case(0, "zzzz", false, 0, "f1"; "the help key alone")]
    #[test_case(5, "", true, 9, "esc, \u{21b5}"; "the help open: the bare keys of the only rung")]
    fn the_ladder_drops_quit_first(
        matched: usize,
        query: &str,
        help: bool,
        room: usize,
        caps: &str,
    ) {
        let got = hint(&view(matched, query, help), room);
        assert_eq!(spell(&got.caps), caps);
    }

    fn every_state(mut check: impl FnMut(&View<'_>, usize, &Hint)) {
        for matched in 0..=3 {
            for query in ["", "x"] {
                for help in [false, true] {
                    for room in 0..=80 {
                        let view = view(matched, query, help);
                        check(&view, room, &hint(&view, room));
                    }
                }
            }
        }
    }

    #[test]
    fn at_any_width_the_row_fits_or_is_the_keys_alone() {
        every_state(|view, room, hint| {
            let used = spread(&hint.caps);
            let alone = hint.caps.iter().all(|cap| cap.label.is_empty());
            let reserve = if hint.caps.len() == 3 {
                ROUTE_RESERVE
            } else {
                ROUTE_RESERVE_MIN
            };
            assert!(
                used + reserve <= room || alone,
                "{} {:?} {} {room}: {hint:?}",
                view.matched,
                view.query,
                view.help
            );
            assert_eq!(
                hint.caps.iter().any(|cap| cap.key == "\u{21b5}"),
                view.matched > 0,
                "Connect stays to the last rung: {hint:?}"
            );
            assert_eq!(
                hint.caps
                    .iter()
                    .any(|cap| cap.key == "f1" || cap.key == "?"),
                !view.help,
                "the help key stays to the last rung while the help is closed: {hint:?}"
            );
            assert_eq!(
                hint.caps.iter().any(|cap| cap.key == "f1"),
                !view.help && !view.query.is_empty()
            );
            assert_eq!(
                hint.caps.iter().any(|cap| cap.key == "?"),
                !view.help && view.query.is_empty()
            );
        });
    }

    #[test]
    fn the_keys_are_ordered_so_the_ones_that_drop_first_are_at_the_left() {
        let view = view(5, "", false);
        let widest = hint(&view, 80);
        let order: Vec<_> = widest.caps.iter().map(|cap| cap.label).collect();
        assert_eq!(order, ["Keys", "Quit", "Connect"]);
        for room in 0..=80 {
            let caps = hint(&view, room).caps;
            let kept: Vec<_> = widest
                .caps
                .iter()
                .filter(|cap| caps.iter().any(|c| c.key == cap.key))
                .collect();
            assert_eq!(
                kept.len(),
                caps.len(),
                "{room}: only keys of the widest row"
            );
            assert!(
                kept.iter().all(|cap| cap.label != "Quit") || caps.len() == 3,
                "{room}: Quit drops before Keys and Connect"
            );
        }
    }

    #[test]
    fn every_key_a_rung_names_is_a_row_of_the_key_table() {
        let rows: BTreeSet<&str> = BINDINGS
            .iter()
            .flat_map(|binding| binding.keys.split(", "))
            .collect();
        let mut named = BTreeSet::new();
        every_state(|_, _, hint| {
            for cap in &hint.caps {
                let name = match cap.key {
                    "\u{21b5}" => "enter",
                    other => other,
                };
                assert!(rows.contains(name), "{name:?} is not in BINDINGS");
                named.insert(name);
            }
        });
        assert_eq!(
            named,
            ["?", "enter", "esc", "f1"].into(),
            "every key the ladder can name was reached"
        );
    }

    //          matched total query => counter
    #[test_case(5, 5, "" => "5 hosts"; "every host")]
    #[test_case(1, 1, "" => "1 host"; "one host")]
    #[test_case(0, 0, "" => "0 hosts"; "no hosts")]
    #[test_case(2, 5, "con" => "2 / 5"; "matches of the whole")]
    #[test_case(0, 5, "zz" => "0 / 5"; "no match")]
    fn the_counter_counts(matched: usize, total: usize, query: &str) -> String {
        let view = View {
            query,
            reading: &Reading::Typed,
            matched,
            total,
            rows: Vec::new(),
            help: false,
            help_page: None,
            recents: false,
            suggestion: None,
        };
        counter(&view)
    }

    fn command(ignored: &[&str]) -> SshCommand {
        SshCommand {
            destination: "web".to_owned(),
            ignored: ignored.iter().map(|part| (*part).to_owned()).collect(),
        }
    }

    #[track_caller]
    fn says(reading: Reading, note: Option<&str>, asides: [Option<&str>; 2]) {
        let view = View {
            reading: &reading,
            ..view(2, "typed", false)
        };
        assert_eq!(super::note(&view).as_deref(), note);
        let got = [aside(&view, None), aside(&view, Some("web-2"))];
        assert_eq!(got.each_ref().map(Option::as_deref), asides);
    }

    #[test]
    fn the_note_says_how_the_hosts_were_found_and_what_is_ignored() {
        says(Reading::Typed, None, [None, Some("web-2")]);
        says(
            Reading::Pasted(command(&[])),
            Some("Hosts for \"web\" in the ssh command"),
            [None, Some("web-2")],
        );
        says(
            Reading::Pasted(command(&["-p 22", "user bob"])),
            Some("Ignoring -p 22, user bob from the ssh command"),
            [
                Some("ignoring -p 22, user bob"),
                Some("web-2, ignoring -p 22, user bob"),
            ],
        );
        says(
            Reading::Near(None),
            Some("Near names: no host matches \"typed\""),
            [Some("2 near"), Some("near web-2")],
        );
        says(
            Reading::Near(Some(command(&["-v"]))),
            Some("Near names: no host matches \"web\" \u{b7} ignoring -v"),
            [Some("2 near, ignoring -v"), Some("near web-2, ignoring -v")],
        );
    }

    #[test]
    fn near_names_are_counted_as_near_and_keep_the_suggested_command() {
        let view = View {
            reading: &Reading::Near(None),
            suggestion: Some("keyway list"),
            ..view(1, "lsx", false)
        };
        assert_eq!(counter(&view), "1 near");
        assert_eq!(
            note(&view).as_deref(),
            Some("Near names: no host matches \"lsx\" \u{b7} did you mean keyway list?")
        );
    }
}
