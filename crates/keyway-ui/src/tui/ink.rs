//! Text from the config, ssh or the keyboard, cell by cell. ratatui's own `Line` measures a whole
//! span but draws it a cluster at a time, and the two disagree on an Arabic lam-alef and on a
//! halfwidth katakana sound mark, so a name with one lost its end.

use ratatui::Frame;
use ratatui::buffer::CellWidth;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Left,
    Right,
}

pub(super) fn write(frame: &mut Frame, area: Rect, line: &Line<'_>, side: Side) {
    let buffer = frame.buffer_mut();
    let area = area.intersection(buffer.area);
    if area.is_empty() {
        return;
    }
    let mut letters: Vec<(String, Style)> = Vec::new();
    let mut joins = false;
    for cluster in line.styled_graphemes(Style::default()) {
        let mark = cluster.symbol.cell_width() == 0;
        match letters.last_mut() {
            Some((letter, _)) if mark || joins => letter.push_str(cluster.symbol),
            _ => letters.push((cluster.symbol.to_owned(), cluster.style)),
        }
        joins = mark && (joins || letters.len() == 1 && letters[0].0.cell_width() == 0);
    }
    let cells: usize = letters
        .iter()
        .map(|(letter, _)| usize::from(letter.cell_width()))
        .sum();
    let mut x = match side {
        Side::Left => area.x,
        Side::Right => {
            area.x
                + area
                    .width
                    .saturating_sub(u16::try_from(cells).unwrap_or(u16::MAX))
        }
    };
    for (letter, style) in letters {
        let cells = letter.cell_width().max(1);
        if cells > area.right() - x {
            break;
        }
        buffer[(x, area.y)].set_symbol(&letter).set_style(style);
        for hidden in x + 1..x + cells {
            buffer[(hidden, area.y)].reset();
        }
        x += cells;
    }
}
