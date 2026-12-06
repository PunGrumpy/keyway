//! How the open key help fits the rows it shares with the list: the rows it takes and, when the
//! keys do not all fit, the pages `f1` turns through.

use std::ops::Range;

use crate::keymap::Binding;

/// The list keeps this many rows while the help is open, so the selected host stays in sight.
const LIST_WITH_HELP: u16 = 1;

/// How the open help fits, from [`key_help`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyHelp {
    /// The rows the help takes from the list: a blank row, a page of keys and, when there are
    /// several pages, a last row that says which one this is. 0 when there is no room for a key
    /// and that row.
    pub rows: u16,
    /// The keys on every page but the last, which holds what is left.
    pub per_page: usize,
    /// 1 when every key fits, 0 when none does.
    pub pages: usize,
    keys: usize,
}

/// One page of the open help, as [`crate::View`] gives it to draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelpPage {
    /// A blank row opens the section, unless the help has only the rows for a key and the last row.
    pub blank: bool,
    pub keys: &'static [Binding],
    /// From 1.
    pub page: usize,
    pub pages: usize,
}

/// `room` is the rows the list and the help share, `keys` how many bindings there are. The help
/// takes rows from the list down to [`LIST_WITH_HELP`]. When the keys still do not fit, it takes
/// all of those rows and pages: each page as many keys as fit, the last what is left.
pub fn key_help(room: u16, keys: usize) -> KeyHelp {
    let most = room.saturating_sub(LIST_WITH_HELP);
    let none = KeyHelp {
        rows: 0,
        per_page: 0,
        pages: 0,
        keys,
    };
    if keys == 0 {
        return none;
    }
    if usize::from(most) > keys {
        return KeyHelp {
            rows: u16::try_from(keys + 1).unwrap_or(most),
            per_page: keys,
            pages: 1,
            keys,
        };
    }
    if most < 2 {
        return none;
    }
    let blank = most > 2;
    let per_page = usize::from(most) - 1 - usize::from(blank);
    KeyHelp {
        rows: most,
        per_page,
        pages: keys.div_ceil(per_page),
        keys,
    }
}

impl KeyHelp {
    fn blank(self) -> bool {
        usize::from(self.rows) > self.per_page + usize::from(self.pages > 1)
    }

    /// The page, from 0, that holds key `first`.
    fn page_of(self, first: usize) -> usize {
        first
            .checked_div(self.per_page)
            .unwrap_or(0)
            .min(self.pages.saturating_sub(1))
    }

    fn keys_on(self, page: usize) -> Range<usize> {
        let start = (page * self.per_page).min(self.keys);
        start..(start + self.per_page).min(self.keys)
    }

    /// The first key of the page after the one that holds `first`, or `None` from the last page.
    pub(crate) fn next(self, first: usize) -> Option<usize> {
        let next = self.page_of(first) + 1;
        (next < self.pages).then(|| next * self.per_page)
    }

    /// The page that holds key `first` of `bindings`, or `None` when there is no room for one.
    pub(crate) fn page(self, first: usize, bindings: &'static [Binding]) -> Option<HelpPage> {
        if self.rows == 0 {
            return None;
        }
        let page = self.page_of(first);
        Some(HelpPage {
            blank: self.blank(),
            keys: bindings.get(self.keys_on(page)).unwrap_or_default(),
            page: page + 1,
            pages: self.pages,
        })
    }
}

#[cfg(test)]
mod tests {
    use test_case::test_case;

    use super::*;
    use crate::keymap::BINDINGS;

    //          room keys => rows per_page pages
    #[test_case(16, 10, (11, 10, 1); "all fit: the list keeps the rest")]
    #[test_case(12, 10, (11, 10, 1); "exactly enough: the list keeps one row")]
    #[test_case(11, 10, (10, 8, 2); "one short: two pages")]
    #[test_case(9, 10, (8, 6, 2); "the last page holds what is left")]
    #[test_case(8, 10, (7, 5, 2); "80x16: two pages of five")]
    #[test_case(6, 10, (5, 3, 4); "60x14: three to a page")]
    #[test_case(4, 10, (3, 1, 10); "room for one key per page")]
    #[test_case(3, 10, (2, 1, 10); "a key and the last row, no blank row")]
    #[test_case(2, 10, (0, 0, 0); "no room for a key and the last row")]
    #[test_case(0, 10, (0, 0, 0); "no room")]
    #[test_case(16, 0, (0, 0, 0); "nothing to show")]
    fn the_help_takes_the_list_down_to_one_row_then_pages(
        room: u16,
        keys: usize,
        want: (u16, usize, usize),
    ) {
        let got = key_help(room, keys);
        assert_eq!((got.rows, got.per_page, got.pages), want, "{got:?}");
    }

    //          room => blank
    #[test_case(16, true; "whole: a blank row, then every key")]
    #[test_case(8, true; "paged: a blank row, the keys and the last row")]
    #[test_case(4, true; "one key between the blank row and the last row")]
    #[test_case(3, false; "a key and the last row")]
    fn a_blank_row_opens_the_help_when_there_is_room_for_one(room: u16, want: bool) {
        let page = key_help(room, BINDINGS.len()).page(0, BINDINGS).unwrap();
        assert_eq!(page.blank, want, "{page:?}");
    }

    #[test]
    fn f1_walks_the_pages_in_order_and_the_last_page_holds_what_is_left() {
        let fit = key_help(9, BINDINGS.len());
        let first = fit.page(0, BINDINGS).unwrap();
        assert_eq!((first.page, first.pages), (1, 2));
        assert_eq!(first.keys, &BINDINGS[..6]);
        let next = fit.next(0).unwrap();
        let second = fit.page(next, BINDINGS).unwrap();
        assert_eq!((second.page, second.pages), (2, 2));
        assert_eq!(second.keys, &BINDINGS[6..]);
        assert_eq!(fit.next(next), None, "the last page");
    }

    #[test]
    fn a_page_is_the_one_that_holds_its_first_key_whatever_the_room() {
        // Page 2 of 2 at five keys a page starts at the sixth key, which is on page 2 of 4 at
        // three a page and on the only page when all fit.
        let first = key_help(8, BINDINGS.len()).next(0).unwrap();
        assert_eq!(first, 5);
        let at = |room| {
            let page = key_help(room, BINDINGS.len())
                .page(first, BINDINGS)
                .unwrap();
            (page.page, page.pages, page.keys.contains(&BINDINGS[first]))
        };
        assert_eq!(at(6), (2, 4, true));
        assert_eq!(at(16), (1, 1, true));
        assert_eq!(at(4), (6, 12, true));
        assert_eq!(key_help(2, BINDINGS.len()).page(first, BINDINGS), None);
    }

    #[test]
    fn whatever_the_room_the_list_keeps_a_row_and_every_key_is_on_exactly_one_page() {
        for room in 0..=30 {
            for keys in 0..=BINDINGS.len() {
                let got = key_help(room, keys);
                let at = format!("{room} {keys}: {got:?}");
                let table = &BINDINGS[..keys];
                if got.rows == 0 {
                    assert_eq!(got.page(0, table), None, "{at}");
                    assert_eq!(got.next(0), None, "{at}");
                    continue;
                }
                assert!(got.rows + LIST_WITH_HELP <= room, "{at}");
                let mut shown = Vec::new();
                let mut first = Some(0);
                while let Some(at_key) = first {
                    let page = got.page(at_key, table).unwrap();
                    assert!(page.keys.len() <= got.per_page, "{at}");
                    let used = usize::from(page.blank) + got.per_page + usize::from(got.pages > 1);
                    assert_eq!(used, usize::from(got.rows), "{at}");
                    shown.extend_from_slice(page.keys);
                    first = got.next(at_key);
                }
                assert_eq!(shown, table, "{at}");
            }
        }
    }
}
