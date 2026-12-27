use keyway_core::{Entry, HINT_GAP, Hint, Row, Run, Slot, View, counter, hint, note, spread};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use super::ink::{Side, write};
use super::route;
use super::style::{Role, Theme};
use crate::text::{ColumnWidths, columns, cut, drawable, drawable_runs, fit, tail, width};

/// Blank columns at each side of the list, and of every other row but the help.
pub(super) const MARGIN: u16 = 1;
/// Blank columns inside the bar, before its first and after its last character.
pub(super) const PADDING: u16 = 1;
const GAP: u16 = 2;
const CURSOR: u16 = 1;
/// `now`, `59m`, `23h`, `13d`, `52w` and `99y` all fit in 4 columns.
const LAST_WIDTH: u16 = 4;
/// WHAT is left out entirely when it would keep fewer columns than this — or fewer than the
/// widest WHAT when that is shorter.
const WHAT_MIN: u16 = 8;
/// ENV is cut before HOST has fewer columns than this — or fewer than the widest HOST when that
/// is shorter.
const HOST_MIN: u16 = 8;

/// The same as `integrations/rex/keyway.lua`.
pub(super) const PLACEHOLDER: &str = "Search host, ENV or what";

#[derive(Debug)]
pub(super) struct HostTable {
    env: u16,
    host: u16,
    what: u16,
}

/// Where each column is, as columns from the left edge of the list. `inner` is what the bar holds
/// between its paddings. A column that is left out has no place.
struct Shape {
    bar: Cols,
    host: Cols,
    what: Option<Cols>,
    env: Option<Cols>,
    last: Option<Cols>,
}

/// `len` columns from column `from`.
#[derive(Clone, Copy)]
struct Cols {
    from: u16,
    len: u16,
}

impl HostTable {
    pub(super) fn new(entries: &[Entry]) -> HostTable {
        let widths = ColumnWidths::of(entries);
        let cells = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
        let host = entries
            .iter()
            .map(|entry| columns(&drawable(entry.host.as_str())))
            .max();
        HostTable {
            env: widths.env.map_or(0, cells),
            host: cells(host.unwrap_or(0).max(widths.host)),
            what: cells(widths.what),
        }
    }

    /// One row per host: HOST at the left, ENV at the right, WHAT and LAST between them.
    pub(super) fn list(&self, frame: &mut Frame, area: Rect, view: &View<'_>, theme: Theme) {
        if view.matched == 0 {
            if view.total > 0 {
                let query = drawable(view.query);
                let text = match view.suggestion {
                    Some(command) => {
                        format!("No host matches \"{query}\" \u{b7} did you mean {command}?")
                    }
                    None => format!("No host matches \"{query}\""),
                };
                let at = place(area, area.y, 1, Cols::inside(area.width));
                let line = span_line(theme, cut(&text, usize::from(at.width)), Role::Muted);
                write(frame, at, &line, Side::Left);
            }
            return;
        }
        let shape = self.shape(area.width, view.recents);
        for (at, row) in view.rows.iter().enumerate() {
            let y = area.y.saturating_add(u16::try_from(at).unwrap_or(u16::MAX));
            if y >= area.bottom() {
                break;
            }
            draw(frame, area, y, row, &shape, theme);
        }
    }

    /// ENV is at the far end, whole while HOST keeps `HOST_MIN` columns. Before it is LAST,
    /// before that WHAT, and HOST is what is left. WHAT is cut first when the row is narrow; LAST
    /// goes when WHAT would keep fewer than `WHAT_MIN` columns — or fewer than the widest WHAT
    /// when that is shorter — WHAT goes at fewer still, and then HOST is cut down to `HOST_MIN`.
    /// Past that ENV is cut, and in a list too narrow for both ENV goes.
    fn shape(&self, total: u16, recents: bool) -> Shape {
        let bar = Cols::of(total);
        let inner = Cols::inside(total);
        let host = self.host.min(inner.len);
        let env = self
            .env
            .min(inner.len.saturating_sub(host.min(HOST_MIN) + GAP));
        let beside_env = if env > 0 { env + GAP } else { 0 };
        let at_far = |len: u16, behind: u16| Cols {
            from: inner.from + inner.len - behind,
            len,
        };
        let last = recents
            && (inner.len - beside_env)
                .checked_sub(GAP + self.what.min(WHAT_MIN) + GAP + LAST_WIDTH)
                .is_some_and(|room| host <= room);
        let right = inner.from + inner.len - beside_env - if last { LAST_WIDTH + GAP } else { 0 };
        let from = inner.from + host + GAP;
        let what = right.saturating_sub(from);
        Shape {
            bar,
            host: Cols {
                from: inner.from,
                len: host.min(inner.len.saturating_sub(beside_env)),
            },
            what: (what >= WHAT_MIN.min(self.what)).then_some(Cols { from, len: what }),
            env: (env > 0).then(|| at_far(env, env)),
            last: last.then(|| at_far(LAST_WIDTH, beside_env + LAST_WIDTH)),
        }
    }
}

impl Cols {
    fn of(total: u16) -> Cols {
        Cols {
            from: MARGIN,
            len: total.saturating_sub(2 * MARGIN),
        }
    }

    /// What is left of `total` columns inside the margin and the padding.
    fn inside(total: u16) -> Cols {
        let bar = Cols::of(total);
        Cols {
            from: bar.from + PADDING,
            len: bar.len.saturating_sub(2 * PADDING),
        }
    }
}

fn place(area: Rect, y: u16, lines: u16, columns: Cols) -> Rect {
    let x = area.x.saturating_add(columns.from);
    Rect::new(x, y, columns.len, lines).intersection(area)
}

fn span_line(theme: Theme, text: String, role: Role) -> Line<'static> {
    Line::from(theme.span(text, role))
}

/// HOST, WHAT, LAST and ENV on one line. The selected row is the bar across them all.
fn draw(frame: &mut Frame, area: Rect, y: u16, row: &Row<'_>, shape: &Shape, theme: Theme) {
    let (text, context) = if row.selected {
        let bar = place(area, y, 1, shape.bar);
        frame.buffer_mut().set_style(bar, theme.style(Role::Bar));
        (Role::Bar, Role::Bar)
    } else {
        (Role::Fg, Role::Muted)
    };
    let at = |columns| place(area, y, 1, columns);
    let host = cells(theme, &row.host, shape.host, text);
    write(frame, at(shape.host), &host, Side::Left);
    if let Some(columns) = shape.what {
        let what = cells(theme, &row.what, columns, context);
        write(frame, at(columns), &what, Side::Left);
    }
    if let Some(columns) = shape.last {
        let last = theme.span(row.last, context);
        write(frame, at(columns), &Line::from(last), Side::Right);
    }
    if let Some(columns) = shape.env {
        let env = cells(theme, &row.env, columns, context);
        write(frame, at(columns), &env, Side::Right);
    }
}

fn cells(theme: Theme, runs: &[Run<'_>], columns: Cols, role: Role) -> Line<'static> {
    let whole = drawable_runs(runs);
    let runs: Vec<_> = whole
        .iter()
        .map(|(text, matched)| Run {
            text,
            matched: *matched,
        })
        .collect();
    theme.cell(&fit(&runs, usize::from(columns.len)), role)
}

/// The prompt row is a strip with the same margin at each side as the selection bar. On it, one
/// column in, is the query, or the placeholder while the query is empty, and the host count at
/// the right end. The count goes when the query — or, with an empty filter, the placeholder —
/// would not keep the cursor's cell and a two-column gap before it.
pub(super) fn prompt_row(
    frame: &mut Frame,
    area: Rect,
    view: &View<'_>,
    theme: Theme,
    aside: Option<&str>,
) {
    let strip = Rect::new(
        area.x.saturating_add(MARGIN),
        area.y,
        area.width.saturating_sub(2 * MARGIN),
        area.height,
    )
    .intersection(area);
    frame
        .buffer_mut()
        .set_style(strip, theme.style(Role::Field));

    let query = drawable(view.query);
    let right = match aside {
        Some(aside) => {
            let room = if view.rows.is_empty() {
                strip.width.saturating_sub(PADDING)
            } else {
                strip.width.saturating_sub(PADDING + CURSOR + GAP + PADDING) / 2
            };
            let text = cut(&drawable(aside), usize::from(room));
            (!text.is_empty()).then_some((text, Role::Typed))
        }
        None => {
            let text = counter(view);
            let typed = if query.is_empty() {
                PLACEHOLDER
            } else {
                &query
            };
            let room = usize::from(strip.width)
                > usize::from(PADDING + GAP + PADDING) + columns(&text) + columns(typed);
            room.then_some((text, Role::Placeholder))
        }
    };
    let trailing = right
        .as_ref()
        .map_or(0, |(text, _)| width(text) + PADDING + GAP);
    let input = Rect::new(
        strip.x.saturating_add(PADDING),
        strip.y,
        strip.width.saturating_sub(PADDING + trailing),
        1,
    )
    .intersection(strip);
    if let Some((text, role)) = right {
        let at = Rect::new(
            strip.right().saturating_sub(PADDING + width(&text)),
            strip.y,
            width(&text),
            1,
        )
        .intersection(strip);
        write(frame, at, &span_line(theme, text, role), Side::Left);
    }
    let typed = tail(&query, usize::from(input.width.saturating_sub(1)));
    if query.is_empty() {
        let text = PLACEHOLDER.to_owned();
        let line = span_line(theme, text, Role::Placeholder);
        write(frame, input, &line, Side::Left);
    } else {
        frame
            .buffer_mut()
            .set_style(input, theme.style(Role::Typed));
        let line = span_line(theme, typed.to_owned(), Role::Typed);
        write(frame, input, &line, Side::Left);
    }
    let cursor = input.x.saturating_add(width(typed));
    let last = area.right().saturating_sub(1);
    frame.set_cursor_position((cursor.min(last), input.y));
}

pub(super) fn note_row(frame: &mut Frame, area: Rect, view: &View<'_>, theme: Theme) {
    if let Some(note) = note(view) {
        let at = place(area, area.y, 1, Cols::inside(area.width));
        let text = cut(&drawable(&note), usize::from(at.width));
        write(frame, at, &span_line(theme, text, Role::Fg), Side::Left);
    }
}

/// Where the selected host goes at the left of the row, and `Keys ?`, `Quit esc` and `Connect ↵`
/// at its right: a label, then its key in a keycap. The route takes the columns the caps leave.
pub(super) fn hint_row(
    frame: &mut Frame,
    area: Rect,
    view: &View<'_>,
    theme: Theme,
    slot: Option<&Slot>,
) {
    let inside = Rect::new(
        area.x.saturating_add(MARGIN),
        area.y,
        area.width.saturating_sub(2 * MARGIN),
        area.height,
    )
    .intersection(area);
    let Hint { caps } = hint(view, usize::from(inside.width));
    let route = slot.and_then(route::text);
    if let Some((text, role)) = route {
        let room = inside
            .width
            .saturating_sub(PADDING + GAP + u16::try_from(spread(&caps)).unwrap_or(u16::MAX));
        let at = Rect::new(inside.x.saturating_add(PADDING), inside.y, room, 1).intersection(area);
        let line = span_line(theme, cut(&drawable(&text), usize::from(at.width)), role);
        write(frame, at, &line, Side::Left);
    }
    let gap = " ".repeat(HINT_GAP);
    let mut spans = Vec::new();
    for (at, cap) in caps.iter().enumerate() {
        if at > 0 {
            spans.push(theme.span(gap.clone(), Role::Fg));
        }
        spans.push(theme.span(cap.label, Role::Muted));
        spans.push(theme.span(format!(" {} ", cap.key), Role::Keycap));
    }
    frame.render_widget(Line::from(spans).right_aligned(), inside);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::testing::entries;

    #[test]
    fn widths_count_display_columns_not_chars() {
        let table = HostTable::new(&entries("ui"));
        assert_eq!((table.env, table.host, table.what), (11, 14, 22));
    }

    fn table(env: u16, host: u16) -> HostTable {
        HostTable { env, host, what: 0 }
    }

    #[test]
    fn a_short_host_stays_whole_beside_a_long_env() {
        // 40 wide: 36 inside the margin and padding, the first of them at column 2.
        let shape = table(60, 5).shape(40, false);
        let env = shape.env.map(|env| (env.from, env.len));
        assert_eq!(
            ((shape.host.from, shape.host.len), env),
            ((2, 5), Some((9, 29)))
        );
    }

    #[test]
    fn a_giant_host_and_env_stay_inside_the_list_without_overlap() {
        for total in [0, 9, 14, u16::MAX] {
            let shape = table(u16::MAX, u16::MAX).shape(total, true);
            let end = |cols: Cols| u32::from(cols.from) + u32::from(cols.len);
            let right = end(Cols::inside(total));
            assert!(end(shape.host) <= right, "{total}");
            if let Some(env) = shape.env {
                assert!(
                    end(shape.host) + u32::from(GAP) <= u32::from(env.from),
                    "{total}"
                );
                assert!(end(env) <= right, "{total}");
            }
        }
    }
}
