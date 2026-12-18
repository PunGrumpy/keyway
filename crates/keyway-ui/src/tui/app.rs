use std::io;
use std::time::Duration;

use crossterm::event::{self, Event};
use keyway_core::{Outcome, Picker, Previews, Surface};

use super::input;
use super::plan::Space;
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
    let mut space = Space::detect();
    let mut tty = Tty::enter(screen.plan(space, picker), surface)?;
    let outcome = events(&mut tty, &mut space, screen, picker, previews);
    tty.leave()?;
    outcome
}

fn events(
    tty: &mut Tty,
    space: &mut Space,
    screen: &Screen,
    picker: &mut Picker,
    previews: &mut Previews,
) -> io::Result<Outcome> {
    let mut stale = true;
    loop {
        if stale {
            let plan = screen.plan(*space, picker);
            tty.fit(plan)?;
            let selected = picker.selected().cloned();
            let slot = selected.as_ref().map(|host| previews.fetch(host));
            tty.draw(|frame| screen.draw(frame, picker, slot, plan))?;
        }

        // `busy` reads no reply, so one that lands after the frame keeps the short poll until
        // `changed` reads it, and only a reply or input draws again.
        let timeout = if previews.busy() {
            BUSY_POLL
        } else {
            IDLE_POLL
        };
        if !event::poll(timeout)? {
            stale = previews.changed();
            continue;
        }
        stale = true;
        // A paste is one frame, and a window drag is one resize, to the last size.
        loop {
            match event::read()? {
                Event::Key(event) => {
                    if let Some(outcome) = input::key(event).and_then(|key| picker.handle(key)) {
                        return Ok(outcome);
                    }
                }
                Event::Paste(text) => picker.paste(&text),
                Event::Resize(cols, rows) => {
                    *space = Space::reported(cols, rows);
                    // A key later in this batch pages the help and the list by the new size, not
                    // the one drawn.
                    let plan = screen.plan(*space, picker);
                    picker.fit_help(plan.room);
                    picker.follow(usize::from(plan.list));
                }
                _ => {}
            }
            if !event::poll(Duration::ZERO)? {
                break;
            }
        }
    }
}
