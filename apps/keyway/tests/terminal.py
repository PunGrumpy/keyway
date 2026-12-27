"""The picker gives the terminal back on every way out and takes it again after a stop. When a person
leaves it, no process stays.

    terminal.py KEYWAY [FILTER] [--trapping OTHER]

OTHER is the same keyway made to trap on F9.
"""

import argparse
import functools
import os
import pathlib
import signal
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import picker  # noqa: E402
from picker import CLEAR, ENTER, ESC, Wrong  # noqa: E402

SSH = picker.SSH.replace("exit 5", 'read -r line; echo "read $line"\nexit 5')
F9 = b"\x1b[20~"
CAUGHT = " after a parent that caught signals"
PLACEHOLDER = "Search host, ENV or what"


def wants(wanted, got):
    if wanted != got:
        raise Wrong(f"wanted {wanted!r}, got {got!r}")


def opened(session, slow):
    session.shows("resolving" if slow else PLACEHOLDER)
    wants(["the alternate screen", "marked pastes", "other modes"], session.left_behind())
    if slow:
        session.until("a running ssh -G", lambda: previews(session))


def previews(session):
    """The `ssh -G` that keyway started and that still run."""
    started, running = session.home / "previews", []
    for pid in started.read_text().split() if started.exists() else []:
        try:
            os.kill(int(pid), 0)
            running.append(pid)
        except ProcessLookupError:
            pass
    return running


def given_back(session):
    end = time.monotonic() + 2
    while session.left_behind() and time.monotonic() < end:
        session.pump(0.005)
    wants([], session.left_behind())


def nothing_left(session):
    given_back(session)
    session.until("no ssh -G left", lambda: not previews(session), patience=2)


def ends_by(sig):
    def check(session, slow):
        opened(session, slow)
        session.signal(sig)
        session.ends(-sig)
        given_back(session)

    return check


def leaves_with(key):
    def check(session, slow):
        opened(session, slow)
        session.send(key)
        session.ends(130)
        nothing_left(session)

    return check


def stops(resized):
    def check(session, slow):
        opened(session, slow)
        first = "slowpoke" if slow else "web"
        session.send(first[:1].encode())
        session.shows(f"  {first[:1]}   ")
        for size in [(70, 20), (80, 24)]:
            session.signal(signal.SIGTSTP)
            session.until("a stop", lambda: session.ended() or session.stopped)
            given_back(session)
            if resized:
                session.step(("size", *size))
            session.go_on()
            session.shows("Connect")
            session.shows("╰")
        session.send(CLEAR + b"db")
        session.shows("db   ")
        session.send(b"\x03")
        session.ends(130)
        nothing_left(session)

    return check


def suspend_key(session, _):
    """In raw mode ctrl+z is a key, and one that does nothing."""
    opened(session, False)
    session.send(b"\x1a")
    session.until("a tenth of a second", functools.partial(session.quiet, 0.1))
    wants((None, False), (session.stopped, session.ended()))
    session.shows(PLACEHOLDER)


def hands_over(session, slow):
    """What is typed before ssh reads is for ssh, which starts on the terminal as it was."""
    opened(session, slow)
    session.send(ENTER)
    said = lambda: "".join(cell[0] for cell in session.words())
    session.until("the command", lambda: "ssh -- " in said())
    given_back(session)
    session.send(b"to ssh\n")
    session.ends(5)
    nothing_left(session)
    host = "slowpoke" if slow else "web"
    lines = [line for line in said().splitlines() if line != "to ssh"]
    wants([f"> ssh -- {host}", "terminal: echo icanon icrnl isig opost", f"ssh -- {host}", "read to ssh"], lines)


def traps(session, slow):
    opened(session, slow)
    session.screen.trapped = b""
    session.send(F9)
    session.until("the end", session.ended)
    if session.code == 0:
        raise Wrong("wanted a failure, got exit code 0")
    given_back(session)
    if b"trap" not in session.screen.reason:
        raise Wrong(f"wanted the trap's reason, got {session.screen.reason!r}")


class TrappedScreen(picker.Screen):
    """std writes why it trapped before it gives the screen back, over the picker."""

    trapped = None
    reason = b""

    def feed(self, data):
        if self.trapped is not None:
            self.trapped += data
            self.reason, end, data = self.trapped.partition(picker.LINK_END)
            if not end:
                return
            self.trapped = None
        super().feed(data)


def cases(given):
    checks = [(sig.name, ends_by(sig)) for sig in picker.SIGNALS]
    checks += [("ctrl+c", leaves_with(b"\x03")), ("esc", leaves_with(ESC))]
    checks += [("a stop and fg", stops(False)), ("a new size while stopped", stops(True)), ("enter", hands_over)]
    if given.trapping:
        checks.append(("a trap", traps))
    out = [(name, check, False) for name, check in checks]
    out += [(f"{name} while ssh -G runs", check, True) for name, check in checks]
    if sys.platform == "darwin":
        out += [(name + CAUGHT, check, False) for name, check in checks]
    return [case for case in [*out, ("the key ctrl+z", suspend_key, False)] if given.filter in case[0]]


def attempt(given, where, bin_dir, at):
    name, check, slow = cases(given)[at]
    binary = given.trapping if check is traps else given.keyway
    game = picker.Game(picker.hosts(("", "slowpoke" if slow else "web"), ("", "db")))
    try:
        with picker.Session(pathlib.Path(binary).resolve(), where, game, bin_dir, name.endswith(CAUGHT)) as session:
            if check is traps:
                session.screen = TrappedScreen(80, 24)
            check(session, slow)
    except (Wrong, OSError) as why:
        return f"FAILS {name}: {why}"


def main():
    parser = argparse.ArgumentParser(prog="terminal.py")
    parser.add_argument("keyway")
    parser.add_argument("filter", nargs="?", default="", help="only the ways out with this in their name")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--trapping", metavar="OTHER", help="a keyway that traps on F9")
    given = parser.parse_args()
    signal.signal(signal.SIGCHLD, signal.SIG_DFL)
    count = len(cases(given))
    started = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="keyway-terminal-", ignore_cleanup_errors=True) as where:
        where = pathlib.Path(where).resolve()
        with picker.workers(given.jobs) as pool:
            work = functools.partial(attempt, given, where, picker.fake_ssh(where, SSH))
            failed = [why for why in pool.map(work, range(count)) if why]
    print("\n".join([*failed, f"{count} ways out in {time.monotonic() - started:.0f} s, {len(failed)} fail"]))
    return 1 if failed or not count else 0


if __name__ == "__main__":
    sys.exit(main())
