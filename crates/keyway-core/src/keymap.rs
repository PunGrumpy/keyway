#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub keys: &'static str,
    pub does: &'static str,
}

pub const BINDINGS: &[Binding] = &[
    Binding {
        keys: "enter",
        does: "ssh to the selected host",
    },
    Binding {
        keys: "esc, ctrl+c, ctrl+g, ctrl+q",
        does: "quit (exit 130); esc closes the help first",
    },
    Binding {
        keys: "up, ctrl+p, ctrl+k",
        does: "previous host; wraps to the last",
    },
    Binding {
        keys: "down, ctrl+n, ctrl+j",
        does: "next host; wraps to the first",
    },
    Binding {
        keys: "pgup, pgdn",
        does: "previous or next page; stops at the ends",
    },
    Binding {
        keys: "home, end",
        does: "first or last host",
    },
    Binding {
        keys: "type",
        does: "filter; 'exact ^prefix suffix$ !not",
    },
    Binding {
        keys: "backspace, ctrl+h",
        does: "delete the last character",
    },
    Binding {
        keys: "ctrl+u",
        does: "clear the filter",
    },
    Binding {
        keys: "ctrl+w",
        does: "delete the last word",
    },
    Binding {
        keys: "ctrl+d",
        does: "quit when the filter is empty",
    },
    Binding {
        keys: "?, f1",
        does: "toggle help; ? only on an empty filter",
    },
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::config::{Entry, Host};
    use crate::history::Recents;
    use crate::picker::{Key, Picker};

    fn picker(query: &str) -> Picker {
        let entries = ["a-one", "a-two", "a-three"]
            .iter()
            .map(|host| Entry {
                env: String::new(),
                host: Host::literal(host).unwrap(),
                what: String::new(),
                aliases: Vec::new(),
                hostname: None,
                user: None,
                hop: None,
            })
            .collect();
        let mut picker = Picker::new(entries, query, &Recents::none());
        picker.handle(Key::Down);
        picker
    }

    fn name(key: Key) -> String {
        match key {
            Key::Char('?') => "?".to_owned(),
            Key::Char(_) => "type".to_owned(),
            Key::Ctrl(c) => format!("ctrl+{c}"),
            Key::F(n) => format!("f{n}"),
            Key::Enter => "enter".to_owned(),
            Key::Esc => "esc".to_owned(),
            Key::Backspace => "backspace".to_owned(),
            Key::Up => "up".to_owned(),
            Key::Down => "down".to_owned(),
            Key::PageUp => "pgup".to_owned(),
            Key::PageDown => "pgdn".to_owned(),
            Key::Home => "home".to_owned(),
            Key::End => "end".to_owned(),
        }
    }

    fn acts(key: Key) -> bool {
        ["", "a", "zz"].into_iter().any(|query| {
            [false, true].into_iter().any(|help| {
                let mut picker = picker(query);
                if help {
                    picker.handle(Key::F(1));
                }
                let before = state(&picker);
                picker.handle(key).is_some() || state(&picker) != before
            })
        })
    }

    fn state(picker: &Picker) -> (String, Option<String>, bool) {
        (
            picker.view(10).query.to_owned(),
            picker.selected().map(ToString::to_string),
            picker.help_open(),
        )
    }

    fn every_key() -> Vec<Key> {
        let mut keys = vec![
            Key::Enter,
            Key::Esc,
            Key::Backspace,
            Key::Up,
            Key::Down,
            Key::PageUp,
            Key::PageDown,
            Key::Home,
            Key::End,
            Key::Char('x'),
            Key::Char('?'),
        ];
        keys.extend(('a'..='z').map(Key::Ctrl));
        keys.extend((1..=12).map(Key::F));
        keys
    }

    fn rows() -> BTreeSet<&'static str> {
        BINDINGS
            .iter()
            .flat_map(|binding| binding.keys.split(", "))
            .collect()
    }

    #[test]
    fn every_key_the_picker_acts_on_has_a_row() {
        let rows = rows();
        for key in every_key() {
            if acts(key) {
                assert!(rows.contains(name(key).as_str()), "{key:?} has no row");
            }
        }
    }

    #[test]
    fn every_row_names_a_key_the_picker_acts_on() {
        let acted: BTreeSet<String> = every_key()
            .into_iter()
            .filter(|key| acts(*key))
            .map(name)
            .collect();
        for row in rows() {
            assert!(acted.contains(row), "{row} does nothing");
        }
    }

    #[test]
    fn rows_are_written_the_same_way_everywhere() {
        for binding in BINDINGS {
            assert!(!binding.keys.is_empty() && !binding.does.is_empty());
            assert_eq!(binding.keys, binding.keys.trim());
            assert!(!binding.does.ends_with('.'), "{}", binding.does);
        }
    }

    #[test]
    fn the_docs_list_every_row() {
        let docs = include_str!("../../../docs/picker.md");
        for binding in BINDINGS {
            let listed = docs
                .lines()
                .any(|line| line.contains(binding.keys) && line.contains(binding.does));
            assert!(listed, "the key table in docs/picker.md lacks: {binding:?}");
        }
    }
}
