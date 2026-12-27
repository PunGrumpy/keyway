use keyway_core::{Entry, Row, Run, printable};
use ratatui::buffer::CellWidth;
use ratatui::style::Style;
use ratatui::text::Span;

const CUT: &str = "…";

pub(crate) const TITLES: [&str; 3] = ["ENV", "HOST", "WHAT"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ColumnWidths {
    pub(crate) env: Option<usize>,
    pub(crate) host: usize,
    pub(crate) what: usize,
}

impl ColumnWidths {
    pub(crate) fn of<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> ColumnWidths {
        ColumnWidths::measure(entries.into_iter().map(|entry| {
            [
                columns(&entry.env),
                columns(entry.host.as_str()),
                columns(&entry.what),
            ]
        }))
    }

    /// The same widths, for rows whose cells are runs.
    pub(crate) fn of_rows<'a, 'b: 'a>(rows: impl IntoIterator<Item = &'a Row<'b>>) -> ColumnWidths {
        ColumnWidths::measure(rows.into_iter().map(|row| {
            [
                run_columns(&row.env),
                run_columns(&row.host),
                run_columns(&row.what),
            ]
        }))
    }

    /// From each row's ENV, HOST and WHAT widths.
    fn measure(rows: impl Iterator<Item = [usize; 3]>) -> ColumnWidths {
        let (mut env, mut host, mut what) = (0, 0, 0);
        for [row_env, row_host, row_what] in rows {
            env = env.max(row_env);
            host = host.max(row_host);
            what = what.max(row_what);
        }
        ColumnWidths {
            env: (env > 0).then(|| env.max(columns(TITLES[0]))),
            host: host.max(columns(TITLES[1])),
            what,
        }
    }
}

pub(crate) fn width(text: &str) -> u16 {
    u16::try_from(columns(text)).unwrap_or(u16::MAX)
}

/// The cells ratatui draws `text` in: a cell or two for each cluster of characters, which is not
/// what `Line::width` says of an Arabic lam-alef or a halfwidth katakana sound mark.
pub(crate) fn columns(text: &str) -> usize {
    if text.bytes().all(|byte| matches!(byte, b' '..=b'~')) {
        return text.len();
    }
    clusters(text).map(|(_, cells)| cells).sum()
}

fn clusters(text: &str) -> impl Iterator<Item = (String, usize)> {
    let span = Span::raw(text);
    let clusters: Vec<_> = span
        .styled_graphemes(Style::default())
        .map(|cluster| {
            let cells = usize::from(cluster.symbol.cell_width());
            (cluster.symbol.to_owned(), cells)
        })
        .collect();
    clusters.into_iter()
}

/// `text` for the picker's screen: [`printable`], without the emoji variation selector. Terminals
/// disagree on whether `⚠` with it is one column or two, and in those that say two ratatui draws
/// the rest of the line a column off.
pub(crate) fn drawable(text: &str) -> String {
    printable(text).replace('\u{fe0f}', "")
}

pub(crate) fn drawable_runs(runs: &[Run]) -> Vec<(String, bool)> {
    let text: String = runs.iter().map(|run| run.text).collect();
    let mut ends = runs.iter().scan(0, |end, run| {
        *end += drawable(run.text).len();
        Some((*end, run.matched))
    });
    let mut run = ends.next();
    let mut at = 0;
    let mut out: Vec<(String, bool)> = Vec::new();
    for (cluster, _) in clusters(&drawable(&text)) {
        let end = at + cluster.len();
        let mut matched = false;
        while let Some((run_end, run_matched)) = run {
            matched |= run_matched && at < run_end;
            if run_end > end {
                break;
            }
            at = run_end;
            run = ends.next();
            if run_end == end {
                break;
            }
        }
        at = end;
        match out.last_mut() {
            Some((text, same)) if *same == matched => text.push_str(&cluster),
            _ => out.push((cluster, matched)),
        }
    }
    out
}

pub(crate) fn tail(text: &str, room: usize) -> &str {
    let clusters: Vec<_> = clusters(text).collect();
    let mut from = text.len();
    let mut used = 0;
    for (cluster, cells) in clusters.iter().rev() {
        used += cells;
        if used > room {
            break;
        }
        from -= cluster.len();
    }
    &text[from..]
}

pub(crate) fn run_columns(runs: &[Run]) -> usize {
    runs.iter().map(|run| columns(run.text)).sum()
}

/// `text` in lines of at most `width` columns, broken at a space where one fits and inside a word
/// only when the word alone is wider. The spaces at a break are dropped. A character wider than
/// `width` gets a line of its own.
pub fn wrap(text: &str, width: usize) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = text;
    while columns(rest) > width {
        let mut used = 0;
        let mut space = None;
        let mut cut = rest.len();
        for (at, c) in rest.char_indices() {
            let cells = columns(&rest[at..at + c.len_utf8()]);
            if c == ' ' && at > 0 {
                space = Some(at);
            }
            if used + cells > width {
                cut = at;
                break;
            }
            used += cells;
        }
        let at = match (space, cut) {
            (Some(space), _) => space,
            (None, 0) => rest.chars().next().map_or(rest.len(), char::len_utf8),
            (None, cut) => cut,
        };
        let (line, next) = rest.split_at(at);
        lines.push(line.trim_end_matches(' '));
        rest = next.trim_start_matches(' ');
    }
    if !rest.is_empty() || lines.is_empty() {
        lines.push(rest);
    }
    lines
}

pub(crate) fn fit<'a>(runs: &[Run<'a>], limit: usize) -> Vec<Run<'a>> {
    let parts: Vec<_> = runs.iter().map(|run| (run.text, run.matched)).collect();
    fit_parts(&parts, limit, false)
        .into_iter()
        .map(|(text, matched)| Run { text, matched })
        .collect()
}

/// `text` as one run, cut to `limit` columns with an ellipsis.
pub(crate) fn cut(text: &str, limit: usize) -> String {
    let whole = Run {
        text,
        matched: false,
    };
    fit(&[whole], limit).iter().map(|run| run.text).collect()
}

pub(crate) fn fit_parts<'a, T: Copy>(
    parts: &[(&'a str, T)],
    limit: usize,
    plain: T,
) -> Vec<(&'a str, T)> {
    if parts.iter().map(|(text, _)| columns(text)).sum::<usize>() <= limit {
        return parts.to_vec();
    }
    let Some(budget) = limit.checked_sub(columns(CUT)) else {
        return Vec::new();
    };
    let mut kept = Vec::new();
    let mut used = 0;
    'parts: for &(text, tag) in parts {
        let mut end = 0;
        for (cluster, cells) in clusters(text) {
            let start = end;
            end += cluster.len();
            if used + cells > budget {
                if start > 0 {
                    kept.push((&text[..start], tag));
                }
                break 'parts;
            }
            used += cells;
        }
        kept.push((text, tag));
    }
    kept.push((CUT, plain));
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_hides_when_empty_and_titles_set_the_minimum() {
        assert_eq!(
            ColumnWidths::of([]),
            ColumnWidths {
                env: None,
                host: 4,
                what: 0,
            },
            "HOST is never narrower than its title"
        );
    }

    #[test]
    fn fit_cuts_on_display_width_and_keeps_runs_whole_or_cut_cleanly() {
        let run = |text, matched| Run { text, matched };
        let plain = |text| [run(text, false)];
        assert_eq!(fit(&plain("abcdef"), 6), plain("abcdef"));
        assert_eq!(
            fit(&plain("abcdef"), 5),
            [run("abcd", false), run(CUT, false)]
        );
        assert_eq!(fit(&plain("abcdef"), 1), [run(CUT, false)]);
        assert!(fit(&plain("abcdef"), 0).is_empty());

        let runs = [run("ab", false), run("cdef", true), run("gh", false)];
        assert_eq!(
            fit(&runs, 5),
            [run("ab", false), run("cd", true), run(CUT, false)],
            "a cut run keeps its match"
        );
        assert_eq!(fit(&runs, 3), [run("ab", false), run(CUT, false)]);
        assert_eq!(fit(&runs, 8), runs);
        assert_eq!(
            fit(&runs, 7),
            [run("ab", false), run("cdef", true), run(CUT, false)]
        );

        assert_eq!(
            fit(&plain("a — b"), 4),
            [run("a —", false), run(CUT, false)],
            "an em dash is one column and three bytes"
        );
        assert_eq!(
            fit(&plain("日本語です"), 6),
            [run("日本", false), run(CUT, false)],
            "a wide char that does not fit is dropped, not split"
        );
        assert_eq!(
            fit(&plain("日本語です"), 7),
            [run("日本語", false), run(CUT, false)]
        );
        assert_eq!(fit(&plain("日本語です"), 10), plain("日本語です"));
        assert_eq!(
            fit(&plain("สวัสดี"), 3),
            [run("สวั", false), run(CUT, false)],
            "a combining mark stays with its base"
        );
        assert_eq!(fit(&plain("สวัสดี"), 4), plain("สวัสดี"));
    }

    #[test]
    fn wrap_breaks_at_spaces_and_inside_a_word_only_when_it_must() {
        assert_eq!(wrap("one two three", 13), ["one two three"]);
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("one two three", 6), ["one", "two", "three"]);
        assert_eq!(
            wrap("one two", 3),
            ["one", "two"],
            "a space at the edge is dropped"
        );
        assert_eq!(
            wrap("a/very/long/path end", 6),
            ["a/very", "/long/", "path", "end"]
        );
        assert_eq!(wrap("", 10), [""], "an empty text is one empty line");
        assert_eq!(
            wrap("abc", 0),
            ["a", "b", "c"],
            "always one character a line"
        );
        assert_eq!(
            wrap("日本語 です", 4),
            ["日本", "語", "です"],
            "a wide character that does not fit moves to the next line"
        );
        assert_eq!(wrap("日本", 1), ["日", "本"]);
        assert_eq!(
            wrap("สวัสดี ok", 4),
            ["สวัสดี", "ok"],
            "a combining mark stays with its base"
        );
        for width in 1..=20 {
            for line in wrap(
                "TERM is not set, colour off (stdout is not a terminal)",
                width,
            ) {
                assert!(columns(line) <= width, "{width}: {line:?}");
                assert!(!line.starts_with(' ') && !line.ends_with(' '), "{line:?}");
            }
        }
    }

    #[test]
    fn fit_parts_keeps_each_parts_tag_and_ends_in_a_plain_cut() {
        let parts = [
            ("→", 1),
            (" ", 0),
            ("ubuntu@host", 0),
            (" via ", 1),
            ("bastion", 0),
        ];
        assert_eq!(fit_parts(&parts, 40, 0), parts);
        assert_eq!(
            fit_parts(&parts, 17, 0),
            [("→", 1), (" ", 0), ("ubuntu@host", 0), (" vi", 1), (CUT, 0)],
            "a cut part keeps its tag; the cut is plain"
        );
        assert_eq!(fit_parts(&parts, 3, 0), [("→", 1), (" ", 0), (CUT, 0)]);
        assert_eq!(fit_parts(&parts, 1, 0), [(CUT, 0)]);
        assert!(fit_parts(&parts, 0, 0).is_empty());
    }
}
