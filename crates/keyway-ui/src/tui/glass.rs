//! A terminal as the picker's bytes leave it. `TestBackend` keeps what is under the right half of
//! a wide character and rewraps its cells on a resize; a real terminal does neither, so a frame
//! that draws only what changed can look right there and be wrong on a screen.

use std::convert::Infallible;
use std::fmt;

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::{Cell, CellWidth};
use ratatui::layout::{Position, Size};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Glass {
    pub(super) cols: u16,
    pub(super) rows: u16,
    cells: Vec<Option<Cell>>,
    pub(super) cursor: (u16, u16),
}

pub(super) fn wide(text: &str) -> u16 {
    if text.is_empty() {
        0
    } else {
        text.cell_width()
    }
}

impl Glass {
    pub(super) fn new(cols: u16, rows: u16) -> Glass {
        Glass {
            cols,
            rows,
            cells: vec![Some(Cell::default()); usize::from(cols) * usize::from(rows)],
            cursor: (0, 0),
        }
    }

    fn index(&self, x: u16, y: u16) -> usize {
        assert!(x < self.cols && y < self.rows, "{x},{y} is off the glass");
        usize::from(y) * usize::from(self.cols) + usize::from(x)
    }

    pub(super) fn at(&self, x: u16, y: u16) -> Option<&Cell> {
        self.cells[self.index(x, y)].as_ref()
    }

    pub(super) fn symbol(&self, x: u16, y: u16) -> &str {
        self.at(x, y).map_or("", Cell::symbol)
    }

    pub(super) fn text(&self, from: u16, to: u16, y: u16) -> String {
        (from..to.min(self.cols))
            .map(|x| self.symbol(x, y))
            .collect()
    }

    pub(super) fn resize(&mut self, cols: u16, rows: u16) {
        let mut next = Glass::new(cols, rows);
        for y in 0..rows.min(self.rows) {
            for x in 0..cols.min(self.cols) {
                if let Some(cell) = self.at(x, y)
                    && x + wide(cell.symbol()).max(1) <= cols
                {
                    next.put(x, y, cell);
                }
            }
        }
        next.cursor = (self.cursor.0.min(cols - 1), self.cursor.1.min(rows - 1));
        *self = next;
    }

    /// Half of a wide character cannot stay when the other half is drawn over.
    fn put(&mut self, x: u16, y: u16, cell: &Cell) {
        let width = wide(cell.symbol()).max(1);
        assert!(
            x + width <= self.cols,
            "{:?} at {x},{y} is cut in half by the edge",
            cell.symbol()
        );
        for x in x..x + width {
            let mut head = x;
            while self.at(head, y).is_none() {
                head -= 1;
            }
            let mut end = head + 1;
            while end < self.cols && self.at(end, y).is_none() {
                end += 1;
            }
            for x in head..end {
                let index = self.index(x, y);
                self.cells[index] = Some(Cell::default());
            }
        }
        for x in x..x + width {
            let index = self.index(x, y);
            self.cells[index] = None;
        }
        let index = self.index(x, y);
        self.cells[index] = Some(cell.clone());
    }
}

impl fmt::Display for Glass {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        for y in 0..self.rows {
            writeln!(out, "{y:>2}|{}|", self.text(0, self.cols, y))?;
        }
        write!(out, "cursor {:?}", self.cursor)
    }
}

impl Backend for Glass {
    type Error = Infallible;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Infallible>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        // As crossterm's backend: the cursor moves only to a cell that does not follow the last
        // one, so what is printed after a wide character lands where the character ended.
        let mut last = None;
        let mut pen = 0;
        for (x, y, cell) in content {
            if last != x.checked_sub(1).map(|before| (before, y)) {
                pen = x;
            }
            self.put(pen, y, cell);
            pen += wide(cell.symbol()).max(1);
            last = Some((x, y));
        }
        Ok(())
    }

    fn hide_cursor(&mut self) -> Result<(), Infallible> {
        Ok(())
    }

    fn show_cursor(&mut self) -> Result<(), Infallible> {
        Ok(())
    }

    fn get_cursor_position(&mut self) -> Result<Position, Infallible> {
        Ok(self.cursor.into())
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Infallible> {
        let Position { x, y } = position.into();
        self.cursor = (x, y);
        Ok(())
    }

    fn clear(&mut self) -> Result<(), Infallible> {
        self.cells.fill(Some(Cell::default()));
        Ok(())
    }

    fn clear_region(&mut self, region: ClearType) -> Result<(), Infallible> {
        let from = match region {
            ClearType::All => 0,
            ClearType::AfterCursor => self.index(self.cursor.0, self.cursor.1),
            other => unimplemented!("the picker never clears {other:?}"),
        };
        self.cells[from..].fill(Some(Cell::default()));
        Ok(())
    }

    fn size(&self) -> Result<Size, Infallible> {
        Ok(Size::new(self.cols, self.rows))
    }

    fn window_size(&mut self) -> Result<WindowSize, Infallible> {
        Ok(WindowSize {
            columns_rows: self.size()?,
            pixels: Size::default(),
        })
    }

    fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}
