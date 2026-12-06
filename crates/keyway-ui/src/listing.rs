use keyway_core::{Row, Run};

use crate::color::ColorConfig;
use crate::text::{ColumnWidths, TITLES, fit, run_columns};

const INDENT: &str = "  ";
const GAP: &str = "  ";

/// The hosts as an aligned table for a terminal: a 2-space indent, 2 spaces between columns and
/// a muted header. ENV disappears when no host has one. WHAT is cut with `…` to `width`, and no
/// line ends in a space. ENV and WHAT are muted and matched letters are bold, as in the picker.
pub fn hosts(rows: &[Row], width: usize, colors: ColorConfig) -> String {
    let ColumnWidths { env, host, .. } = ColumnWidths::of_rows(rows);
    let taken = INDENT.len() + env.map_or(0, |env| env + GAP.len()) + host + GAP.len();
    let room = width.saturating_sub(taken);

    let line = |env_runs: &[Run], host_runs: &[Run], what: &[Run], muted_host: bool| {
        let mut line = String::from(INDENT);
        if let Some(env_width) = env {
            line.push_str(&cell(env_runs, true, colors));
            line.push_str(&fill(env_runs, env_width));
            line.push_str(GAP);
        }
        line.push_str(&cell(host_runs, muted_host, colors));
        if !what.is_empty() {
            line.push_str(&fill(host_runs, host));
            line.push_str(GAP);
            line.push_str(&cell(what, true, colors));
        }
        line
    };

    let title = |text| {
        [Run {
            text,
            matched: false,
        }]
    };
    let mut out = line(
        &title(TITLES[0]),
        &title(TITLES[1]),
        &title(TITLES[2]),
        true,
    );
    out.push('\n');
    for row in rows {
        out.push_str(&line(&row.env, &row.host, &fit(&row.what, room), false));
        out.push('\n');
    }
    out
}

/// `runs` the way the picker draws a cell: a matched run is bold and never dim, and the rest is
/// muted when `muted`.
fn cell(runs: &[Run], muted: bool, colors: ColorConfig) -> String {
    runs.iter()
        .map(|run| match (run.matched, muted) {
            (false, false) => run.text.to_owned(),
            (false, true) => colors.muted(run.text),
            (true, true) if colors.color() => colors.muted(&colors.bold(run.text)),
            (true, _) => colors.bold(run.text),
        })
        .collect()
}

/// The spaces that pad `runs` to `width` columns.
fn fill(runs: &[Run], width: usize) -> String {
    " ".repeat(width.saturating_sub(run_columns(runs)))
}

#[cfg(test)]
mod tests {
    use insta::assert_snapshot;
    use keyway_core::{Entry, Picker, Recents};

    use super::*;

    const NONE: ColorConfig = ColorConfig::none();

    fn entries(home: &str) -> Vec<Entry> {
        let home = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(home);
        keyway_core::load(&home).unwrap().entries
    }

    fn table(home: &str, query: &str, width: usize) -> String {
        let picker = Picker::new(entries(home), query, &Recents::none());
        hosts(&picker.rows(), width, NONE)
    }

    #[test]
    fn a_table_aligns_the_columns_under_a_header() {
        assert_snapshot!("hosts_80", table("ui", "", 80));
    }

    #[test]
    fn a_narrow_terminal_cuts_what_and_keeps_the_host() {
        assert_snapshot!("hosts_40", table("ui", "", 40));
    }

    #[test]
    fn env_hides_when_no_host_has_one() {
        assert_snapshot!("hosts_flat", table("flat", "", 80));
    }

    #[test]
    fn a_query_keeps_the_pickers_order() {
        assert_snapshot!("hosts_consul", table("ui", "new consul", 80));
    }

    #[test]
    fn no_line_ends_in_a_space_at_any_width() {
        for width in 0..=120 {
            for line in table("ui", "", width).lines() {
                assert!(!line.ends_with(' '), "{width}: {line:?}");
            }
        }
    }

    #[test]
    fn colour_mutes_the_header_env_and_what_and_leaves_the_host_plain() {
        let colors = ColorConfig::new(true, false, &|_| None);
        let picker = Picker::new(entries("ui"), "", &Recents::none());
        let out = hosts(&picker.rows(), 80, colors);
        let mut lines = out.lines();
        let muted = |text: &str| format!("\x1b[38;5;245m{text}\x1b[39m");
        assert_eq!(
            lines.next().unwrap(),
            format!(
                "  {}          {}            {}",
                muted("ENV"),
                muted("HOST"),
                muted("WHAT")
            )
        );
        assert_eq!(
            lines.next().unwrap(),
            format!(
                "  {}          lab-a           {}",
                muted("LAB"),
                muted("LAB — personal VMs")
            )
        );
    }

    #[test]
    fn colour_bolds_the_letters_the_query_matched() {
        let colors = ColorConfig::new(true, false, &|_| None);
        let picker = Picker::new(entries("ui"), "con", &Recents::none());
        let out = hosts(&picker.rows(), 80, colors);
        let consul1 = out.lines().find(|line| line.contains("sul1")).unwrap();
        let muted = |text: &str| format!("\x1b[38;5;245m{text}\x1b[39m");
        assert_eq!(
            consul1,
            format!(
                "  {}  newstg-\x1b[1mcon\x1b[22msul1  {}{}",
                muted("NEW STAGING"),
                muted("\x1b[1mcon\x1b[22m"),
                muted("sul server 1 — mgmt")
            ),
            "the host's match is bold, and WHAT's is bold in the muted grey"
        );
    }

    #[test]
    fn without_hue_muted_is_dim_and_a_match_is_bold_not_dim() {
        let colors = ColorConfig::new(true, true, &|_| None);
        let picker = Picker::new(entries("ui"), "server", &Recents::none());
        let out = hosts(&picker.rows(), 80, colors);
        let row = out.lines().nth(1).unwrap();
        assert!(
            row.contains("\x1b[2mconsul \x1b[22m\x1b[1mserver\x1b[22m\x1b[2m 1 — mgmt\x1b[22m"),
            "{row:?}"
        );
    }
}
