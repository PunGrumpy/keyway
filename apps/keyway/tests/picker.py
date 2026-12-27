"""The picker of a real keyway on a real terminal.

    picker.py KEYWAY [FILTER]                  play the named games against their recordings
    picker.py KEYWAY [FILTER] --record         write the recordings
    picker.py KEYWAY [FILTER] --against OTHER  play named and generated games to two binaries

A recording in expected/picker is what a person sees after each step: the rows that changed, their
styles, the cursor, and at the end what the shell has. After --record, `git diff` shows what changed.

HOME is always a new temporary directory, and the first `ssh` on PATH is one this script wrote.
"""

import argparse
import concurrent.futures
import contextlib
import ctypes
import fcntl
import functools
import itertools
import json
import multiprocessing
import os
import pathlib
import random
import re
import resource
import select
import shutil
import signal
import struct
import sys
import tempfile
import termios
import time
import unicodedata

HERE = pathlib.Path(__file__).resolve().parent
RECORDINGS = HERE / "expected/picker"
QUIET = 0.012
STILL = 0.4
SILENCE = 3.0
PATIENCE = 10.0
PATIENCE_FOR_TWO = 3.0

SSH = r"""#!/bin/sh
if [ "$1" = "-V" ]; then echo "OpenSSH_9.6p1" >&2; exit 0; fi
if [ "$1" = "-G" ]; then
  echo $$ >> "$HOME/previews"
  echo "Pseudo-terminal will not be allocated because stdin is not a terminal." >&2
  case "$3" in
    *slow*) exec sleep 30 ;;
    *7*|*broken*)
      printf '/home/me/.ssh/config line 6: Bad option: \033[31m%s\n' "$3" >&2
      exit 255 ;;
    *8*) exit 3 ;;
    *9*) echo "user nobody"; exit 0 ;;
    *5*) kill -9 $$ ;;
    *a*) printf 'user ops\nhostname %s.example\nport 22\nproxyjump gate,two\nremotecommand tmux attach -t x\n' "$3" ;;
    *) printf 'hostname 192.0.2.7\nport 2222\n' ;;
  esac
  exit 0
fi
if [ -t 0 ]; then
  echo "terminal:" $(stty -a | tr ' ' '\n' | grep -Ex -- '-?(icanon|echo|isig|opost|icrnl)' | LC_ALL=C sort)
fi
printf '%s\n' "ssh $*"
exit 5
"""


# --- The terminal ------------------------------------------------------------------------------

CSI = re.compile(rb"\x1b\[(\??)([0-9;]*)([A-Za-z])")
PLAIN = (None, None, False, False, False)


def joins(before, char):
    """Whether `char` goes in the cell of the character before it."""
    if char == "\u200d":
        return True
    if before.endswith("\u200d"):
        return unicodedata.category(before[0]) == unicodedata.category(char) == "So"
    if 0x1F1E6 <= ord(char) <= 0x1F1FF and len(before) == 1 and 0x1F1E6 <= ord(before) <= 0x1F1FF:
        return True
    return unicodedata.category(char) in ("Mn", "Me", "Cf") or 0x1160 <= ord(char) <= 0x11FF


def cells(char):
    if char in "\uff9e\uff9f":
        return 1
    return 2 if unicodedata.east_asian_width(char) in "WF" or 0x1F1E6 <= ord(char) <= 0x1F1FF else 1


LINK_END = b"\x1b]8;;\x1b\\"


class Screen:
    """What the bytes of a program leave on a terminal. It knows the sequences the picker may use
    and calls any other one an error."""

    def __init__(self, cols, rows):
        self.cols, self.rows = cols, rows
        self.style = PLAIN
        self.main = self.blank()
        self.grid = self.main
        self.x = self.y = 0
        self.full = False
        self.shown = True
        self.alternate = self.pasting = self.holding = False
        self.saved = (0, 0)
        self.frames = 0
        self.after = []  # the cells printed on the shell's screen
        self.wrote = b""
        self.rest = b""
        self.error = None
        # A frame for the last size can arrive after the new one. As on a terminal, what does not
        # fit then is no error: the frame after it clears the screen. In a drag there are several.
        self.resized = self.dragged = False

    def blank(self):
        return [[(" ", PLAIN)] * self.cols for _ in range(self.rows)]

    def resize(self, cols, rows):
        old, self.cols, self.rows = self.grid, cols, rows
        self.main = self.blank()
        self.grid = self.blank() if self.alternate else self.main
        for y, line in enumerate(old[:rows]):
            self.grid[y][: min(len(line), cols)] = line[:cols]
        self.x, self.y = min(self.x, cols - 1), min(self.y, rows - 1)
        self.full = False

    def feed(self, data):
        self.wrote += data
        data = self.rest + data
        self.rest = b""
        at = 0
        while at < len(data) and not self.error:
            if data[at] == 0x1B:
                # std ends a link when it restores a terminal, whether there is one or not.
                if data.startswith(LINK_END, at):
                    at += len(LINK_END)
                    continue
                if LINK_END.startswith(data[at:]):
                    self.rest = data[at:]
                    return
                found = CSI.match(data, at)
                if not found:
                    if len(data) - at < 40 and re.fullmatch(rb"\x1b(\[[?0-9;]*)?", data[at:]):
                        self.rest = data[at:]
                        return
                    self.error = f"an escape sequence nobody asked for: {data[at:at + 12]!r}"
                    return
                self.control(*[part.decode() for part in found.groups()])
                at = found.end()
                continue
            end = data.find(b"\x1b", at)
            text = data[at : end if end >= 0 else len(data)]
            if end < 0:
                try:
                    text.decode()
                except UnicodeDecodeError as cut:
                    if cut.end == len(text) and len(text) - cut.start < 4:
                        self.rest, text = text[cut.start :], text[: cut.start]
            self.print(text.decode(errors="replace"))
            at = end if end >= 0 else len(data)

    def print(self, text):
        if not self.alternate:
            self.after += [(char, self.style) for char in text]
            return
        for char in text:
            if ord(char) < 32 or ord(char) == 127:
                self.error = f"a control character on the picker's screen: {char!r}"
                return
            line = self.grid[self.y]
            before = self.x if self.full else self.x - 1
            while before > 0 and line[before] is None:
                before -= 1
            if before >= 0 and line[before] and joins(line[before][0], char):
                line[before] = (line[before][0] + char, line[before][1])
                continue
            wide = cells(char)
            if (self.resized or self.dragged) and (self.full or self.x + wide > self.cols):
                continue
            if self.full or self.x + wide > self.cols:
                self.error = f"{char!r} at {self.x},{self.y} runs past the edge"
                return
            for x in range(self.x, self.x + wide):
                self.erase(line, x)
            line[self.x] = (char, self.style)
            line[self.x + 1 : self.x + wide] = [None] * (wide - 1)
            self.x += wide
            if self.x == self.cols:
                self.x, self.full = self.cols - 1, True

    def erase(self, line, x):
        """A wide character goes when either half is drawn over."""
        while line[x] is None:
            x -= 1
        line[x] = (" ", PLAIN)
        for after in range(x + 1, self.cols):
            if line[after] is not None:
                break
            line[after] = (" ", PLAIN)

    def control(self, private, body, final):
        args = [int(part or 0) for part in body.split(";")]
        if private and final in "hl":
            on = final == "h"
            for mode in args:
                if mode == 1049:
                    if on != self.alternate:
                        self.alternate = on
                        if on:
                            self.saved, self.grid = (self.x, self.y), self.blank()
                        else:
                            (self.x, self.y), self.grid = self.saved, self.main
                    self.full = False
                elif mode == 2004:
                    self.pasting = on
                elif mode == 2026:
                    self.frames += self.holding and not on
                    self.holding = on
                elif mode == 25:
                    self.shown = on
                else:
                    self.error = f"mode {mode}"
        elif private:
            self.error = f"a private sequence {body}{final}"
        elif final == "m":
            self.paint(args)
        elif not self.alternate:
            self.error = f"a sequence on the shell's screen: {body}{final}"
        elif final == "H":
            args += [1] * (2 - len(args))
            y, x = max(args[0], 1) - 1, max(args[1], 1) - 1
            if self.resized or self.dragged:
                x, y = min(x, self.cols - 1), min(y, self.rows - 1)
            if x >= self.cols or y >= self.rows:
                self.error = f"the cursor goes to {x},{y} on {self.cols}x{self.rows}"
                return
            self.x, self.y, self.full = x, y, False
        elif final == "J" and args[0] in (0, 2):
            self.resized = False
            for y in range(self.y if args[0] == 0 else 0, self.rows):
                from_x = self.x if args[0] == 0 and y == self.y else 0
                self.grid[y][from_x:] = [(" ", (None, self.style[1], False, False, False))] * (self.cols - from_x)
        elif final == "K" and args[0] in (0, 1, 2):
            from_x = self.x if args[0] == 0 else 0
            to_x = self.x + 1 if args[0] == 1 else self.cols
            self.grid[self.y][from_x:to_x] = [(" ", (None, self.style[1], False, False, False))] * (to_x - from_x)
        elif final in "ABCDG":
            self.error = f"not in the model: {body}{final}"
        else:
            self.error = f"a sequence the picker may not use: {body}{final}"

    def paint(self, args):
        fg, bg, bold, dim, reverse = self.style
        while args:
            code = args.pop(0)
            if code == 0:
                fg, bg, bold, dim, reverse = PLAIN
            elif code == 1:
                bold = True
            elif code == 2:
                dim = True
            elif code == 7:
                reverse = True
            elif code == 22:
                bold = dim = False
            elif code == 27:
                reverse = False
            elif code in (38, 48):
                kind = args.pop(0)
                colour = args.pop(0) if kind == 5 else self.fail(kind)
                fg, bg = (colour, bg) if code == 38 else (fg, colour)
            elif 30 <= code <= 37:
                fg = code - 30
            elif 40 <= code <= 47:
                bg = code - 40
            elif code == 39:
                fg = None
            elif code == 49:
                bg = None
            elif code == 59:
                pass  # the underline's colour, and nothing here is underlined
            else:
                self.fail(code)
        self.style = (fg, bg, bold, dim, reverse)

    def fail(self, code):
        self.error = f"SGR {code}"

    def seen(self):
        return (self.grid, (self.x, self.y), self.shown, self.alternate, self.pasting, self.error)

    def picture(self):
        lines = ["".join("" if cell is None else cell[0] for cell in line).rstrip() for line in self.grid]
        return "\n".join(f"      {y:>2}|{line}" for y, line in enumerate(lines))


# --- One picker --------------------------------------------------------------------------------


class Wrong(Exception):
    """What was wanted and what came."""


def as_at_a_terminal():
    """A shell's background job, or nohup, leaves signals ignored for every child."""
    signal.pthread_sigmask(signal.SIG_SETMASK, [])
    for sig in signal.valid_signals():
        if signal.getsignal(sig) == signal.SIG_IGN or sig == signal.SIGPIPE:
            signal.signal(sig, signal.SIG_DFL)
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))


def catch_signals():
    """What a program that catches signals with SA_SIGINFO, as Go and .NET do, leaves to what it
    starts: on macOS `exec` drops the handler and keeps the flag."""

    class Action(ctypes.Structure):
        _fields_ = [("handler", ctypes.c_void_p), ("mask", ctypes.c_uint32), ("flags", ctypes.c_int)]

    libc = ctypes.CDLL(None)
    caught = Action(ctypes.cast(libc.getpid, ctypes.c_void_p).value, 0, 0x40)
    for sig in (*SIGNALS, signal.SIGTSTP):
        libc.sigaction(int(sig), ctypes.byref(caught), None)


class Session:
    """keyway in the foreground of a terminal, started by a session leader that waits for it as a
    shell does. The leader outlives it: macOS takes the terminal away when a leader ends."""

    number = itertools.count()

    def __init__(self, binary, where, game, bin_dir, caught=False):
        # A new directory each time: an `ssh -G` of the last game can still write in its own.
        self.home = home = where / f"h{os.getpid()}-{next(self.number)}"
        self.bin_dir, self.piped = bin_dir, game.piped
        build(home, game.files)
        cols, rows = game.size
        self.lead, self.follow = os.openpty()
        self.set_size(cols, rows)
        os.set_blocking(self.lead, False)
        self.before = termios.tcgetattr(self.follow)
        self.screen = Screen(*self.model(cols, rows))
        self.stdout = b""
        self.last = time.monotonic()
        self.code = self.stopped = None
        self.said, say = os.pipe()
        heard, self.tell = os.pipe()
        self.out, out = os.pipe()
        env = {"PATH": f"{bin_dir}:/usr/bin:/bin", "TERM": "xterm-256color", "HOME": str(home), **game.env}
        if game.typed:
            os.write(self.lead, game.typed)
        self.shell = os.fork()
        if self.shell == 0:
            try:
                # A copy of a terminal's lead, of this session or another, would keep it open.
                for fd in {int(name) for name in os.listdir("/dev/fd")} - {0, 1, 2, self.follow, say, heard, out}:
                    with contextlib.suppress(OSError):
                        os.close(fd)
                self.wait_as_a_shell([str(binary), *game.argv], env, home, say, heard, out if game.piped else None, caught)
            finally:
                os._exit(1)
        for fd in (say, heard, out):
            os.close(fd)
        self.pid = struct.unpack("ci", os.read(self.said, 8))[1]

    def wait_as_a_shell(self, argv, env, home, say, heard, out, caught):
        os.login_tty(self.follow)
        as_at_a_terminal()
        signal.signal(signal.SIGTTOU, signal.SIG_IGN)
        os.chdir(home)
        child = os.fork()
        if child == 0:
            os.setpgid(0, 0)
            os.tcsetpgrp(0, os.getpid())
            signal.signal(signal.SIGTTOU, signal.SIG_DFL)
            if out is not None:
                os.dup2(out, 1)
            if caught:
                catch_signals()
            os.execve(argv[0], argv, env)
        if out is not None:
            os.close(out)
        os.write(say, struct.pack("ci", b"P", child))
        while True:
            _, status = os.waitpid(child, os.WUNTRACED)
            os.tcsetpgrp(0, os.getpgrp())
            if not os.WIFSTOPPED(status):
                os.write(say, struct.pack("ci", b"E", os.waitstatus_to_exitcode(status)))
                os.read(heard, 1)
                os._exit(0)
            os.write(say, struct.pack("ci", b"T", os.WSTOPSIG(status)))
            os.read(heard, 1)
            os.tcsetpgrp(0, child)
            os.killpg(child, signal.SIGCONT)

    @staticmethod
    def model(cols, rows):
        return (cols, rows) if cols and rows else (80, 24)

    def set_size(self, cols, rows):
        fcntl.ioctl(self.lead, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

    def resize(self, cols, rows):
        self.pump(0)
        self.screen.resize(*self.model(cols, rows))
        self.set_size(cols, rows)

    def send(self, data):
        end = time.monotonic() + PATIENCE
        while data and not self.ended():
            # More than the terminal's input buffer is lost, so a long paste goes in pieces.
            with contextlib.suppress(BlockingIOError):
                data = data[os.write(self.lead, data[:1000]) :]
            if time.monotonic() > end:
                raise Wrong(f"wanted a picker that reads its keys, got {len(data)} bytes nobody read")
            if data:
                time.sleep(0.004)
                self.pump(0)

    def signal(self, sig):
        if not self.ended():
            os.kill(self.pid, sig)

    def go_on(self):
        """What `fg` does."""
        self.stopped = None
        os.write(self.tell, b"g")

    def step(self, step):
        self.screen.resized, self.screen.dragged = step[0] == "size", step[0] == "drag"
        if step[0] == "size":
            self.resize(*step[1:])
        elif step[0] == "drag":
            for size in step[1]:
                self.resize(*size)
        elif step[0] == "kill":
            self.signal(step[1])
        else:
            self.send(step[1])

    def pump(self, wait):
        if not select.select([self.lead], [], [], wait)[0]:
            return False
        try:
            data = os.read(self.lead, 65536)
        except OSError:
            return False
        self.last = time.monotonic()
        self.screen.feed(data)
        return bool(data)

    def ended(self):
        while self.code is None and self.stopped is None and select.select([self.said], [], [], 0)[0]:
            kind, value = struct.unpack("ci", os.read(self.said, 8))
            while self.pump(0):
                pass
            if kind == b"T":
                self.stopped = value
            else:
                self.code = value
                while self.piped and select.select([self.out], [], [], 0)[0] and (data := os.read(self.out, 65536)):
                    self.stdout += data
        return self.code is not None

    def quiet(self, seconds=QUIET):
        return time.monotonic() - self.last > seconds and not self.screen.holding

    def until(self, what, wanted, patience=PATIENCE):
        end = time.monotonic() + patience
        while not wanted():
            if self.screen.error:
                raise Wrong(f"wanted {what}, got {self.screen.error}")
            if time.monotonic() > end:
                rows = [text.strip(" │") for text, _ in rows_of(self.screen.grid) if text.strip(" │")]
                raise Wrong(f"wanted {what}, got {' / '.join(rows)[:400] or 'a blank screen'!r}")
            self.pump(0.005)
            self.ended()

    def shows(self, text):
        self.until(f"{text!r} on the screen", lambda: self.screen.alternate and self.quiet() and text in self.screen.picture())

    def ends(self, code):
        self.until("the end", self.ended)
        self.until("its last words", self.quiet)
        if self.code != code:
            raise Wrong(f"wanted {how_it_ended(code)}, got {how_it_ended(self.code)}")

    def left_behind(self):
        """What a shell would find changed on its terminal."""
        screen = self.screen
        found = {
            "the alternate screen": screen.alternate, "marked pastes": screen.pasting, "a frame not closed": screen.holding,
            "no cursor": not screen.shown, "a colour": screen.style != PLAIN,
            "other modes": termios.tcgetattr(self.follow)[:4] != self.before[:4],
        }
        return [what for what, is_so in found.items() if is_so]

    def words(self):
        """What is printed on the shell's screen, without what differs from run to run."""
        cells = list(self.screen.after)
        # A write longer than the terminal's buffer can come out with a CR twice.
        changes = [(r"\r+(?=\n)", ""), (re.escape(str(self.home)), "~"), (re.escape(str(self.bin_dir)), "<bin>"), (r"\d+(?= ms\b)", "N")]
        for pattern, new in changes:
            for found in reversed(list(re.finditer(pattern, "".join(cell[0] for cell in cells)))):
                cells[found.start() : found.end()] = [(char, cells[found.start()][1]) for char in new]
        return cells

    def history(self):
        now = time.time()
        when = lambda found: b"now " if abs(now - int(found[1])) < 60 else b"before "
        return b"".join(
            re.sub(rb"(\d{10})\t", when, path.read_bytes()) for path in sorted(self.home.rglob("history*")) if path.is_file()
        ).decode()

    def result(self):
        return {
            "end": how_it_ended(self.code), "shell": self.words(), "stdout": self.stdout.decode(errors="replace"),
            "history": self.history(), "left behind": self.left_behind(),
        }

    def close(self):
        for kill, pid in ((os.killpg, self.pid), (os.kill, self.shell)):
            try:
                if kill is os.kill or self.code is None:
                    kill(pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                pass
        # On macOS a process that ends waits until somebody reads what is left on its terminal.
        for fd in (self.lead, self.follow, self.said, self.tell, self.out):
            os.close(fd)
        os.waitpid(self.shell, 0)
        shutil.rmtree(self.home, ignore_errors=True)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


def how_it_ended(code):
    return f"killed by {signal.Signals(-code).name}" if code < 0 else f"exit code {code}"


def build(home, files):
    home.mkdir()
    for path, text in files.items():
        at = home / path
        at.parent.mkdir(parents=True, exist_ok=True)
        at.write_text(text)


# --- A game ------------------------------------------------------------------------------------


class Game:
    """`steps` are ("keys", bytes), ("size", cols, rows), ("drag", [(cols, rows), ..]) and
    ("kill", signal). `typed` is there before keyway starts."""

    def __init__(self, files, argv=(), env=None, size=(80, 24), piped=False, steps=(), name="", typed=b""):
        self.files, self.argv, self.env, self.typed = files, list(argv), dict(env or {}), typed
        self.size, self.piped, self.steps, self.name = size, piped, list(steps), name

    def but(self, **change):
        new = Game(self.files, self.argv, self.env, self.size, self.piped, self.steps, self.name, self.typed)
        for key, value in change.items():
            setattr(new, key, value)
        return new

    def show(self):
        out = [f"argv {self.argv}, env {self.env}, size {self.size}, stdout is a pipe: {self.piped}"]
        out += [f"{path}: {text!r}" for path, text in self.files.items()]
        out += [f"step {step}" for step in self.steps]
        return "\n".join("    " + line for line in out)


# --- Recordings --------------------------------------------------------------------------------

COLOURS = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"]


def spelled(style):
    fg, bg, bold, dim, reverse = style
    colour = lambda n: COLOURS[n] if n < 8 else str(n)
    words = [colour(fg)] if fg is not None else []
    words += [f"on {colour(bg)}"] if bg is not None else []
    words += [word for word, on in (("bold", bold), ("dim", dim), ("reverse", reverse)) if on]
    return " ".join(words)


def runs(styles):
    """`2-9 bold, 12 245`: the columns that are not plain."""
    out, start = [], 0
    for at in range(1, len(styles) + 1):
        if at == len(styles) or styles[at] != styles[start]:
            if styles[start] != PLAIN:
                out.append(f"{start}-{at - 1} {spelled(styles[start])}" if at - 1 > start else f"{start} {spelled(styles[start])}")
            start = at
    return ", ".join(out)


def rows_of(grid):
    out = []
    for line in grid:
        styles = []
        for cell in line:
            styles.append(styles[-1] if cell is None else cell[1])
        out.append(("".join(cell[0] for cell in line if cell).rstrip(), runs(styles)))
    return out


def picture_of(rows, shown):
    """The rows numbered `shown`, then their styles, where a line can stand for several rows."""
    out = [f"{y:>3}|{rows[y][0]}" for y in shown]
    groups = []
    for y in shown:
        if groups and groups[-1][1] == y - 1 and rows[y][1] == rows[y - 1][1]:
            groups[-1][1] = y
        else:
            groups.append([y, y])
    for first, last in groups:
        if rows[first][1]:
            out.append(f"  {first}{f'-{last}' if last > first else ''}: {rows[first][1]}")
    return out


def recorded(session, before):
    """What the last step left, as lines, and the rows for the next."""
    screen = session.screen
    if session.code is None:
        rows = rows_of(screen.grid)
        fresh = not before or len(before) != len(rows)
        shown = [y for y, row in enumerate(rows) if (row != ("", "") if fresh else row != before[y])]
        out = picture_of(rows, shown) or ["the same rows"]
        out.append(f"cursor {screen.x},{screen.y}")
        odd = {"no alternate screen": not screen.alternate, "pastes are not marked": not screen.pasting, "no cursor": not screen.shown}
        return out + [what for what, is_so in odd.items() if is_so], rows
    out = [how_it_ended(session.code)]
    lines, line = [], []
    for cell in session.words():
        if cell[0] == "\n":
            lines, line = lines + [line], []
        else:
            line.append(cell)
    said = rows_of(lines + [line] if line else lines)
    if said:
        out += ["the shell's screen", *picture_of(said, range(len(said)))]
    for what, text in (("stdout", session.stdout.decode(errors="replace")), ("history", session.history())):
        if text or what == "stdout" and session.piped:
            out += [what, *("  |" + line for line in text.splitlines())]
    return out + [f"left behind: {what}" for what in session.left_behind()], None


SPELLED = {
    b"\x1b[A": "up", b"\x1b[B": "down", b"\x1b[5~": "pgup", b"\x1b[6~": "pgdn", b"\x1b[H": "home", b"\x1b[F": "end",
    b"\x1bOP": "f1", b"\x1b": "esc", b"\r": "enter", b"\x7f": "backspace",
}
SPELLED.update({bytes([c]): f"ctrl+{chr(c + 96)}" for c in range(1, 27) if c != 13})
KEY = re.compile(rb"\x1b\[200~(.*?)\x1b\[201~|\x1b(?:\[[0-9;]*[A-Z~]|O[A-Z])?|[\x00-\x1f\x7f]|[^\x00-\x1f\x7f]+", re.S)


def named_step(step):
    if step[0] == "size":
        return f"size {step[1]}x{step[2]}"
    if step[0] == "drag":
        return "drag " + ", ".join(f"{cols}x{rows}" for cols, rows in step[1])
    if step[0] == "kill":
        return step[1].name
    out = []
    for found in KEY.finditer(step[1]):
        text = (found[0] if found[1] is None else found[1]).decode()
        # A character that shows nothing by itself is spelled out.
        text = json.dumps(text, ensure_ascii=any(unicodedata.category(c) == "Cf" for c in text)) if len(text) < 100 else f"{len(text)} letters"
        out.append(f"paste {text}" if found[1] is not None else SPELLED.get(found[0]) or f"type {text}")
    return ", ".join(out)


def settled(session, frames, want):
    """Waits until the screen is `want`, or for a recording until it stays as it is."""
    start = time.monotonic()
    before = session.shown
    while True:
        session.pump(0.002)
        ended = session.ended()
        if session.screen.error:
            raise Wrong(f"wanted a picker, got {session.screen.error}")
        waited = time.monotonic() - start
        # A key that does nothing draws no frame.
        if (ended or session.screen.frames > frames or waited > 0.12) and session.quiet(STILL if want is None else QUIET):
            got, rows = recorded(session, before)
            if want is None or got == want:
                session.shown = rows
                return got
        if waited > PATIENCE or waited > SILENCE and session.quiet(SILENCE):
            got, _ = recorded(session, before)
            if got == want:
                raise Wrong("wanted a picker that waits, got one that goes on drawing")
            at = next((n for n, (a, b) in enumerate(zip(want, got)) if a != b), min(len(want), len(got)))
            line = lambda lines: repr(lines[at]) if at < len(lines) else "nothing more"
            raise Wrong(f"wanted {line(want)}, got {line(got)}")


def recording_of(game):
    return RECORDINGS / f"{re.sub(r'[^a-z0-9]+', '-', game.name.lower()).strip('-')}.txt"


def heading(game):
    words = [f"{key}={value}" for key, value in game.env.items()] + ["keyway", *(json.dumps(a) if " " in a else a for a in game.argv)]
    out = [" ".join(words) + (" | cat" if game.piped else ""), f"{game.size[0]}x{game.size[1]}"]
    return out + ([f"typed ahead: {game.typed.decode()}"] if game.typed else [])


def sections(text):
    return [part.splitlines() for part in text.split("\n\n")]


def replay(open_session, record, game):
    """Plays a game against its recording, or writes one."""
    path = recording_of(game)
    if record:
        want = None
    elif path.exists():
        want = sections(path.read_text().rstrip("\n"))
        if want[0] != heading(game) or [part[0] for part in want[2:]] != [f"> {named_step(step)}" for step in game.steps]:
            raise Wrong(f"wanted a recording of this game, got one of another in {path.name}")
    else:
        raise Wrong(f"wanted {path.name}, got no such recording")
    out = [heading(game)]
    with open_session(game) as session:
        session.shown = None
        for at, step in enumerate([None, *game.steps]):
            if session.code is not None:
                raise Wrong(f"wanted a game of {len(game.steps)} steps, got the end before step {at}")
            frames = session.screen.frames if step else 0
            if step:
                session.step(step)
            title = [f"> {named_step(step)}"] if step else []
            part = want and want[at + 1][len(title) :]
            try:
                out.append(title + settled(session, frames, part))
            except Wrong as why:
                raise Wrong(f"{f'step {at}, {named_step(step)}' if step else 'the start'}: {why}") from None
    if record:
        path.write_text("\n\n".join("\n".join(part) for part in out) + "\n")


# --- Two pickers -------------------------------------------------------------------------------

LONE_MARK = "a mark with no letter"
SAME_EDGE = "a letter past the edge in both"
CUT = (LONE_MARK, SAME_EDGE)
SIDES = ("other", "this")


def play(binaries, where, bin_dir, game):
    """None, or the first difference. The other binary is first."""
    sessions = []
    try:
        for binary in binaries:
            sessions.append(Session(binary, where, game, bin_dir))
        if why := settle(sessions, [0, 0]):
            return why if why == SAME_EDGE else LONE_MARK if lone_mark(sessions[1].screen) else f"the first frame\n{why}"
        for at, step in enumerate(game.steps):
            if sessions[0].code is not None:
                return None
            frames = [session.screen.frames for session in sessions]
            for session in sessions:
                session.step(step)
            why = settle(sessions, frames)
            if why == SAME_EDGE:
                return why
            if why and not any(session.ended() for session in sessions):
                # After bytes that are no event, crossterm 0.29 in the Rust keyway keeps a resize or
                # an answer of `ssh -G` back until the next one. F12 does nothing in either.
                this = sessions[1].screen
                before = rows_of(this.grid), this.x, this.y
                for session in sessions:
                    session.send(b"\x1b[24~")
                late = settle(sessions, [session.screen.frames for session in sessions])
                if late or before == (rows_of(this.grid), this.x, this.y):
                    why = late
            if why and lone_mark(sessions[1].screen):
                return LONE_MARK
            if why:
                return f"step {at}: {step}\n{why}"
        return None
    finally:
        for session in sessions:
            session.close()


def lone_mark(this):
    """A text that starts with a mark, with no letter for it to sit on. The Rust keyway writes the
    mark alone, so it lands on the cell at its left and what its own cell showed before stays. This
    one puts it on a blank. The two screens stay different, so the game ends here."""
    return any(cell and len(cell[0]) > 1 and cell[0][0] == " " for row in this.grid for cell in row)


def settle(sessions, frames):
    """Both have answered, are quiet, and show the same. A difference is one only when time does
    not mend it: a preview may still be on its way."""
    start = time.monotonic()
    answered = [False, False]
    while True:
        for at, session in enumerate(sessions):
            session.pump(0.002)
            answered[at] = answered[at] or session.screen.frames > frames[at]
        ended = [session.ended() for session in sessions]
        wrong = [session.screen.error for session in sessions]
        waited = time.monotonic() - start
        if any(wrong) and (all(wrong) or waited > 0.5):
            # A letter both count as one column and the model as two, such as half a flag.
            return SAME_EDGE if wrong[0] == wrong[1] else difference(sessions, ended)
        # A sequence that is no event draws no frame.
        if all(a or e for a, e in zip(answered, ended)) or waited > 0.12:
            if all(session.quiet() for session in sessions):
                if all(ended) and not results(sessions):
                    return None
                if not any(ended) and same(*[session.screen for session in sessions]):
                    return None
        if waited > PATIENCE_FOR_TWO:
            return difference(sessions, ended)


def results(sessions):
    other, this = [session.result() for session in sessions]
    return [f"    {key}\n      other {other[key]!r}\n      this  {this[key]!r}" for key in other if other[key] != this[key]]


def same(other, this):
    return other.seen()[1:] == this.seen()[1:] and not spots(other, this)


def spots(other, this):
    """The cells that differ."""
    return [
        (x, y) for y in range(other.rows) for x in range(other.cols)
        if other.grid[y][x] != this.grid[y][x] and not ghost(other.grid[y], this.grid[y], x)
    ]


def ghost(other, this, x):
    """ratatui 0.1.2, in the Rust keyway, draws a blank over the first of the two cells of a letter
    like these and leaves its second one standing. This keyway clears both."""
    if not (other[x] and this[x] and this[x][0] == " "):
        return False
    # What a mark with no letter, gone since, left on the blank before it.
    if other[x][0][0] == " " and other[x][1] == this[x][1]:
        return True
    left = other[x - 1][0] if x and other[x - 1] else " "
    if other[x][0][0] == "\u0e33":
        return len(left) > 1 or not "\u0e01" <= left <= "\u0e2e"
    return other[x][0][0] in "\uff9e\uff9f" and not "\uff66" <= left[0] <= "\uff9d"


def difference(sessions, ended):
    if all(ended):
        return "\n".join(results(sessions))
    if any(ended):
        at = ended.index(True)
        return f"    only {SIDES[at]} ended: {sessions[at].result()}"
    other, this = [session.screen for session in sessions]
    out = []
    for label, a, b in zip(("grid", "cursor", "cursor shown", "alternate screen", "marked pastes", "error"), other.seen(), this.seen()):
        if label == "grid":
            if wrong := spots(other, this):
                x, y = wrong[0]
                out.append(f"    {len(wrong)} cells, the first at {x},{y}: other {a[y][x]}, this {b[y][x]}")
        elif a != b:
            out.append(f"    {label}: other {a!r}, this {b!r}")
    return "\n".join([*out, "    other", other.picture(), "    this", this.picture()])


# --- Generated ---------------------------------------------------------------------------------

BITS = [
    "web", "db", "prod", "stg", "1", "2", "-", ".", "a", "Z", "x", "_", "^", "$", "\\", "'", "@", "ก็", "กี่", "ที่ปรึกษา",
    "น้ำ", "日本", "語", "한국", "👩\u200d💻", "❤\ufe0f", "🇹🇭", "שלום", "ｶﾞ", "e\u0301", "\u202e", "\u200b", "\u200d",
]
KEYS = {
    "up": b"\x1b[A", "down": b"\x1b[B", "pgup": b"\x1b[5~", "pgdn": b"\x1b[6~", "home": b"\x1b[H", "end": b"\x1b[F",
}
ODD = [
    b"\x1bOA", b"\x1bOB", b"\x1bOH", b"\x1bOF", b"\x1b[1~", b"\x1b[4~", b"\x1b[1;5A", b"\x1b[1;2B", b"\x1b[C", b"\x1b[D",
    b"\x1b[3~", b"\x1b[2~", b"\x1b[Z", b"\t", b"\x1bx", b"\x1b\xc3\xa9", b"\x1b[I", b"\x1b[O", b"\x1b[<0;3;4M", b"\x1b[<0;3;4m",
    b"\x1b[M !!", b"\x1b[15~", b"\x1b[11~", b"\x1b[[A", b"\x1b[[B", b"\x00", b"\x1c", b"\x1f", b"\x1d", b"\xff", b"\xc3(",
    b"\x1b[97u", b"\x1b[97;5u", b"\x1b[104;5u", b"\x1b[97:65;2u", b"\x1b[57400u", b"\x1b[57419u", b"\x1b[97;1:3u", b"\x1b[1;1:3B",
    b"\x1b[>c", b"\x1b[99999u", b"\x1b[13;1u", b"\x1b[3;4R", b"\x1b[?62;c", b"\x1b[?1u", b"\x1bOP", b"\x1bO!", b"\x1b[!", b"\x1b[200~\x1b[201~",
    b"\x1b[35;5;6M", b"\x1b[;A", b"\x1b[1;xA", b"\x1b[300~", b"\x1b[24~", b"\x1b[P", b"\x1b[S", b"\x1b[18~",
]
SIZES = [(80, 24), (80, 24), (0, 0), (1, 1), (60, 10), (59, 10), (60, 9), (2, 2), (120, 40)]


class Dice(random.Random):
    def word(self):
        pool = BITS[:11] if self.random() < 0.55 else BITS
        out = "".join(self.choice(pool) for _ in range(self.randrange(1, 5)))
        return out * 60 if self.random() < 0.03 else out

    def words(self, most):
        return " ".join(self.word() for _ in range(self.randrange(most + 1)))

    def size(self):
        if self.random() < 0.25:
            return self.choice(SIZES)
        return (1 + self.randrange(self.choice([6, 20, 59, 61, 82, 130, 300])), 1 + self.randrange(self.choice([3, 8, 12, 20, 45])))


def visible(name):
    return any(unicodedata.category(c)[0] in "LNPS" for c in name)


def generated(seed):
    r = Dice(seed)
    pool = [name if visible(name) else name + "h" for name in (r.word() for _ in range(8))]
    files, now = {}, int(time.time())
    top = ""
    for n in range(r.choice([1, 1, 2, 3])):
        text = f"# {r.words(2)}\n\n"
        for i in range(r.choice([0, 1, 2, 6, 12, 40])):
            host = r.choice(pool) + (str(i) if r.random() < 0.5 else "")
            if r.random() < 0.004:
                host = "slow" + host
            if r.random() < 0.2:
                host += " " + r.choice(pool)
            what = f"ssh {r.choice(pool)}" if r.random() < 0.12 else r.words(3)
            text += (f"# {what}\n" if what else "") + f"Host {host}\n"
        files[f".ssh/f{n}"] = text
        top += f"Include f{n}\n"
    files[".ssh/config"] = top
    if r.random() < 0.5:
        # Never near the end of a unit, so that both pickers print the same age.
        ages = [r.choice([90, 20 * 60 + 30, 5 * 3600 + 1800, 9 * 86400 + 43200, 30 * 86400, 900 * 86400]) for _ in range(5)]
        lines = [f"{now - age}\t{r.choice(pool)}" for age in ages]
        files[".local/state/keyway/history"] = "\n".join(lines) + "\n"
    argv = []
    piped = r.random() < 0.2
    if piped or r.random() < 0.1:
        argv.append("--print")
    env = {}
    if r.random() < 0.35:
        env = r.choice([{"NO_COLOR": "1"}, {"CLICOLOR_FORCE": "1"}, {"TERM": "xterm"}, {"NO_COLOR": "1", "CLICOLOR_FORCE": "1"}])
    if r.random() < 0.1:
        argv.append("--no-color")
    if r.random() < 0.3 and (query := typed(r, pool)):
        argv += ["pick", "--", query]
    steps = [step(r, pool) for _ in range(r.randrange(16))]
    if r.random() < 0.5:
        steps.append(("keys", r.choice([b"\r", b"\x1b\x1b", b"\x03", b"\x1b[200~web\x1b[201~\r"])))
    elif r.random() < 0.2:
        steps.append(("kill", r.choice([signal.SIGTERM, signal.SIGHUP, signal.SIGINT, signal.SIGQUIT])))
    return Game(files, argv, env, r.size(), piped, steps, f"seed {seed}")


def lure(r, pool):
    name = list(r.choice(pool))
    command = r.random() < 0.5
    if not command or r.random() < 0.3:
        at = r.randrange(len(name))
        if (kind := r.randrange(3)) == 0:
            name.insert(at, "q")
        elif kind == 1 and len(name) > 1:
            name.pop(at)
        else:
            name[at] = "q"
    name = "".join(name)
    if not command:
        return name
    before = r.choice(["", "", "-p 22 ", "-J a,b ", "-- ", "root@", "-o 'A b' ก@"])
    return f"ssh {before}{name}{r.choice(['', '', ' -v', ' uptime -p', ' -p', ' -Z'])}"


def typed(r, pool):
    kind = r.random()
    if kind < 0.04:
        return "   "
    return lure(r, pool) if kind < 0.35 else r.choice([r.words(2), r.choice(pool), r.choice(pool)[:2]])


def paste(text):
    return b"\x1b[200~" + text.encode() + b"\x1b[201~"


def key(r, pool):
    kind = r.randrange(17)
    if kind < 5:
        return r.choice(list(KEYS.values()))
    if kind < 8:
        return r.choice(BITS)[:1].encode()
    if kind == 8:
        return r.choice(["?", " ", "!", "w", "1"]).encode()
    if kind < 11:
        # Not ctrl+c, g, m, q: those leave, and a game is about staying.
        return bytes([r.choice([c for c in range(1, 27) if c not in (3, 7, 13, 17)])])
    if kind == 11:
        return b"\x7f"
    if kind == 12:
        return b"\x1bOP"
    if kind == 13:
        return b"\x15"
    if kind == 14:
        return paste(r.choice([typed(r, pool), "web\r\n", "\x1b[31m\t\x07", "日本ก็" * r.choice([1, 300])]))
    return r.choice(ODD)


def step(r, pool):
    kind = r.randrange(14)
    if kind < 2:
        return ("size", *r.size())
    if kind == 2:
        there = r.size()
        return ("drag", [there, r.size(), there])
    if kind == 3:
        return ("keys", b"\x15" + lure(r, pool)[:80].encode())
    if kind == 4:
        return ("keys", b"z\x7f" + r.choice([b"", b"\r"]))
    return ("keys", b"".join(key(r, pool) for _ in range(r.choice([1, 1, 1, 2, 3, 5]))))


# --- Shrinking ---------------------------------------------------------------------------------


def smaller(game):
    def without(items):
        size = len(items)
        while size:
            for at in range(0, len(items), size):
                yield items[:at] + items[at + size :]
            size //= 2

    for steps in without(game.steps):
        yield game.but(steps=steps)
    for path in game.files:
        if path != ".ssh/config":
            yield game.but(files={k: v for k, v in game.files.items() if k != path})
    if game.env:
        yield game.but(env={})
    if game.size != (80, 24):
        yield game.but(size=(80, 24))
    for argv in without(game.argv):
        if not (game.piped and "--print" not in argv):
            yield game.but(argv=argv)
    for path, text in game.files.items():
        for lines in without(text.splitlines(keepends=True)):
            yield game.but(files={**game.files, path: "".join(lines)})
    for at, step in enumerate(game.steps):
        if step[0] == "keys" and b"\x1b" not in step[1]:
            for less in without(step[1].decode(errors="surrogateescape")):
                yield game.but(steps=game.steps[:at] + [("keys", less.encode(errors="surrogateescape"))] + game.steps[at + 1 :])
    for path, text in game.files.items():
        words = re.findall(r"\S+", text)
        for word in words[:60]:
            if word not in ("Host", "Include"):
                yield game.but(files={**game.files, path: text.replace(word, word[: len(word) // 2], 1)})


def shrink(check, game, seconds):
    until = time.monotonic() + seconds
    again = True
    while again:
        again = False
        for less in smaller(game):
            if time.monotonic() > until:
                return game
            if check(less):
                game, again = less, True
                break
    return game


# --- Named -------------------------------------------------------------------------------------


def hosts(*names):
    text = "".join(f"# {what}\nHost {name}\n" if what else f"Host {name}\n" for what, name in names)
    return {".ssh/config": "# STG - staging\n\n" + text}


def fixture(name):
    home = HERE / "fixtures" / name
    return {str(path.relative_to(home)): path.read_text() for path in sorted(home.rglob("*")) if path.is_file()}


def used(*ages):
    """A history, from seconds ago. Half a minute more keeps an age from turning during a game."""
    now = int(time.time())
    return {".local/state/keyway/history": "".join(f"{now - ago - 30}\t{host}\n" for host, ago in ages)}


NO_STATE = {".local/state/keyway": "in the way"}
UP, DOWN, PGUP, PGDN, HOME, END = KEYS.values()
F1, ESC, ENTER, CLEAR = b"\x1bOP", b"\x1b", b"\r", b"\x15"
SLOW = hosts(("", "slowpoke"), ("", "web"))
SIGNALS = [signal.SIGTERM, signal.SIGHUP, signal.SIGINT, signal.SIGQUIT]


def keys(*all):
    return [("keys", one) for one in all]


def named():
    plain = hosts(*[(f"machine {n}", f"web-{n:02}") for n in range(40)])
    ui, many, names = fixture("ui"), fixture("many"), fixture("names")
    recent = {**ui, **used(("newstg-consul2", 2 * 3600), ("lab-b", 3 * 86400))}
    out = [
        Game(ui, name="esc", steps=keys(ESC)),
        Game(ui, name="enter", steps=keys(b"lab-a", ENTER)),
        Game(ui, name="pasted newline", steps=keys(paste("lab-a\r\n"), ENTER)),
        Game(ui, name="one match", argv=["lab-a"]),
        Game(ui, name="one loose match", argv=["bastion"]),
        Game(ui, name="mistyped command", argv=["lsx"], steps=keys(ESC)),
        Game(ui, name="no match", steps=keys(b"zzzz", ENTER)),
        Game(ui, name="33 columns", size=(33, 24), steps=keys(ESC)),
        Game(ui, name="120 columns", size=(120, 24), steps=keys(ENTER)),
        Game(ui, name="help on a large terminal", size=(120, 30), steps=keys(F1, ESC, ESC)),
        Game(ui, name="help with f1", steps=keys(F1, b"consul", ESC, ESC)),
        Game(ui, name="help with a question mark", steps=keys(b"?", b"consul?", ESC, ESC)),
        Game(ui, name="help in pages", size=(80, 16), steps=keys(F1, F1, F1, F1, ESC)),
        Game(ui, name="sizes", steps=[("size", 50, 24), ("size", 120, 24), ("size", 40, 24), ("size", 80, 12), *keys(ESC)]),
        Game(ui, name="narrower with the help open", steps=[*keys(F1), ("size", 50, 24), *keys(ESC, ESC)]),
        Game(ui, name="two rows", size=(30, 2), steps=keys(b"\x0e", ENTER)),
        Game(ui, name="typed ahead", typed=b"consul", steps=keys(ESC)),
        Game(ui, name="killed with the help open", steps=[*keys(F1), ("kill", signal.SIGTERM)]),
        Game(fixture("inspect"), name="ssh -G fails", typed=b"broken", steps=keys(ESC)),
        Game(fixture("warns"), name="config warning", steps=keys(F1, ESC, ESC)),
        Game(many, name="end then enter", steps=keys(END + ENTER)),
        Game(many, name="pgdn then enter", steps=keys(PGDN + ENTER)),
        Game(ui, name="dumb terminal", env={"TERM": "dumb"}),
        Game(ui, name="dumb terminal and no match", argv=["zzz"], env={"TERM": "dumb"}),
        Game(ui, name="dumb terminal and one match", argv=["lab-a"], env={"TERM": "dumb"}),
        Game(fixture("named-doctor"), name="doctor", argv=["doctor"], size=(300, 24)),
        Game(recent, name="recent hosts", steps=keys(ENTER)),
        Game(recent, name="ls leaves recent hosts out", argv=["ls"]),
        Game(ui, name="not interactive", argv=["--non-interactive", "lab-a"]),
        Game(recent, name="not interactive with recent hosts", argv=["--non-interactive", "lab-a"]),
        Game(ui, name="no ssh", argv=["lab-a"], env={"PATH": "/nonexistent"}),
        Game({**ui, **NO_STATE}, name="history cannot be saved", argv=["lab-a"], size=(200, 24)),
        Game(ui, name="print", argv=["--print"], steps=keys(b"build", ENTER)),
        Game(ui, name="print to a pipe", argv=["--print"], piped=True, steps=keys(b"lab-a", ENTER)),
        Game(ui, name="print cancelled", argv=["--print"], piped=True, steps=keys(ESC)),
        Game(ui, name="print killed", argv=["--print"], piped=True, steps=[("kill", signal.SIGTERM)]),
        Game({**ui, **NO_STATE}, name="print and history cannot be saved", argv=["--print"], piped=True, size=(200, 24), steps=keys(b"lab-a", ENTER)),
        Game({**ui, **NO_STATE}, name="json and history cannot be saved", argv=["--print", "--json"], piped=True, size=(200, 24), steps=keys(b"lab-a", ENTER)),
        Game(ui, name="near name as an argument", argv=["newstg-consl1"], steps=keys(ENTER)),
        Game(ui, name="near names to a pipe", argv=["--print", "lab-q"], piped=True, steps=keys(DOWN, ENTER)),
        Game(names, name="pasted command as an argument", argv=["ssh -p 22 deploy@web uptime"], steps=keys(ENTER)),
        Game(plain, name="paging", steps=keys(PGDN, PGDN, PGUP, END, DOWN, UP, HOME)),
        Game(plain, name="help pages at 60x14", size=(60, 14), steps=keys(b"?", F1, F1, F1, F1, ESC)),
        Game(plain, name="resize there and back", steps=[*keys(PGDN), ("size", 80, 8), ("size", 80, 24)]),
        Game(plain, name="resize there and back at once", steps=[("drag", [(40, 5), (80, 24)])]),
        Game(plain, name="near name", steps=keys(b"wbe-01", ENTER)),
        Game(plain, name="enter ahead of the frame", steps=keys(b"wbe-01\r", ENTER)),
        Game(plain, name="pasted command", steps=keys(paste("ssh -v root@web-07\n"), ENTER)),
        Game(plain, name="long query", steps=keys(paste("日本ก็" * 12_000), b"x", b"\x7f")),
        Game(plain, name="long name on the prompt row", size=(20, 2), steps=keys(b"web", CLEAR + b"wbe-01")),
        Game(plain, name="json to a pipe", argv=["--print", "--json"], piped=True, steps=keys(b"web-09", ENTER)),
        Game(plain, name="quit", steps=keys(b"\x11")),
        Game(plain, name="edited after a suggestion", argv=["lsx"], steps=keys(b"\x7f")),
        Game(SLOW, name="slow ssh", steps=keys(DOWN, UP)),
        Game(hosts(), name="no hosts"),
        Game(ui, name="no colour", env={"NO_COLOR": "1"}, steps=keys(b"consul", DOWN)),
        Game(hosts(("", "web"), ("", "aｶﾞ"), ("", "กำ")), name="letters of two cells go", steps=keys(b"we", CLEAR)),
        Game(hosts(("", "👩\u200d💻\u200d❤\ufe0f8"), ("", "2.d"), ("", "👩\u200d💻\u200d❤\ufe0f")), name="letters under an emoji go", steps=keys("\ufe0f".encode(), b"1")),
        Game(ui, name="a joiner with no letter", steps=keys("\u200d".encode(), b"a")),
    ]
    for sig in SIGNALS:
        out.append(Game(plain, name=f"killed by {sig.name}", steps=[("kill", sig)]))
        out.append(Game(SLOW, name=f"killed by {sig.name} while ssh -G runs", steps=[("kill", sig)]))
    wide = [("ｶﾞ" * 9, "ｶﾞ" * 9), ("السلام", "السلام"), ("", "a\u202eb"), ("👩\u200d💻 dev", "❤\ufe0fx"), ("", "ที่ปรึกษา"), ("", "日" * 70)]
    for cols in (80, 41, 13):
        out.append(Game(hosts(*wide), name=f"wide names at {cols}", size=(cols, 24), steps=keys(DOWN, DOWN, DOWN, "ที".encode(), CLEAR, "日".encode())))
    for cols in range(1, 8):
        out.append(Game(plain, name=f"tiny at {cols}", size=(cols, 1 + cols % 4), steps=keys(b"w", b"x", CLEAR, b"?")))
    return out


# --- Promises a recording does not say ---------------------------------------------------------


def one_frame_for_a_preview(open_session):
    """The frames are the empty list, the host that waits, what ssh said, and one that may be
    drawn before the wait shows."""
    with open_session(Game(fixture("slow"), argv=["zzzz"])) as session:
        session.shows("No host matches")
        session.send(CLEAR)
        session.shows("gave no answer")
        if session.screen.frames not in (3, 4):
            raise Wrong(f"wanted 3 or 4 frames, got {session.screen.frames}")


def dragged_and_back(open_session):
    with open_session(Game(fixture("ui"))) as session:
        session.shows("ops@")
        before = rows_of(session.screen.grid)
        for _ in range(20):
            session.step(("drag", [(30, 6), (80, 24)]))
            session.until("the screen from before the drag", lambda: session.quiet() and rows_of(session.screen.grid) == before)


def resized_as_it_opens(open_session):
    for _ in range(10):
        with open_session(Game(fixture("ui"))) as session:
            session.until("the alternate screen", lambda: session.screen.alternate)
            session.step(("drag", [(100, 20)]))
            edge = "  ╰" + "─" * 94 + "╯"
            session.until("a panel at 100x20", lambda: session.quiet() and rows_of(session.screen.grid)[18][0] == edge)


def resized_with_a_key(open_session):
    with open_session(Game(fixture("many"))) as session:
        session.shows("host-01")
        for turn in range(40):
            rows = 20 + turn % 2
            session.send(b"h" if turn % 4 < 2 else CLEAR)
            time.sleep(turn % 10 * 0.0002)
            session.send(b"o")
            session.step(("drag", [(80, rows)]))
            session.until(f"turn {turn} at {rows} rows", lambda: rows_of(session.screen.grid)[rows - 2][0].startswith("  ╰"))


def no_escape_on_a_dumb_terminal(open_session):
    for argv in ([], ["zzz"], ["lab-a"]):
        with open_session(Game(fixture("ui"), argv=argv, env={"TERM": "dumb"})) as session:
            session.until("the end", session.ended)
            if b"\x1b" in session.screen.wrote:
                raise Wrong(f"wanted no escape byte from {argv}, got {session.screen.wrote!r}")


PROMISES = [one_frame_for_a_preview, dragged_and_back, resized_as_it_opens, resized_with_a_key, no_escape_on_a_dumb_terminal]


# --- Playing -----------------------------------------------------------------------------------


def tests():
    out = [(game.name, functools.partial(replay, game=game)) for game in named()]
    return out + [(check.__name__.replace("_", " "), lambda open_session, record, check=check: check(open_session)) for check in PROMISES]


def attempt(binary, where, bin_dir, record, name):
    """None, or why it failed."""
    try:
        dict(tests())[name](lambda game: Session(binary, where, game, bin_dir), record)
    except Wrong as why:
        return str(why)
    except OSError as why:
        return f"wanted a terminal, got {why!r}"


def check_recordings(given, binary, where, bin_dir):
    names = [name for name, _ in tests() if given.filter in name]
    if given.record:
        names = [game.name for game in named() if game.name in names]
        RECORDINGS.mkdir(parents=True, exist_ok=True)
    started = time.monotonic()
    failed = 0
    if not given.filter:
        for path in sorted(set(RECORDINGS.glob("*")) - {recording_of(game) for game in named()}):
            if given.record:
                path.unlink()
            else:
                failed += 1
                print(f"FAILS {path.name}: wanted a game for each recording, got none")
    with workers(given.jobs) as pool:
        for name, why in zip(names, pool.map(functools.partial(attempt, binary, where, bin_dir, given.record), names)):
            if why:
                failed += 1
                print(f"FAILS {name}: {why}")
    print(f"{len(names)} {'recorded' if given.record else 'played'} in {time.monotonic() - started:.0f} s, {failed} fail")
    return 1 if failed or not names else 0


def workers(jobs):
    # Processes, not threads: a fork is not safe beside other threads.
    return concurrent.futures.ProcessPoolExecutor(jobs, multiprocessing.get_context("fork"))


def compare(given, binaries, where, bin_dir):
    if given.seed is not None:
        games = [generated(given.seed)]
    else:
        games = [game for game in named() if given.filter in game.name]
        games += [generated(seed) for seed in range(given.first, given.first + given.games)]
    started = time.monotonic()
    check = functools.partial(play, binaries, where, bin_dir)
    with workers(given.jobs) as pool:
        first = list(zip(games, pool.map(check, games)))
        seen = [game for game, why in first if why and why not in CUT]
        # A machine under load can be slower than the patience above, so a difference has to repeat.
        failed = [(game, why) for game, why in zip(seen, pool.map(check, seen)) if why and why not in CUT]
    for game, why in failed[: given.shrink]:
        small = shrink(check, game, 15)
        print(f"DIFFERS {game.name}\n  {why}\n  shrunk to\n{small.show()}\n  {check(small)}\n")
    for game, _ in failed[given.shrink :]:
        print(f"DIFFERS {game.name}")
    steps = sum(len(game.steps) for game in games)
    print(f"{len(games)} games of {steps} steps compared in {time.monotonic() - started:.0f} s, {len(failed)} differ")
    for why in CUT:
        if cut := sum(end == why for _, end in first):
            print(f"{cut} games ended early at {why}")
    return 1 if failed else 0


def main():
    parser = argparse.ArgumentParser(prog="picker.py")
    parser.add_argument("keyway")
    parser.add_argument("filter", nargs="?", default="", help="only the games with this in their name")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--record", action="store_true", help="write the recordings")
    parser.add_argument("--against", metavar="OTHER", help="another keyway to compare with")
    two = parser.add_argument_group("with --against")
    two.add_argument("--games", type=int, default=200, help="how many games to generate")
    two.add_argument("--from", type=int, default=1, dest="first", metavar="SEED", help="the seed of the first")
    two.add_argument("--seed", type=int, help="play this one generated game")
    two.add_argument("--shrink", type=int, default=2, metavar="N", help="how many differences to shrink and show")
    given = parser.parse_args()
    signal.signal(signal.SIGCHLD, signal.SIG_DFL)
    binary = pathlib.Path(given.keyway).resolve()
    with tempfile.TemporaryDirectory(prefix="keyway-picker-", ignore_cleanup_errors=True) as where:
        where = pathlib.Path(where).resolve()
        bin_dir = fake_ssh(where, SSH)
        if given.against:
            return compare(given, (pathlib.Path(given.against).resolve(), binary), where, bin_dir)
        return check_recordings(given, binary, where, bin_dir)


def fake_ssh(where, script):
    bin_dir = where / "bin"
    bin_dir.mkdir()
    (bin_dir / "ssh").write_text(script)
    (bin_dir / "ssh").chmod(0o755)
    return bin_dir


if __name__ == "__main__":
    sys.exit(main())
