use std::io;
use std::time::Duration;

use crossterm::event::{self, Event};
use keyway_core::{Outcome, Picker, Previews, Surface};
use ratatui::Terminal;
use ratatui::backend::Backend;

use super::input;
use super::plan::{Plan, Space};
use super::screen::Screen;
use super::terminal::Tty;

const BUSY_POLL: Duration = Duration::from_millis(4);
const IDLE_POLL: Duration = Duration::from_secs(3600);

/// Draws on `surface` and leaves its alternate screen before returning: `exec` or the printed
/// host comes after this.
pub fn run(
    screen: &Screen,
    picker: &mut Picker,
    previews: &mut Previews,
    surface: Surface,
) -> io::Result<Outcome> {
    let mut app = App::new(Space::detect(), screen, picker, previews);
    let mut tty = Tty::enter(app.space, surface)?;
    let outcome = events(&mut tty, &mut app);
    tty.leave()?;
    outcome
}

fn events(tty: &mut Tty, app: &mut App) -> io::Result<Outcome> {
    // The first poll is what starts listening for a resize, so the size read before it may be
    // out of date and no event would say so.
    event::poll(Duration::ZERO)?;
    app.fit(Space::detect());
    loop {
        if app.stale {
            tty.draw(|terminal| app.draw(terminal))?;
        }

        // `busy` reads no reply, so one that lands after the frame keeps the short poll until
        // `changed` reads it, and only a reply or input draws again.
        let timeout = if app.previews.busy() {
            BUSY_POLL
        } else {
            IDLE_POLL
        };
        if !event::poll(timeout)? {
            app.idle();
            continue;
        }
        // A paste is one frame, and a window drag is one resize, to the last size.
        loop {
            if let Some(outcome) = app.apply(event::read()?) {
                return Ok(outcome);
            }
            if !event::poll(Duration::ZERO)? {
                break;
            }
        }
        // crossterm loses the resize that arrives together with a key.
        let size = Space::detect();
        if size != app.space {
            app.fit(size);
        }
    }
}

pub(super) struct App<'a> {
    space: Space,
    screen: &'a Screen,
    pub(super) picker: &'a mut Picker,
    pub(super) previews: &'a mut Previews,
    pub(super) stale: bool,
    resized: bool,
}

impl<'a> App<'a> {
    pub(super) fn new(
        space: Space,
        screen: &'a Screen,
        picker: &'a mut Picker,
        previews: &'a mut Previews,
    ) -> App<'a> {
        App {
            space,
            screen,
            picker,
            previews,
            stale: true,
            resized: false,
        }
    }

    pub(super) fn plan(&self) -> Plan {
        self.screen.plan(self.space, self.picker)
    }

    /// One frame. A resize clears the screen and draws every cell again, even one back to the
    /// size drawn last: the terminal dropped what did not fit in between.
    pub(super) fn draw<B: Backend>(&mut self, terminal: &mut Terminal<B>) -> Result<(), B::Error> {
        if self.resized {
            terminal.resize(self.space.area())?;
            self.resized = false;
        }
        let plan = self.plan();
        let selected = self.picker.selected().cloned();
        let slot = selected.as_ref().map(|host| self.previews.fetch(host));
        terminal.draw(|frame| self.screen.draw(frame, self.picker, slot, plan))?;
        self.picker.drawn();
        self.stale = false;
        Ok(())
    }

    fn fit(&mut self, space: Space) {
        self.space = space;
        self.resized = true;
    }

    pub(super) fn idle(&mut self) {
        self.stale = self.previews.changed();
    }

    pub(super) fn apply(&mut self, event: Event) -> Option<Outcome> {
        self.stale = true;
        match event {
            Event::Key(event) => return input::key(event).and_then(|key| self.picker.handle(key)),
            Event::Paste(text) => self.picker.paste(&text),
            Event::Resize(cols, rows) => {
                self.fit(Space::reported(cols, rows));
                // A key later in this batch pages the help and the list by the new size, not
                // the one drawn.
                let plan = self.plan();
                self.picker.fit_help(plan.room);
                self.picker.follow(usize::from(plan.list));
            }
            _ => {}
        }
        None
    }
}
