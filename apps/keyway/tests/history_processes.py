#!/usr/bin/env python3
"""The history file under several real processes. Threads of one process share too much to stand in
for them, and on Linux a reader can see half of an append that crosses a page.

    history_processes.py KEYWAY WRITER [FILTER] [--seconds N]

WRITER is what `blood build keyway.history_writer.main -o WRITER` makes: a program that only records
connections, as fast as it can."""

import argparse
import os
import pathlib
import pty
import random
import select
import signal
import subprocess
import sys
import tempfile
import time
from collections import Counter

TESTS = pathlib.Path(__file__).resolve().parent
FAKE = TESTS / "fixtures/bin"
LIMIT = 64 * 1024
WRITERS = 8
PATIENCE = 30


class Broken(Exception):
    pass


def want(what, came, wanted):
    if came == wanted:
        return
    if isinstance(came, Counter):
        lost, extra = sorted((wanted - came).items()), sorted((came - wanted).items())
        raise Broken(f"{what}: wanted each line once, came without {lost[:5]} and with {extra[:5]} too many")
    raise Broken(f"{what}: wanted {wanted!r}, came {came!r}")


class Home:
    def __init__(self, seeds=0):
        self.started = int(time.time())
        self.scratch = tempfile.TemporaryDirectory(prefix="keyway-", dir="/tmp")
        self.root = pathlib.Path(self.scratch.name)
        self.state = self.root / "state/keyway"
        self.state.mkdir(parents=True)
        self.gate = self.root / "go"
        if seeds:
            (self.state / "history").write_bytes(b"1\tseed\n" * seeds)

    def start(self, writer, name, count):
        argv = [writer, self.state, self.gate, name, str(count)]
        return subprocess.Popen(argv, env={"HOME": str(self.root)}, stderr=subprocess.PIPE)

    def hosts(self, killed=0):
        """How often each host is in the two files. Every line is whole, but for one that each killed
        process may have been in the middle of: the next writer ends that one with a space."""
        out, cut = Counter(), 0
        # Two times run together are digits too, so a time has to be one that these runs can write.
        times = {b"1", *(str(at).encode() for at in range(self.started, int(time.time()) + 2))}
        for name in ("history", "history.old"):
            at = self.state / name
            text = at.read_bytes() if at.exists() else b""
            want(f"the end of {name}", text[-1:], b"\n" if text else b"")
            for line in text.split(b"\n")[:-1]:
                when, tab, host = line.partition(b"\t")
                if when in times and host and not host.endswith(b" "):
                    out[host.decode()] += 1
                elif line.endswith(b" "):
                    cut += 1
                else:
                    raise Broken(f"a line of {name}: wanted a time, a tab and a host, came {line!r}")
        if cut > killed:
            raise Broken(f"lines cut short: wanted {killed} at most, came {cut}")
        return out


def finish(process, what):
    try:
        said = process.communicate(timeout=PATIENCE)[1]
    except subprocess.TimeoutExpired:
        process.kill()
        process.communicate()
        raise Broken(f"{what}: wanted an end, came none in {PATIENCE} s") from None
    want(f"{what}: exit code and stderr", (process.returncode, said), (0, b""))


def race(home, writer, each):
    """Writers that all start at one moment."""
    running = [home.start(writer, f"w{n}", each) for n in range(WRITERS)]
    time.sleep(0.03)
    home.gate.touch()
    for n, process in enumerate(running):
        finish(process, f"writer {n}")
    return Counter({f"w{w}-{n}": 1 for w in range(WRITERS) for n in range(each)})


def no_line_is_torn(writer, _keyway):
    """Every append is one whole line, and none is taken for one that was cut short."""
    home = Home()
    wanted = race(home, writer, 400)
    want("the lines", home.hosts(), wanted)


def a_full_file_rotates_once(writer, _keyway):
    """The file is just under the limit, so one rotation is due. A second would lose the full file."""
    seeds = LIMIT // 7
    home = Home(seeds)
    wanted = race(home, writer, 10)
    hosts = home.hosts()
    want("the old lines", hosts.pop("seed", 0), seeds)
    want("the new lines", hosts, wanted)
    want("a rotation", (home.state / "history.old").exists(), True)


def a_killed_writer_leaves_whole_lines(writer, _keyway):
    home = Home()
    home.gate.touch()
    for n in range(20):
        victim = home.start(writer, f"v{n}", 1000)
        time.sleep(random.uniform(0, 0.02))
        victim.send_signal(signal.SIGKILL)
        victim.communicate()
        finish(home.start(writer, f"after{n}", 1), "the writer after a killed one")
        want(f"the line after kill {n}", home.hosts(killed=n + 1)[f"after{n}-0"], 1)


def keyway_itself_at_terminals(_writer, keyway):
    """The program as it is used: each connection is its own process, at a terminal of its own."""
    seeds, each = LIMIT // 7, 6
    home = Home(seeds)
    names = [f"w{w}-{n}" for w in range(WRITERS) for n in range(each)]
    (home.root / ".ssh").mkdir()
    (home.root / ".ssh/config").write_text("".join(f"Host {name}\n" for name in names))
    env = {
        "HOME": str(home.root), "XDG_STATE_HOME": str(home.root / "state"),
        "PATH": f"{FAKE}:/usr/bin:/bin", "TERM": "xterm-256color",
    }
    running, said = {}, {}
    for w in range(WRITERS):
        script = 'until [ -e "$0" ]; do :; done; ' + "; ".join(f'"$1" w{w}-{n} || exit 1' for n in range(each))
        pid, fd = pty.fork()
        if pid == 0:
            os.execve("/bin/sh", ["sh", "-c", script, str(home.gate), keyway], env)
        running[fd], said[fd] = pid, b""
    time.sleep(0.05)
    home.gate.touch()
    until = time.monotonic() + PATIENCE
    failed = []
    while running:
        ready = select.select(list(running), [], [], max(until - time.monotonic(), 0))[0]
        for fd in ready or list(running):
            try:
                data = os.read(fd, 65536) if ready else b""
            except OSError:  # EIO: the other end is closed
                data = b""
            said[fd] += data
            if not data:
                if not ready:
                    os.kill(running[fd], signal.SIGKILL)
                status = os.waitpid(running.pop(fd), 0)[1]
                os.close(fd)
                if status:
                    failed.append((os.waitstatus_to_exitcode(status), said[fd][-300:]))
    want("terminals where keyway failed, and what they show", failed, [])
    hosts = home.hosts()
    want("the old lines", hosts.pop("seed", 0), seeds)
    want("the new lines", hosts, Counter(dict.fromkeys(names, 1)))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("keyway", type=pathlib.Path)
    parser.add_argument("writer", type=pathlib.Path)
    parser.add_argument("filter", nargs="?", default="", help="part of a check's name")
    parser.add_argument("--seconds", type=float, default=8, help="for all checks together; each runs once at least")
    given = parser.parse_args()
    for binary in (given.keyway, given.writer):
        if binary.is_dir() or not os.access(binary, os.X_OK):
            parser.error(f"{binary} is not a program")
    for name in ("SIGINT", "SIGPIPE", "SIGTERM", "SIGHUP", "SIGCHLD", "SIGTTOU", "SIGTTIN", "SIGTSTP"):
        signal.signal(getattr(signal, name), signal.SIG_DFL)
    signal.pthread_sigmask(signal.SIG_SETMASK, [])
    checks = [no_line_is_torn, a_full_file_rotates_once, a_killed_writer_leaves_whole_lines, keyway_itself_at_terminals]
    checks = [check for check in checks if given.filter in check.__name__]
    if not checks:
        parser.error(f"no check has {given.filter!r} in its name")
    failed = 0
    for check in checks:
        until, rounds = time.monotonic() + given.seconds / len(checks), 0
        try:
            while rounds == 0 or time.monotonic() < until:
                check(str(given.writer.resolve()), str(given.keyway.resolve()))
                rounds += 1
        except Broken as error:
            failed += 1
            print(f"FAIL  {check.__name__}, round {rounds + 1}: {error}")
        else:
            print(f"ok    {check.__name__}: {rounds} rounds")
    print(f"{len(checks)} checked, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
