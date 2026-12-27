#!/usr/bin/env python3
"""What keyway does without opening its picker: stdout, stderr, the exit code and the files left behind.

    commands.py KEYWAY [FILTER]                  compare with expected/commands, and check the promises
    commands.py KEYWAY [FILTER] --record         write expected/commands
    commands.py KEYWAY [PART] --against OTHER    run two binaries on the same input and compare them;
                                                 PART is named, fixtures, generated, crowds, searches
                                                 or terminal

HOME is always a new directory under /tmp, and `ssh` is the fixtures' fake one or a script written
here. Only the promises that ask the installed ssh run it, and only as `ssh -G -F <file>`.
"""

import argparse
import collections
import concurrent.futures
import dataclasses
import fcntl
import hashlib
import itertools
import json
import os
import pathlib
import random
import re
import select
import shlex
import shutil
import signal
import stat
import struct
import subprocess
import sys
import tempfile
import termios
import time

TESTS = pathlib.Path(__file__).resolve().parent
EXPECTED = TESTS / "expected/commands"
MAC = sys.platform == "darwin"
SYSTEM = "macos" if MAC else "linux"
SECONDS = 20
FIFO = b"\0fifo"
NULL = b"\0to /dev/null"

# --- One run ----------------------------------------------------------------------------------


@dataclasses.dataclass
class Case:
    """One run. `files` maps a path under HOME to bytes, to None for a directory, to FIFO or to NULL. A
    path can hold bytes that are not UTF-8, as os.fsdecode writes them. In file text, arguments and
    variables, `@HOME@` is the temporary HOME and `@FAKE@` the fake ssh's directory."""

    name: str
    argv: list
    files: dict
    env: dict = dataclasses.field(default_factory=dict)  # None removes a variable
    tty: int | None = None  # columns, or None for pipes
    home: str = "home"
    modes: dict = dataclasses.field(default_factory=dict)
    stdout_tty: bool = True
    stderr_tty: bool = True
    lost: str | None = None  # "closed" or "hung up": what became of stdout, or of stderr with a 2
    brief: str | None = None  # one recorded line: "first", "hosts" or "config"
    label: str = ""

    def __post_init__(self):
        self.argv = [os.fsencode(word) for word in self.argv]
        self.files = {path: text.encode() if isinstance(text, str) else text for path, text in self.files.items()}

    def but(self, **change):
        return dataclasses.replace(self, **change)

    def show(self):
        out = [f"argv: {self.argv}", f"env: {self.env}", f"tty: {self.tty}", f"HOME: {self.home!r}"]
        out += [f"{path}: {text!r}" for path, text in self.files.items()]
        out += [f"mode {path}: {mode:o}" for path, mode in self.modes.items()]
        return "\n".join("    " + line for line in out)


@dataclasses.dataclass
class Result:
    code: object
    out: bytes
    err: bytes
    pid: int = 0
    seconds: float = 0
    restored: bool = True  # the terminal has the settings it had before
    changes: list = dataclasses.field(default_factory=list)

    def json(self, stream="out"):
        try:
            return json.loads(getattr(self, stream))
        except ValueError:
            raise Broken(f"wanted JSON on std{stream}, came {getattr(self, stream)[:200]!r}") from None


class Broken(Exception):
    """A promise that does not hold."""


class Skip(Exception):
    """A promise this machine cannot check."""


class Bench:
    """The binaries, and a directory of this process's own for the HOME of each run."""

    def __init__(self, root, keyway, other=None):
        self.root, self.keyway, self.other = pathlib.Path(root), keyway, other
        self.fake = self.root / "fake"
        self.seconds = SECONDS
        # One letter, so that a path is as long in every process and every run.
        for slot in "0123456789abcdefghijklmnopqrstuvwxyz":
            try:
                (self.root / slot).mkdir()
            except FileExistsError:
                continue
            self.slot = self.root / slot
            return
        sys.exit("too many jobs")

    def swap(self, text, home):
        if isinstance(text, bytes):
            return text.replace(b"@HOME@", os.fsencode(home)).replace(b"@FAKE@", os.fsencode(self.fake))
        return text.replace("@HOME@", str(home)).replace("@FAKE@", str(self.fake))

    def build(self, case):
        # The slot itself stays, or a process that starts now would take its name.
        for old in self.slot.iterdir():
            shutil.rmtree(old, ignore_errors=True)
        home = self.slot / case.home
        home.mkdir(parents=True)
        for path, text in case.files.items():
            at = home / path
            if text is None:
                at.mkdir(parents=True, exist_ok=True)
                continue
            at.parent.mkdir(parents=True, exist_ok=True)
            if text == FIFO:
                os.mkfifo(at)
            elif text == NULL:
                at.symlink_to("/dev/null")
            else:
                at.write_bytes(self.swap(text, home))
        return home

    def play(self, binary, cases):
        """Runs the cases one after another in one HOME."""
        home = self.build(cases[0])
        out = []
        for case in cases:
            before = tree(home)
            for path, mode in case.modes.items():
                if (home / path).exists():
                    (home / path).chmod(mode)
            started = time.monotonic()
            result = self.run(binary, home, case)
            result.seconds = time.monotonic() - started
            for path in case.modes:
                if (home / path).exists():
                    (home / path).chmod(stat.S_IMODE(before[path][0]))
            result.changes = changes(before, tree(home))
            out.append(result)
        return out

    def environment(self, home, case):
        env = {"HOME": str(home), "PATH": "@FAKE@:/usr/bin:/bin", "TERM": "xterm-256color", **case.env}
        env = {key: self.swap(value, home) for key, value in env.items() if value is not None}
        if not env["HOME"].startswith(str(self.root)) and os.path.exists(env["HOME"]):
            sys.exit(f"refused: HOME is {env['HOME']}")
        for entry in env["PATH"].split(":"):
            if entry.startswith(str(self.fake)):
                break
            # An empty entry is the working directory, which is HOME.
            if entry and not entry.startswith(str(home)) and os.path.exists(f"{entry}/ssh"):
                sys.exit(f"refused: the fake ssh is not ahead of {entry} on PATH")
        return env

    def run(self, binary, home, case):
        argv = [os.fsencode(binary)] + [self.swap(word, home) for word in case.argv]
        env = self.environment(home, case)
        if case.tty is not None:
            return on_terminal(argv, env, home, case, self.seconds)
        streams = {"stdout": subprocess.PIPE, "stderr": subprocess.PIPE}
        gone = None
        if case.lost and "closed" in case.lost:
            fd = "2" if "2" in case.lost else "1"
            argv = ["/bin/sh", "-c", f'exec "$0" "$@" {fd}>&-', *argv]
        elif case.lost:
            reader, gone = os.pipe()
            os.close(reader)
            streams["stderr" if "2" in case.lost else "stdout"] = gone
        child = subprocess.Popen(argv, env=env, cwd=home, stdin=subprocess.DEVNULL, **streams)
        if gone is not None:
            os.close(gone)
        try:
            out, err = child.communicate(timeout=self.seconds)
        except subprocess.TimeoutExpired:
            child.kill()
            child.communicate()
            return Result("timed out", b"", b"")
        return Result(child.returncode, out or b"", err or b"", child.pid)


def on_terminal(argv, env, home, case, seconds):
    lead, follow = os.openpty()
    fcntl.ioctl(follow, termios.TIOCSWINSZ, struct.pack("HHHH", 24, case.tty, 0, 0))
    before = settings(lead)
    said, say = os.pipe()
    ends = {name: os.pipe() for name in ("stdout", "stderr") if not getattr(case, f"{name}_tty")}
    shell = os.fork()
    if shell == 0:
        try:
            for fd in (lead, said, *(reader for reader, _ in ends.values())):
                os.close(fd)
            wait_as_a_shell(argv, env, home, follow, say, {name: writer for name, (_, writer) in ends.items()})
        finally:
            os._exit(1)
    # With no other copy of the follower open, the lead says when all output has come.
    for fd in (follow, say, *(writer for _, writer in ends.values())):
        os.close(fd)
    pid = struct.unpack("i", os.read(said, 4))[0]
    names = {name: reader for name, (reader, _) in ends.items()}
    got = {lead: b"", **{fd: b"" for fd in names.values()}}
    waiting, until, status = set(got), time.monotonic() + seconds, None
    while waiting:
        ready = select.select(list(waiting), [], [], max(until - time.monotonic(), 0))[0]
        if not ready:
            ended = select.select([said], [], [], 0)[0]
            status = "left a process at the terminal" if ended else "timed out"
            for each in (shell,) if ended else (pid, shell):
                os.kill(each, signal.SIGKILL)
            break
        for fd in ready:
            try:
                chunk = os.read(fd, 65536)
            except OSError:  # EIO: nobody has the follower open
                chunk = b""
            got[fd] += chunk
            if not chunk:
                waiting.remove(fd)
    code = status or struct.unpack("i", os.read(said, 4))[0]
    os.waitpid(shell, 0)
    # The follower cannot be asked: macOS takes it away with the session's leader.
    restored = settings(lead) == before
    # A write longer than the terminal's buffer can come out with a CR twice before a newline, in one
    # run of the same binary and not in the next: that is the terminal's doing.
    text = {fd: re.sub(rb"\r+\n", b"\r\n", chunk) if fd == lead else chunk for fd, chunk in got.items()}
    for fd in (said, *got):
        os.close(fd)
    out = text[names.get("stdout", lead)]
    err = text[names["stderr"]] if "stderr" in names else b"" if case.stdout_tty else text[lead]
    return Result(code, out, err, pid, restored=restored)


def wait_as_a_shell(argv, env, home, follow, say, streams):
    """Leads the session, and ends when the output has been read: macOS 15 throws away what is still
    in a terminal when its session's leader ends."""
    os.login_tty(follow)
    child = subprocess.Popen(argv, env=env, cwd=home, **streams)
    for fd in streams.values():
        os.close(fd)
    os.write(say, struct.pack("i", child.pid))
    code = child.wait()
    termios.tcdrain(0)
    os.write(say, struct.pack("i", code))
    os._exit(0)


def settings(fd):
    now = termios.tcgetattr(fd)
    now[3] &= ~getattr(termios, "PENDIN", 0)  # a state, not a setting
    return now


def tree(home):
    """Every path under HOME: its mode, what it holds, and for a file when it was last written."""
    out = {}
    for at in sorted(home.rglob("*")):
        seen = at.lstat()
        kind = {stat.S_IFREG: "", stat.S_IFDIR: "directory", stat.S_IFLNK: "link", stat.S_IFIFO: "fifo"}
        what = kind.get(stat.S_IFMT(seen.st_mode), "other")
        text = at.read_bytes() if not what else what
        out[str(at.relative_to(home))] = (seen.st_mode, text, 0 if what == "directory" else seen.st_mtime_ns)
    return out


def changes(before, after):
    out = []
    for path in sorted({**before, **after}):
        old, new = before.get(path), after.get(path)
        if old == new:
            continue
        if new is None:
            out.append(f"{visible(path)}: removed")
            continue
        verb = "new" if old is None else "written" if old[:2] != new[:2] else "touched"
        out.append(f"{visible(path)}: {verb}, {stat.S_IMODE(new[0]):04o} {contents(new[1])}")
    return out


def contents(text):
    if isinstance(text, str):
        return text
    now = time.time()
    stamp = lambda match: b"<now>\t" if abs(int(match[1]) - now) < 600 else match[0]
    text = re.sub(rb"^(\d{10})\t", stamp, text, flags=re.M)
    if len(text) <= 300:
        return f'"{visible(text)}"'.replace("\n", "\\n")
    lines = text.splitlines()
    return f'{len(text)} bytes in {len(lines)} lines, "{visible(lines[0])}" to "{visible(lines[-1])}"'


# --- What a person reads ----------------------------------------------------------------------


def visible(text):
    """Text with every character that cannot be seen written out, except the newline. A backslash is
    doubled only where it would read as one of these."""
    if isinstance(text, bytes):
        text = text.decode(errors="surrogateescape")
    text = re.sub(r"\\(?=[\\trxuU])", r"\\\\", text)
    out = []
    for c in text:
        if c == "\n" or c.isprintable():
            out.append(c)
        elif c in "\t\r":
            out.append({"\t": "\\t", "\r": "\\r"}[c])
        elif 0xDC80 <= ord(c) <= 0xDCFF:
            out.append(f"\\x{ord(c) - 0xDC00:02x}")
        else:
            out.append(f"\\x{ord(c):02x}" if ord(c) < 256 else f"\\u{ord(c):04x}" if ord(c) < 65536 else f"\\U{ord(c):08x}")
    return "".join(out)


def package_version():
    return json.loads((TESTS.parent / "package.json").read_text())["version"]


def plain(text):
    """Output without what no two runs share: how long ssh took."""
    return re.sub(rb"(\bin\s+|\[)\d+(\s*ms)", rb"\1<n>\2", text)


class Writer:
    """Turns results into the text of a block."""

    def __init__(self, bench):
        self.bench = bench

    def tidy(self, text):
        version = os.fsencode(package_version())
        text = re.sub(rb"^keyway " + re.escape(version) + rb"$", b"keyway <version>", plain(text), flags=re.M)
        home = os.fsencode(self.bench.slot / "home")
        text = text.replace(home, b"<home>").replace(os.fsencode(self.bench.fake), b"<fake>")
        if self.bench.root.name.encode() in text:
            raise Broken("a path under /tmp is in the output in two pieces; give the case a wider terminal")
        return text

    def lines(self, mark, text):
        text = self.tidy(text)
        if not text:
            return []
        lines = visible(text).split("\n")
        if lines[-1] == "":
            lines.pop()
        else:
            lines[-1] += "<no newline>"
        lines = [re.sub(r" $", "<space>", line) for line in lines]
        if len(lines) > 80:
            digest = hashlib.sha256(text).hexdigest()[:16]
            lines = [*lines[:12], f"... {len(lines)} lines in all, sha256 {digest} ...", *lines[-4:]]
        return [f"{mark}| {line}".rstrip() for line in lines]

    def command(self, case):
        words = [f"{key}={shlex.quote(value)}" for key, value in case.env.items() if value not in (None, OWN_SSH["PATH"])]
        words = [word for key, value in case.env.items() if value is None for word in ("env", "-u", key)] + words
        words += ["keyway"] + [shlex.quote(word.decode(errors="surrogateescape")) for word in case.argv]
        return visible(" ".join(words).replace("\n", "\\n"))

    def place(self, case):
        place = [case.label] if case.label else []
        if case.tty is not None:
            place.append(f"terminal {case.tty} wide")
            place += [f"{name} is a pipe" for name in ("stdout", "stderr") if not getattr(case, f"{name}_tty")]
        if case.lost:
            place.append(f"{'stderr' if '2' in case.lost else 'stdout'} {case.lost.removesuffix(' 2')}")
        return f"   ({', '.join(place)})" if place else ""

    def write(self, case, result):
        if case.brief:
            return [self.brief(case, result)]
        out = [f"$ {self.command(case)}{self.place(case)}", f"exit {result.code}"]
        together = case.tty is not None and case.stdout_tty and case.stderr_tty
        text = result.out.replace(b"\r\n", b"\n") if case.tty is not None and case.stdout_tty else result.out
        out += self.lines("tty" if together else "out", text)
        out += self.lines("err", result.err.replace(b"\r\n", b"\n") if case.tty is not None and case.stderr_tty else result.err)
        out += [f"file| {line}" for line in result.changes]
        if not result.restored:
            out.append("the terminal's settings are not restored")
        return out

    def brief(self, case, result):
        if result.changes:
            raise Broken(f"{self.command(case)} changed {result.changes}")
        if case.brief == "first":
            out = result.out
            if out.startswith(b"{\n"):
                out = json.dumps(json.loads(out), ensure_ascii=False).encode() + b"\n"
            first = self.lines("out", out.lstrip(b"\n"))[:1] + self.lines("err", result.err)[:1]
            return "   ".join([self.command(case) + self.place(case), f"exit {result.code}", *first])
        if case.brief == "hosts":
            hosts = [line.split("\t")[1] for line in result.out.decode().splitlines()]
            more = [f"and {len(hosts) - 12} more"] if len(hosts) > 12 else []
            odd = [f"exit {result.code}"] if result.code != (0 if hosts else 1) else []
            found = " ".join(hosts[:12] + more) or "nothing"
            return "   ".join([visible(case.argv[-1]) + self.place(case), f"-> {found}", *odd, *self.lines("err", result.err)])
        text = visible(self.tidy(case.files[".ssh/config"])).replace("\n", "\\n")
        if result.code == 2 and result.err:
            return f"{text}   -> {result.json('err')['reason']}"
        document = json.loads(self.tidy(result.out))
        if result.code != (0 if document["hosts"] else 1) or result.err:
            raise Broken(f"{self.command(case)} on {text}: exit {result.code}, {result.err!r}")
        said = [", ".join(" ".join(host["names"]) for host in document["hosts"]) or "nothing"]
        said += [f"{warning['kind']}: {warning['message']}" for warning in document["warnings"]]
        return f"{text}   -> " + visible("   ! ".join(said))


# --- What is recorded -------------------------------------------------------------------------


@dataclasses.dataclass
class Block:
    """Runs recorded under one name. Cases next to each other with the same files share a HOME."""

    name: str
    cases: list
    system: bool = False  # its text is the system's own: an error text, a shell


def fixture(name):
    home = TESTS / "fixtures" / name
    return {str(at.relative_to(home)): at.read_bytes() for at in sorted(home.rglob("*")) if at.is_file()}


def one(text):
    return {".ssh/config": text}


def on(home, *runs, **more):
    """Cases in a fixture's HOME, or in one with these files. A run is a command line, or a list of
    words, or either of them with what is special about it."""
    files = fixture(home) if isinstance(home, str) else home
    more.setdefault("label", home if isinstance(home, str) else "")
    out = []
    for run in runs:
        run, special = run if isinstance(run, tuple) else (run, {})
        out.append(Case("", shlex.split(run) if isinstance(run, str) else run, files, **{**more, **special}))
    return out


TOPICS = {}


def topic(function):
    TOPICS[function.__name__] = function
    return function


SEEDED = ".local/state/keyway/history"
OWN_SSH = {"PATH": "@HOME@/bin:@FAKE@:/usr/bin:/bin"}
NO_SSH = {"PATH": "/nonexistent-path"}
NO_HOME = {"HOME": "/nonexistent-home"}
RUNNABLE = {"bin/ssh": 0o755}


@topic
def help():
    pages = ["--help", "help pick", "help list", "help inspect", "help doctor", "help help"]
    return [
        Block("each page", on("home", *pages)),
        Block("the page at a terminal", on("home", "--help", "ls -h", tty=80)),
        Block("a narrow and a wide terminal", on("home", ("--help", {"tty": 40}), ("help pick", {"tty": 30}), ("--help", {"tty": 200}))),
        Block("COLUMNS and no terminal", on("home", "help list", env={"COLUMNS": "50"})),
        Block("help wins over an unknown option and over --json", on(
            "home", "--bogus -h", "ls --bogus --help", "--help --json", "doctor extra -h", brief="first")),
        Block("an unknown topic", on("home", "help lst", "help nosuch --json", "help list extra")),
    ]


@topic
def usage():
    argv = [
        "", "new consul", "pick", "pick list", "-- list", "-- -h", "a -- -h", "-- -- -l", "--", ["\x1b]0;x\x07", "zz"], "-", "db list",
        "lst", "inspect list", "inspect new consul", "inspect -- -x", "inspect web --json", "--json inspect web", "inspect",
        "inspekt x", "pick inspect", "doctor -l", "doctor extra", "doctor a b", "doctor -- extra", "doctor --bogus", "pick doctor",
        "-- doctor", "db doctor", "doctr", "list --json", "--json ls web", "list --list --json", "ls --json -l", "list", "ls new consul",
        "list -- -x", "web --list", "-l web", "-l", "--list -- -x y", "ls -l", "pick -l web", "ls --recent", "list web --recent",
        "--recent ls web", "ls --recent --json", "ls --recent -l", "ls -- --recent", "--recent", "-l --recent", "inspect db --recent",
        "-h", "--help", "db -h", "ls --help", "list -h", "pick --help", "--help ls", "help", "help ls", "doctor --help", "help --help",
        "help list extra", "help lst", "-h --bogus", "--bogus", "-lh", "-l -x", "--bogus -x", "--json", "pick --json", "--print",
        "pick --print web", "web --print", "--print --json", "--json --non-interactive --print -- list", "--print -- --json",
        "ls --print", "inspect x --print", "doctor --print", "-l --print", "-l --json", "pick -l --print", "help --json", "pick --bogus",
        "--version", "-V", "-v", "db -V", "ls -V", "pick --version", "doctor -V", "inspect -V", "doctor extra -V", "--version --jsn",
        "--no-color web", "--non-interactive web", "--no-colour", "help nosuch --json", "--bogus --json", "--jsn ls",
    ]
    return [
        Block("which command the words are", on("words", *argv, brief="first")),
        Block("an unknown option", on("home", "--bogus", "--prnt", "list --lsit", "ls --jsn", "ls --print")),
        Block("a missing query and one too many", on("inspect", "inspect", "doctor extra")),
        Block("a failure under --json is one line on stderr", [
            *on("inspect", "inspect zzz --json", "inspect consul --json", "inspect stg-broken --json"),
            *on("slow", "inspect stg-slow --json"),
            *on("empty", "ls --json"),
            *on("home", "pick --json", "help nosuch --json", ("ls --json", {"env": NO_HOME})),
            *on("cycle", "inspect zzz --json"),
        ]),
        Block("an error at a terminal", on("home", "--bogus", "--bogus --no-color", "help lst", "ls --jsn", tty=60)),
        Block("bytes that are not UTF-8", on("home", ["--print", b"only-host\xff"], ["ls", b"\xff"], [b"--\xff"])),
    ]


@topic
def doctor():
    return [
        Block("a sound setup", on("ui", "doctor", "doctor --json", env={"TERM": None})),
        Block("no hosts", on("empty", "doctor", "doctor --json", env={"TERM": None})),
        Block("a skipped include", on("cycle", "doctor", "doctor --json")),
        Block("ssh -G fails", on("broken", "doctor", "doctor --json")),
        Block("ssh -G gives no answer", on("slow", "doctor")),
        Block("no ssh", on("ui", "doctor", env=NO_SSH)),
        Block("no config", on("ui", "doctor", "doctor --json", env=NO_HOME)),
        Block("names ssh refuses", on("shell", "doctor", "doctor --json")),
        Block("a host named doctor", on("named-doctor", "doctor", "pick doctor", "-- doctor", ("doctor", {"tty": 100}))),
        Block("colour reaches only the bracketed token", on(
            "empty", ("doctor", {"env": {"TERM": None, "CLICOLOR_FORCE": "1"}}), ("doctor", {"env": {"CLICOLOR_FORCE": "1", "NO_COLOR": "1"}}))),
        Block("why the picker would not open", on("ui", "--non-interactive doctor", ("doctor", {"env": {"TERM": "dumb"}}))),
        Block("a checklist at a terminal", [
            *on("ui", "doctor", tty=100), *on("broken", ("doctor", {"tty": 80}), ("doctor", {"tty": 50}), env={"TERM": "dumb"}),
            *on("warns", "doctor", tty=80)]),
        Block("only one stream is a terminal", on("broken", ("doctor", {"stderr_tty": False}), ("doctor", {"stdout_tty": False}), tty=100)),
    ]


@topic
def inspect():
    return [
        Block("the host, what ssh says and the command", on("inspect", "inspect stg-consul1", "inspect stg-consul1 --json")),
        Block("a query and an alias", on("inspect", "inspect consul1.stg", "inspect consul 1", "inspect list --json", brief="first")),
        Block("several matches", on("inspect", "inspect consul")),
        Block("no match, and a typo in the command word", on("inspect", "inspect zzz", "inspekt stg-consul1 zzz")),
        Block("ssh -G fails", on("inspect", "inspect stg-broken")),
        Block("ssh -G gives no answer", on("slow", "inspect stg-slow")),
        Block("no ssh", on("inspect", "inspect stg-consul1", env=NO_SSH)),
        Block("a warning goes into the document", on("cycle", "inspect solo --json", "inspect solo")),
        Block("a name the shell would misread", on("shell", "inspect -- 'we$b'", "inspect -- -dash", "inspect --json -- 'we$b'")),
        Block("a fix quotes the query", on("inspect", ["inspect", "'stg", "--non-interactive"])),
        Block("a name that prefixes another", on("names", "inspect web --json")),
        Block("at a terminal", on("inspect", "inspect stg-consul1", "inspect consul", ("inspect stg-consul1", {"stdout_tty": False}), tty=80)),
    ]


@topic
def list_():
    recent = {**fixture("ui"), SEEDED: "1794556700\tnewstg-consul2\n1794556790\tlab-b\n"}
    return [
        Block("every host in the order of the files", on("ui", "ls", "--list", "ls --json")),
        Block("a query puts the best first", on("ui", "ls new consul", "-l new consul", "ls zzz")),
        Block("a query in JSON", on("inspect", "list consul --json", "ls zzz --json")),
        Block("by address, and not by an inherited value", [*on("names", "ls 192.0.2.3"), *on("home", "ls ops")]),
        Block("three columns when ENV is empty", [*on("flat", "--list"), *on("tabs", "--list")]),
        Block("control characters print as spaces", on("controls", "--list", "ls --json", ("ls", {"tty": 80}))),
        Block("a command word is not a query", on("words", "list")),
        Block("a warning", on("cycle", "ls", "ls --json")),
        Block("the last used first", on(recent, "ls --recent", "ls --recent --json lab", "ls --recent newstg", "ls newstg")),
        Block("no hosts", on("empty", "ls", "--list")),
        Block("a table at a terminal", on("ui", "ls", "ls consul", "ls zzz", ("ls", {"tty": 40}), "--no-color ls lab", "ls --json lab-a", tty=80)),
        Block("only one stream is a terminal", on("ui", ("ls lab", {"stderr_tty": False}), ("ls lab", {"stdout_tty": False}), tty=80)),
        Block("a command word that is a host too, at a terminal", [*on("words", "list", "ls", tty=80), *on("command-words", "ls", "doctor", tty=80)]),
        Block("wide letters in a narrow table", [
            *(case for width in (14, 23, 24, 31, 40, 57) for case in on(one(
                "# \u0e01\u0e33 \u0e25\u0e33 \uff76\uff9e \U0001f469\u200d\U0001f4bb \u1780\u17d2\u1780 \U0001f1f9\U0001f1ed \u26a0\ufe0f "
                + "long " * 12 + "\nHost db\n"), "ls", tty=width))]),
        Block("3000 hosts", on(one("".join(f"# note {n}\nHost web-{n:05} alias-{n}\n" for n in range(3000))), "ls", "ls --json w9", "alias-77", "w")),
    ]


@topic
def pick():
    return [
        Block("one match becomes ssh", on("home", "", "--non-interactive", ("", {"env": {"TERM": "dumb"}}))),
        Block("several matches", on("ui", "", "consul", "--non-interactive")),
        Block("no match", on("ui", "zzz", "--non-interactive zzz", "lst zzz")),
        Block("an exact name", [
            *on("names", "--non-interactive web", "--non-interactive pg-primary", brief="first"),
            *on("aliased", "--non-interactive bastion", brief="first"), *on("repeated", "--non-interactive bastion", "shared", brief="first")]),
        Block("a loose match", on("names", "postgres", "--non-interactive postgres")),
        Block("a suggested command pastes", [
            *on("shell", "--non-interactive we", "--non-interactive dash", "--non-interactive -- -dash"),
            *on("named-doctor", "--non-interactive docto", "--non-interactive pick doctor")]),
        Block("no hosts", on("empty", "")),
        Block("no config", on("home", "", env=NO_HOME)),
        Block("no ssh", on("home", "", env=NO_SSH)),
        Block("a warning comes first and once", [*on("cycle", ""), *on("warns", "", "zzz", "warm-a", "--non-interactive")]),
        Block("a host named like a command", on("words", "pick list", "-- list", "web list")),
        Block("hosts with odd names", on(
            one("Host ls\nHost it's\nHost a.b\nHost -x\nHost ^web\nHost web-2\nHost db$\nHost db-2\n"),
            "-- ls", "pick ls", ["it's"], "--print -- -x", "--print -- ^web", "--print -- 'db$'", "--print a b")),
        Block("control characters in the query", on("home", ["\x1b]0;x\x07 zz", "--non-interactive"])),
        Block("a warning at a terminal", on("warns", "warm-a", tty=80)),
    ]


@topic
def print_():
    json_ = "--print --json --non-interactive"
    return [
        Block("the host and nothing else", on(
            "inspect", "--print --non-interactive -- stg-consul1", "--print --non-interactive -- consul1.stg",
            "pick --print --non-interactive stg-consul1", "--non-interactive stg-consul1 --print")),
        Block("in JSON", on("inspect", f"{json_} -- consul1.stg")),
        Block("a warning is left out of the JSON", on("warns", f"{json_} warm-a", "--print --non-interactive warm-a")),
        Block("a loose match", on("names", "--print db-pr", f"{json_} db-pr")),
        Block("exits as pick does", on("names", f"{json_} zzz", "--print --json zzz", f"{json_} web", json_, "--print --json")),
        Block("two hosts with one name", on("repeated", "--non-interactive --print bastion", "--non-interactive --print shared")),
        Block("a config error", on("empty", f"{json_} x")),
        Block("--json without --print", on("names", "--json", "pick --json web")),
        Block("in $(...) at a terminal the host is saved", on(
            "ui", "--print lab-a", "--print --json lab-b", tty=80, stdout_tty=False)),
        Block("a history that cannot be saved", on(
            {**fixture("ui"), ".local/state/keyway": "in the way"}, "--print --json lab-a", "--print lab-a", tty=80, stdout_tty=False)),
    ]


@topic
def fallback():
    flags = ["", "--non-interactive", "--print", "--print --json"]
    whole = [("ui", "ssh lab-a"), ("ui", "ssh -- lab-a"), ("ui", "ssh ssh://lab-a"), ("names", "ssh web"), ("names", "ssh pg-primary")]
    more = ["ssh lab-a -p 22", "ssh -p 22 deploy@lab-a", "ssh deploy@lab-a", "ssh -J a,b lab-a uptime", "ssh ssh://lab-a:2200", "ssh -v lab-a"]
    near = ["newstg-consl1", "newstg-consul9", "ssh newstg-consl1", "deploy@newstg-consl1"]
    with_flags = lambda queries: [[*flag.split(), query] for query in queries for flag in flags]
    return [
        Block("a pasted command that is only a host", [
            case for home, query in whole for case in on(home, *with_flags([query]), brief="first")]),
        Block("a pasted command with more in it", on("ui", *with_flags(more), brief="first")),
        Block("a pasted command that names no host exactly", [
            *on("names", ["ssh postgres"]), *on("ui", ["ssh -v lab"], ["ssh -p 22 deploy@lab-a uptime"], ["--print", "--json", "ssh -p 22 deploy@lab-a uptime"])]),
        Block("a near name", on("ui", *with_flags(near), *([word, query] for query in near for word in ("ls", "inspect")), brief="first")),
        Block("the near names", [*on("ui", "newstg-consul9", "--print --json newstg-consl1"), *on("many", "host-1x")]),
    ]


@topic
def host_names():
    names = [
        "ops@web", "a@b@web", "ssh://web", "ssh://ops@web:22/", "ssh://web.", "we$b", "ops@we$b", "a,$b", "a,b", "-x", "@web", "ops@",
        "ssh://", "ssh://web/x", "ssh://web:0",
    ]
    lines = [
        "web web-1 db.corp a#b a=b a+b a_b café ^web db$ob", "web a%b ::1 [::1] a:b a/b ~x SSH://web sftp://web ssh:web .", "web ops@web",
        "ops@web w*", "ops@web w* !web", "ops@*", "ops@web ops@db",
    ]
    return [
        Block("a name ssh refuses is a warning and still a host", on(
            "shell", "ls", "ls --json", "--non-interactive 'we$b'", "--print --non-interactive 'we$b'")),
        Block("each name is one warning", [
            case for name in names for case in on(one(f'Host "{name}"\nUser x\nHost "{name}"\n'), "ls --json", brief="config")]),
        Block("which lines are a warning", [case for line in lines for case in on(one(f"Host {line}\n"), "ls --json", brief="config")]),
        Block("a block that scopes the file counts too", on(
            {**one("Host ops@*\nInclude inner\n"), ".ssh/inner": "Host ops@web we*\n"}, "ls")),
    ]


@topic
def config():
    table = lambda texts, more=None: [case for text in texts for case in on({**one(text), **(more or {})}, "ls --json", brief="config")]
    under = lambda files: {f".ssh/{path}": text for path, text in files.items()}
    scoped = ["Host a", "Host a !web w*", "Host w*", "Match all", "Match host x"]
    subs = under({"sub/x": "Host plain\n", "sub-2/x": "Host hyphen\n", "sub*/x": "Host star\n"})
    hidden = under({"d/x": "Host seen\n", "d/.h": "Host hidden\n", ".d/x": "Host inside\n"})
    circle = under({f"d/{n}": f"Host h{n}\nMatch all\nInclude d/*\n" for n in range(3)})
    locked = {**one("Include locked.conf\nInclude [\nHost kept\n"), ".ssh/locked.conf": "Host locked-host\n"}
    refused = {**one("Host a\nMatch exec true\nHost b\nInclude ${UNSET}/x\nInclude ~root/x\nHost c\n")}
    out = [
        Block("the hosts in the order ssh reads them", on("config", "ls", "doctor")),
        Block("an Include deeper than sixteen", on("deep", "ls", "doctor")),
        Block("an Include that cannot be read, and a bad one", on(locked, "ls", "ls --json", "doctor", modes={".ssh/locked.conf": 0})),
        Block("the config cannot be read", on(one("Host a\n"), "ls", "ls --json", "doctor", modes={".ssh/config": 0})),
        Block("what a Host line names", table([
            "Host web !web\n", "Host !web web db\n", "Host web-1 db !web*\n", "Host web db !w?b\n", "Host web !WEB !we !webs\n", "Host 'web'\n",
            "Host 'it\"s' \"it's\"\n", 'Host a\\"b\n', "Host a\\b\n", "Host a\\ b\n", "Host =eq\nHost==eq\n", '"Host" web\n', "Host web\x0c\n",
            "Host web\u00a0db\n", b"Host caf\xe9 web\n", "Host w\u200beb db\n", "Host w\u202eeb db\n"])),
        Block("a HostName is searched as ssh reads it", [
            case for line in ('"HostName" h1.test', "HostName 'h1.test'", "HostName h1.test\x0c")
            for case in on(one(f"Host web\n{line}\n"), "ls --json h1.test", brief="config")]),
        Block("an Include inside a block", table([f"{line}\n  Include inner\n" for line in scoped], under({"inner": "Include deeper\n", "deeper": "Host web\n"}))),
        Block("an Include that a block disables", [
            *table(["Host a\nInclude inner\n", "Host a\nInclude inner\nMatch all\nInclude inner\n"], under({"inner": "Host web\nHost db\n"})),
            *table(["Host a\nInclude inner\n"], under({"inner": "User ops\nHost *\nUser x\n"}))]),
        Block("the files an Include finds", table(["Include sub*/x\n", "Include su**/x\n", "Include sub\\*/x\n", "Include 'sub/x'\n"], subs)),
        Block("a wildcard matches no leading dot", table([f"Include {at}\n" for at in ("d/*", "d/.h*", "d/[.]h*", ".d/*", "*/x")], hidden)),
        Block("files that all include each other", on({**one("Include d/*\n"), **circle}, "ls", "doctor")),
        Block("a pattern keyway does not judge", on(refused, "ls")),
        Block("odd files", table(["", "\n", "#", "Host", "Host *\n", "\ufeff", "\ufeffHost a", "Host a\rHost b\n", "Host a"])),
        Block("combining marks match as scalars", on(
            one("Host \u0130db_\u00e9 e\u0301_prod1Lab\nHost \u0e25\u0e39\u0e01\u0e04\u0e49\u0e321db\n"),
            *(["ls", query] for query in ("e\u0301", "e\u0301p", "\u0e39", "i\u0307$", "'\u0e39\u0e01")), brief="hosts")),
        Block("a long line", on(one("Host a\n" + "Host b" * 9000), "ls")),
        Block("no config, and a directory in its place", [*on({}, "ls"), *on(one(None), "ls")]),
    ]
    if not MAC:  # APFS refuses such a name
        files = {**one("Include d/*\n"), ".ssh/d/x": "Host web\n", os.fsdecode(b".ssh/d/caf\xe9"): "Host db\n"}
        out.append(Block("a file name that is not UTF-8", on(files, "ls"), system=True))
    return out


@topic
def history():
    db = one("Host db\nHost web\n")
    at = lambda run: (run, {"tty": 80})
    full = "".join(f"17000000{n % 100:02}\tdb\n" for n in range(4700))
    out = [
        Block("a connection is one line in a private file", on(db, at("db"), at("web"), at("--print db"), at("--print --json web"))),
        Block("nothing is saved without a terminal, or when nothing is chosen", on(
            db, "db", "--non-interactive db", at("--non-interactive web"), at("ls"), at("inspect db"), at("--print zzz --non-interactive"))),
        Block("XDG_STATE_HOME", on(db, ("db", {"env": {"XDG_STATE_HOME": "@HOME@/state dir"}}), ("db", {"env": {"XDG_STATE_HOME": "relative"}}), tty=80)),
        Block("a history the reader cannot use", [
            case for text in ("not a history\n\0\1\n5\n", "5\tweb", "5\tweb\n", None)
            for case in on({**db, SEEDED: text}, "ls --recent", label=f"history: {text!r}", brief="hosts")]),
        Block("a long history is read from its end", on(
            {**one("Host web\nHost db\nHost api\n"), SEEDED: "5\tweb\n" + "1700000000\tdb\n" * 20_000 + "5\tapi\n"}, "ls --recent")),
        Block("a history that is /dev/null", on({**db, SEEDED: NULL}, at("db"), "ls --recent")),
        Block("a history that is a FIFO", on({**db, SEEDED: FIFO}, at("db"), "ls --recent"), system=True),
        Block("an old history that is a FIFO", on({**db, SEEDED + ".old": FIFO}, at("db"), "ls --recent")),
        Block("a history that cannot be written", [
            *on({**db, SEEDED: None}, at("db")), *on({**db, ".local/state": "x"}, at("db")),
            *on({**db, ".local/state/keyway": None}, at("db"), modes={".local/state/keyway": 0o500})]),
    ]
    for torn in ("170000", "1700000000\tdb", "1700000000\tdb\n17", "\n", "\0"):
        out.append(Block(f"after a line cut short: {torn!r}", on({**db, SEEDED: torn}, at("web"), "ls --recent")))
    for size in (65_536 - 14, 65_536 - 13, 65_536):
        out.append(Block(f"a history of {size} bytes", on({**db, SEEDED: full[:size]}, at("db"), at("web"))))
    return out


@topic
def streams():
    runs = ["ls", "ls --json", "--print db", "db", "nope", "--json x", "--help", "-V", "inspect db --json", "doctor --json"]
    cases = [(run, {"lost": lost}) for lost in ("closed", "hung up", "closed 2", "hung up 2") for run in runs]
    return [
        Block("a stream that is closed or that nobody reads", on(one("Host db\nInclude config\n"), *cases, brief="first")),
        Block("the environment decides the colour", on("home", *(
            ("help list", {"env": env}) for env in (
                {}, {"CLICOLOR_FORCE": "1"}, {"CLICOLOR_FORCE": "1", "NO_COLOR": "1"}, {"CLICOLOR_FORCE": "0"},
                {"CLICOLOR_FORCE": "1", "TERM": "dumb"})), brief="first")),
        Block("an error honours --no-color until a double dash", on(
            "home", "--bogus", "--bogus --no-color", "--no-color --bogus", "--bogus -- --no-color", env={"CLICOLOR_FORCE": "1"}, brief="first")),
    ]


@topic
def ssh():
    db = one("Host db\n")
    script = lambda body: {**db, "bin/ssh": f"#!/bin/sh\n{body}\n"}
    both = lambda body, *runs: on(script(body), *(runs or ("db", ("db", {"tty": 80}))), env=OWN_SSH, modes=RUNNABLE)
    log = """printf '[%s]' "$@" >>"$HOME/calls"; echo >>"$HOME/calls"; exec @FAKE@/ssh "$@\""""
    asked = ["db", "--print db", "ls", "inspect db", "doctor", "--version", "--help", "nope"]
    hangs = "[ $1 = -V ] && exec @FAKE@/ssh -V\necho user x\nsleep 9"
    answers = {
        "a config error": "echo '/c: line 12: Bad configuration option: foo' >&2; echo '/c: terminating' >&2; exit 255",
        "no line number": "echo 'line one: no number' >&2; exit 3",
        "no message": "exit 7",
        "a signal": "kill -9 $$",
        "odd values": "printf 'user a\\nhostname \\033[31mh\\nport\\nport 1\\nport 2\\nproxyjump  j \\nremotecommand\\n'",
        "a version with blank lines": "printf '\\r\\n  OpenSSH_x \\r\\nmore\\n' >&2",
        "bytes that are not UTF-8": "printf 'hostname a\\377b\\nuser \\342\\200\\256z\\n'; printf 'v\\377\\n' >&2",
        "nothing at all": "true",
    }
    return [
        Block("what is asked of it", on(script(log), *asked, env=OWN_SSH, modes=RUNNABLE)),
        Block("its exit code is keyway's", both("exit 42")),
        Block("signals reach it", [*both("yes | head -1"), *both("kill -TERM $$; echo survived"), *both("kill -INT $$; echo survived")]),
        Block("it inherits three files", both("echo $#; for n in 3 4 5 6 7 8 9; do (: >&$n) 2>/dev/null && echo $n is open; done; true")),
        Block("it inherits the environment", both("env | sort | grep -v -e ^_= -e ^PWD= -e ^OLDPWD= -e ^SHLVL= -e ^__CF")),
        *(Block(f"it answers with {name}", both(body, "inspect db", "doctor")) for name, body in answers.items()),
        Block("it does not end", both(hangs, "inspect db", "doctor")),
        Block("a script with no #!", on(
            {**db, "bin/ssh": 'echo "$0 $*"; [ $1 = -V ] || exit 7\n'}, "db", "inspect db", "doctor", env=OWN_SSH, modes=RUNNABLE), system=True),
        Block("one that cannot run", [
            *on({**db, "bin/ssh": "#!/bin/sh\necho wrong\n"}, "db", "inspect db", "doctor", env={"PATH": "@HOME@/bin"}, modes={"bin/ssh": 0o644}),
            *on({**db, "bin/ssh": "#!@HOME@/none\n"}, "db", "inspect db", "doctor", env={"PATH": "@HOME@/bin"}, modes=RUNNABLE)]),
        Block("the first that can run is taken", [
            *on({**db, "bin/ssh": "#!/bin/sh\necho wrong\n"}, "db", env=OWN_SSH, modes={"bin/ssh": 0o644}), *on({**db, "bin/ssh": None}, "db", env=OWN_SSH)]),
        Block("an empty entry on PATH is the working directory", [
            case for path in ("@HOME@/none:", ":@HOME@/none")
            for case in on({**db, "ssh": '#!/bin/sh\necho "here $*"\nexit 7\n'}, "db", env={"PATH": path}, modes={"ssh": 0o755})]),
    ]


@topic
def ranking():
    fleet = []
    for env, label in (("prod", "Production"), ("stg", "Staging"), ("lab", "Lab")):
        for role, what in (("web", "nginx front"), ("db", "Postgres primary"), ("api", "public API"), ("consul", "service discovery")):
            fleet += [f"# {what} {n} ({label})\nHost {env}-{role}{n:02} {role}{n}.{env}\n  HostName {env}{n}.{role}.test\n" for n in (1, 2)]
        fleet.append(f"# jump host for {label}\nHost {env}-bastion\n  User ops\n")
    fleet += [f"Host {name}\n" for name in "Db-web webdb01 prod.web_1 apiProd PRODAPI web w-e-b xwebx new-web web-new bastion10 consul101 ลูกค้า-db café".split()]
    queries = """
        web w we wb pw p-w prodweb prod.web web1 web01 01 1 2 10 101 db d b dw dbweb api API Api apip papi consul cons csl cnsl bastion bast
        stg s st sw lab l labdb ops postgres Postgres primary nginx front jump test prod1.web web1.prod ลูกค้า ลูก ค้า cafe café é zzz
        ^web ^prod web$ 01$ ^web$ ^prod$ 'web 'Web 'pw ' ^ $ ! !web !prod !^prod !01$ \\web \\^web \\'web
    """.split() + [
        "prod web", "web prod", "p w", "w 1", "web 1", "prod db 2", "stg !web", "!prod web", "'web !lab", "^stg 01$", "db primary", "jump lab",
        "service 2", "Production web", "production web", "prod prod", "web web", " web ", "a p i", "ops prod", "prod-web1", "prod-wbe01", "stg_db01",
        "lab-consl01", "root@web", "root@prod-web01", "ssh prod-web01", "ssh -p 22 prod-web01", "scp prod-web01",
    ]
    files = one("".join(fleet))
    return [
        Block("which hosts a query finds, the best first", on(files, *(["ls", "--", query] for query in queries), brief="hosts")),
        Block("what is bold", on(files, *(["ls", "--", query] for query in ("web", "pw", "'web", "^prod db", "prod 1", "ลูก", "papi", "nginx lab")), tty=100)),
    ]


# --- Promises ---------------------------------------------------------------------------------

PROMISES = {}


def promise(function):
    PROMISES[function.__name__] = function
    return function


def in_parts(count):
    """A promise with many inputs, `function(bench, mine)`, as several that run side by side. `mine`
    picks a part's share of a list."""

    def register(function):
        for n in range(count):
            PROMISES[f"{function.__name__} {n + 1}/{count}"] = lambda bench, n=n: function(bench, lambda items: list(items)[n::count])

    return register


def want(what, came, wanted):
    if came != wanted:
        raise Broken(f"{what}: wanted {str(wanted)[:400]!r}, came {str(came)[:400]!r}")


class Shell:
    """keyway in one HOME, for a promise that takes several runs."""

    def __init__(self, bench, home, **more):
        self.bench, self.more = bench, more
        self.files = home
        self.home = bench.build(on(home, "")[0])

    def run(self, words, **special):
        case = on(self.files, words, **{**self.more, **special})[0]
        started = time.monotonic()
        result = self.bench.run(self.bench.keyway, self.home, case)
        result.seconds = time.monotonic() - started
        return result

    def text(self, words, **special):
        result = self.run(words, **special)
        want(f"the exit code of {words}", result.code, 0)
        return result.out.decode()


@promise
def the_version_is_the_packages(bench):
    shell = Shell(bench, "home", env=NO_SSH)
    for command in ("", "pick ", "doctor ", "inspect ", "ls "):
        for flag in ("-V", "--version", "-v"):
            result = shell.run(command + flag)
            want(command + flag, (result.code, result.out, result.err), (0, f"keyway {package_version()}\n".encode(), b""))


@promise
def help_for_a_command_is_one_page_however_it_is_asked(bench):
    shell = Shell(bench, "home")
    for command, names in (("list", ("list", "ls")), ("doctor", ("doctor",)), ("inspect", ("inspect",)), ("pick", ("pick",))):
        page = shell.text(f"help {command}")
        want("the first line", page.startswith(f"\n  ▌ keyway {command} ") or (command, page[:60]), True)
        for name in names:
            for words in (f"{name} --help", f"{name} -h", f"--help {name}", f"help {name}"):
                want(words, shell.text(words), page)
    for page in ("--help", "help list"):
        text = shell.text(page)
        want("escapes on a pipe", "\x1b" in text, False)
        want("lines that end in a space", [line for line in text.splitlines() if line.endswith(" ")], [])


@promise
def kw_is_the_same_program_under_a_short_name(bench):
    shell = Shell(bench, "inspect")
    short = shell.home / "kw"
    short.symlink_to(bench.keyway)
    for words in ("--version", "ls", "ls --json", "inspect stg-consul1", "--bogus", "--help"):
        case = on("inspect", words)[0]
        runs = [bench.run(binary, shell.home, case) for binary in (bench.keyway, short)]
        want(words, *((run.code, run.out, run.err) for run in runs))


@promise
def a_read_only_home_stays_as_it_was(bench):
    shell = Shell(bench, "ui", env={"PATH": "@FAKE@-read-only:/usr/bin:/bin"})
    paths = [shell.home, *shell.home.rglob("*")]
    for at in paths:
        at.chmod(0o555 if at.is_dir() else 0o444)
    look = lambda: {at: (at.lstat().st_mode, at.lstat().st_mtime_ns, at.is_file() and at.read_bytes()) for at in [shell.home, *shell.home.rglob("*")]}
    before = look()
    try:
        for words in ("ls --json", "inspect lab-a --json", "doctor --json", "ls --recent --json"):
            result = shell.run(words)
            want(words, (result.code, result.err, result.out[:2]), (0, b"", b"{\n"))
        want("HOME", look(), before)
        want("what the fake says to a connection", shell.run("lab-a").code, 99)
    finally:
        for at in paths:
            at.chmod(0o755)


@promise
def doctor_says_one_thing_in_text_and_in_json(bench):
    docs = (TESTS.parents[2] / "docs/scripting.md").read_text()
    table = docs.split("### `doctor --json`")[1].split("| Check")[1].split("\n\n")[0]
    documented = re.findall(r"^\| `(\w+)`", table, re.M)
    want("the documented checks", documented, ["config", "hosts", "include", "ssh", "resolve", "terminal"])
    seen = set()
    for home, code in (("ui", 0), ("empty", 2), ("cycle", 0), ("broken", 2), ("shell", 0)):
        shell = Shell(bench, home)
        text, document = shell.run("doctor"), shell.run("doctor --json")
        want(f"{home}: exit codes and stderr", (text.code, text.err, document.code, document.err), (code, b"", code, b""))
        report = json.loads(plain(document.out))
        lines = ["[doctor] " + " ".join(f"{key}={report['summary'][key]}" for key in ("ok", "warn", "fail")), f"[doctor] config={report['config']}"]
        for check in report["checks"]:
            lines.append(f"[{check['status']}] {check['name']}: {check['detail']}" + (f"; {check['fix']}" if "fix" in check else ""))
        want(f"{home}: the text", plain(text.out).decode().splitlines(), lines)
        names = [check["name"] for check in report["checks"]]
        want(f"{home}: checks in the documented order", names, sorted(names, key=documented.index))
        seen.update(names)
    want("the checks these runs reach", sorted(seen), sorted(documented))


@promise
def a_checklist_fits_its_terminal(bench):
    shell = Shell(bench, "broken", env={"TERM": "dumb"})
    for width in range(40, 121, 8):
        result = shell.run("doctor", tty=width)
        text = result.out.decode().replace("\r\n", "\n")
        want(f"escapes at {width}", "\x1b" in text, False)
        want(f"lines longer than {width}", [line for line in text.splitlines() if len(line) > width], [])
        want(f"the last line at {width}", text.splitlines()[-1], "  3 ok · 1 warning · 1 failed")


@promise
def a_history_changes_nothing_a_script_sees(bench):
    seeded = {**fixture("ui"), SEEDED: "1794556700\tnewstg-consul2\n1794556790\tlab-b\n"}
    for words in ("ls", "ls consul", "ls --json", "--list", "inspect lab-a --json", "inspect consul --json", "consul --json",
                  "--non-interactive consul", "lab-a", "bastion", "--non-interactive lab-a", "consul"):
        with_, without = [bench.play(bench.keyway, on(files, words))[0] for files in (seeded, "ui")]
        want(words, (with_.code, with_.out, with_.err), (without.code, without.out, without.err))
        want(f"files after {words}", (with_.changes, without.changes), ([], []))


@promise
def recent_without_a_history_is_plain_ls(bench):
    shell = Shell(bench, "ui")
    for words in ("", " --json", " lab", " zzz"):
        recent, plain_ = shell.run(f"ls --recent{words}"), shell.run(f"ls{words}")
        want(f"ls --recent{words}", (recent.code, recent.out, recent.err), (plain_.code, plain_.out, plain_.err))
    want("a state directory", (shell.home / ".local").exists(), False)


@promise
def files_that_all_include_each_other_are_each_read_once(bench):
    circle = {f".ssh/d/{n:02}": f"Host h{n:02}\nMatch all\nInclude d/*\n" for n in range(12)}
    shell = Shell(bench, {**one("Include d/*\n"), **circle})
    want("the hosts", [host["host"] for host in shell.run("ls --json").json()["hosts"]], [f"h{n:02}" for n in range(12)])
    want("what doctor read", "config and 12 included files\n" in shell.text("doctor"), True)


@promise
def times_do_not_go_backwards(bench):
    shell = Shell(bench, one("Host db\nHost web\n"), tty=80)
    started = int(time.time())
    names = ["db", "web", "db", "web", "web"]
    for name in names:
        want(f"the exit code of {name}", shell.run(name).code, 0)
    ended = int(time.time())
    lines = [line.split("\t") for line in (shell.home / SEEDED).read_text().splitlines()]
    want("the hosts", [host for _, host in lines], names)
    times = [int(at) for at, _ in lines]
    want("times in order, and between the start and the end", [started, *times, ended], sorted([started, *times, ended]))
    recent = [row.split("\t")[1] for row in shell.text("ls --recent", tty=None).splitlines()]
    want("the last used first", recent[0] if times[-1] > max(times[0], times[2]) else "web", "web")


@promise
def keyway_becomes_ssh_and_calls_it_once(bench):
    log = """printf '%s' "$$" >>"$HOME/calls"; printf ' [%s]' "$@" >>"$HOME/calls"; echo >>"$HOME/calls"; exec @FAKE@/ssh "$@\""""
    files = {**one("Host db\nHost web\n"), "bin/ssh": f"#!/bin/sh\n{log}\n"}
    for words, calls in (("db", ["[--] [db]"]), ("--non-interactive db", ["[--] [db]"]), ("inspect db", ["[-G] [--] [db]"]),
                         ("doctor", ["[-G] [--] [db]", "[-V]"]), ("--print db", []), ("ls", []), ("zzz", []), ("--version", []), ("--help", [])):
        for tty in (None, 80):
            if words == "zzz" and tty:
                continue  # that opens the picker
            shell = Shell(bench, files, env=OWN_SSH)
            (shell.home / "bin/ssh").chmod(0o755)
            result = shell.run(words, tty=tty)
            log = shell.home / "calls"
            lines = [line.split(" ", 1) for line in log.read_text().splitlines()] if log.exists() else []
            want(f"what {words!r} asks of ssh", sorted(call for _, call in lines), calls)
            if calls == ["[--] [db]"]:
                want("the process that is ssh", int(lines[0][0]), result.pid)


@promise
def connecting_printing_and_listing_agree(bench):
    for home in ("names", "aliased", "words", "ui"):
        shell = Shell(bench, home)
        hosts = shell.run("ls --json").json()["hosts"]
        names = [name for host in hosts for name in host["names"]]
        connected = 0
        for query in sorted({text for name in names for text in (name, f"root@{name}", name[: (len(name) + 1) // 2])}):
            ssh_, printed = shell.run(["pick", "--", query]), shell.run(["--print", "pick", "--", query])
            want(f"{home} {query}: the exit code of --print", printed.code, ssh_.code)
            if ssh_.code != 0:
                continue
            connected += 1
            want(f"{home} {query}: stderr", ssh_.err, b"")
            want(f"{home} {query}: ssh", ssh_.out, b"ssh -- " + printed.out)
            first = shell.text(["ls", "--", query]).splitlines()[0].split("\t")[1]
            want(f"{home} {query}: the first of ls", first, printed.out.decode().rstrip("\n"))
        want(f"{home}: enough queries connect", connected >= len(hosts) or connected, True)


@promise
def json_and_rows_are_one_list(bench):
    for home in ("ui", "inspect", "config", "names", "many"):
        shell = Shell(bench, home)
        for words in ("ls", "ls s", "ls 1"):
            rows, document = shell.run(words), shell.run(f"{words} --json").json()
            wanted = "".join(f"{host['env']}\t{host['host']}\t{host['what']}\n" for host in document["hosts"])
            want(f"{home}: {words}", rows.out.decode(), wanted)
        for host in document["hosts"][:5]:
            printed = shell.run(["--print", "--json", "--non-interactive", "--", host["host"]]).json()
            want(f"{home}: --print --json {host['host']}", printed, host)


def shell_words():
    letters = [chr(n) for n in range(33, 127)]
    yield "hostile words", [
        "$(touch", "/tmp/x)", "`id`", "a;b", "it's", "'", "''", "\\", "\\'", "-n", "--", "=ls", "~root", "!!", "{a,b}", "*", "[a-z]", "#x", "a#b", "%1", "a=b", "&", "|"]
    ascii_ = letters + [a + b for a in letters for b in letters]
    # First a word with no dash: a dash first would put every chunk after `--`.
    yield from ((f"ASCII words from {chunk[0]}", ["x", *chunk]) for chunk in itertools.batched(ascii_, 1500))
    yield from ((f"dashed word {word}", [word]) for word in ("-x", "--", "--help", "-", "-$x"))
    bare = (chr(n) for n in range(0x80, 0x110000) if chr(n).isalnum())
    yield from ((f"letters from {ord(chunk[0][0]):x}", ["x", *chunk]) for chunk in itertools.batched((f"{c}a{c}b" for c in bare), 8000))


@in_parts(3)
def a_suggested_command_survives_the_shell(bench, mine):
    shell = Shell(bench, one("Host zq\n"))
    shells = [(program, locale) for program, locale in (
        ("/bin/sh", "C"), ("/bin/sh", "en_US.UTF-8"), ("bash", "en_US.UTF-8"), ("zsh -f", "en_US.UTF-8")) if shutil.which(program.split()[0])]
    for what, words in mine(shell_words()):
        result = shell.run(["lst " + " ".join(words)])
        want(f"{what}: exit code", result.code, 1)
        found = re.search(rb"^Fix: did you mean `(keyway .*)`\?$", result.err, re.M)
        want(f"{what}: a suggestion", bool(found), True)
        script = b"keyway() { printf '%s\\0' \"$@\"; }\n" + found[1] + b"\n"
        dashes = ["--"] if any(word.startswith("-") for word in words) else []
        for program, locale in shells:
            env = {"PATH": "/usr/bin:/bin", "LC_ALL": locale, "HOME": str(shell.home)}
            done = subprocess.run(program.split(), input=script, env=env, cwd=shell.home, capture_output=True, timeout=SECONDS)
            read = done.stdout.decode(errors="surrogateescape").split("\0")[:-1]
            wrong = [pair for pair in itertools.zip_longest(["list", *dashes, *words], read) if pair[0] != pair[1]]
            want(f"{what} in {program} {locale}: the first word read back wrong", wrong[:1], [])


# --- The installed ssh ------------------------------------------------------------------------


def real_ssh(config, name, *more):
    """What the installed ssh says of one host. It connects nowhere, and reads no file but this one."""
    argv = ["ssh", "-G", "-F", str(config), *(more or ["--", name])]
    env = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "HOME": str(config.parent)}
    done = subprocess.run(argv, env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=SECONDS)
    said = collections.defaultdict(list)
    for line in done.stdout.decode(errors="surrogateescape").splitlines():
        key, _, value = line.partition(" ")
        said[key].append(value)
    return done.returncode, said, done.stderr.decode(errors="replace")


def needs_ssh(major):
    try:
        text = subprocess.run(["ssh", "-V"], env={"PATH": "/usr/bin:/bin"}, stdin=subprocess.DEVNULL, capture_output=True).stderr.decode()
    except OSError:
        text = ""
    found = re.search(r"OpenSSH_(\d+)", text)
    if not found or int(found[1]) < major:
        raise Skip(f"needs OpenSSH {major} or later, and this is {text.strip() or 'none'}")


@in_parts(4)
def warnings_about_names_agree_with_the_installed_ssh(bench, mine):
    needs_ssh(10)
    signs = [chr(n) for n in range(33, 127) if chr(n) not in "*?"]
    names = [name for c in signs for name in (f"{c}b", f"a{c}b", f"ops@a{c}b") if not name.startswith("!")]
    names += [f"ssh://{rest}" for rest in (
        "", "web", "web/", "web/x", "web:22", "web:22/", "web:22/x", "web:", "web:/", "web:0", "web:65536", "ops@web", "@web", "a@b@web",
        "web.", ".web", "a..b", "-x", "a_b", "a,b", "::1", "[::1]", "café", "WEB")]
    names += ["a@b@c", "ops@", "SSH://web", "sftp://web", "x@ssh://web", "café"]
    wrong = []
    for name in mine(names):
        escaped = name.replace("\\", "\\\\").replace('"', '\\"')
        shell = Shell(bench, one(f'Host "{escaped}"\nHostName used.test\n'))
        document = shell.run("ls --json").json()
        want(f"hosts for {name}", len(document["hosts"]), 1)
        code, said, _ = real_ssh(shell.home / ".ssh/config", name)
        used = code == 0 and said["hostname"] == ["used.test"]
        if used == bool(document["warnings"]):
            wrong.append(f"{name}: ssh uses it: {used}, keyway warns: {document['warnings']}")
    want("names ssh and keyway do not agree on", wrong, [])


POOL = ["web", "web-1", "db", "db.corp", "a#b", "a=b", "café", "a+b"]
PATTERNS = ["*", "web*", "db?corp", "*.corp", "w?b", "zz*"]
HERE = "{HERE}"


def config_tree(r):
    """A config and the files it may include. Each Host block has the comment `b<n>`, and `SendEnv
    BLK<n>`, which adds up over all the blocks ssh applies."""
    counter = itertools.count(1)
    spelled = lambda word: r.choice([word] * 5 + [f'"{word}"', f"'{word}'", f'{word[0]}"{word[1:]}"'])
    end = lambda: r.choice(["", "", "", "\r", " ", "\t\r", " # note web", "\x0c"])

    def keyword(word):
        word = r.choice([word, word, word.upper(), word.lower(), f'"{word}"'])
        # ssh skips an `=` only after a bare keyword.
        return r.choice(["", "", "  ", "\t"]) + word + r.choice([" ", "\t", "  "] if '"' in word else [" ", " ", "\t", "=", " = ", "  "])

    def host():
        n = next(counter)
        words = [r.choice([r.choice(PATTERNS), "!" + r.choice(PATTERNS[1:]), "!" + r.choice(POOL)] + [spelled(r.choice(POOL))] * 5) for _ in range(r.randint(1, 3))]
        line = keyword("Host") + r.choice([" ", "\t", "  "]).join(words) + end()
        return f"# b{n}\n{line}\n{keyword('HostName')}{spelled(f'h{n}.test')}{end()}\n  SendEnv BLK{n}"

    includes = [
        "@config.d/*.conf", "@config.d/*", "@config.d/10-a.conf", "@config.d/[!9]*.conf", "@config.d/.h*", "@sub*/x.conf", "@sub**/x.conf",
        '"@with space/c.conf"', "@with\\ space/*.conf", "'@with space/c.conf'", "@st\\*r.conf", "@missing.conf", "@missing.conf @sub/x.conf", "@config.d"]
    names = ["config", "config.d/10-a.conf", "config.d/9-b.conf", "config.d/.hidden.conf", "sub/x.conf", "sub-2/x.conf", "with space/c.conf", "st*r.conf"]
    files = {}
    for at, name in enumerate(names):
        lines = ["# LABEL", ""]
        for _ in range(r.randint(1, 4)):
            kind = r.randrange(10)
            if kind < 6:
                lines.append(host())
            elif kind < 9 and (at == 0 or at == 4 and r.random() < 0.5):
                lines.append(keyword("Include") + r.choice(includes).replace("@", HERE))
            else:
                lines.append("Match all" if kind == 9 else r.choice(["", "# aside", "ServerAliveInterval 30"]))
        files[name] = lines
    return files


def disagrees(bench, files):
    """Why keyway and ssh read this tree differently, None, or "refused" when ssh takes none of it."""
    # ssh takes `~` from the password database, so its copy has absolute paths.
    text = {name: "\n".join(lines) + "\n" for name, lines in files.items()}
    ours = {f".ssh/{name}": body.replace(HERE, "" if at % 2 == 0 else "~/.ssh/") for at, (name, body) in enumerate(text.items())}
    theirs = {f"ssh/{name}": body.replace(HERE, "@HOME@/ssh/") for name, body in text.items()}
    shell = Shell(bench, {**ours, **theirs})
    result = shell.run("ls --json")
    if b'"no_hosts"' in result.err:
        document = {"hosts": [], "warnings": json.loads(result.err).get("warnings", [])}
    else:
        document = result.json()
    answers = {}
    for name in POOL:
        code, said, error = real_ssh(shell.home / "ssh/config", name)
        if code != 0:
            if "recursive" not in error and "open user config" not in error:
                return f"the generator wrote a bad config: {error}"
            return "refused" if document["warnings"] else f"ssh refuses the tree and keyway says nothing: {error}"
        blocks = [int(value.removeprefix("BLK")) for value in said["sendenv"] if value.startswith("BLK")]
        answers[name] = (said["hostname"], list(dict.fromkeys(blocks)))
    order = []
    for host in document["hosts"]:
        block = int(host["what"].removeprefix("b"))
        order.append(block)
        for name in host["names"]:
            if name not in answers:
                return f"{name!r} is not a name in the config"
            if block not in answers[name][1]:
                return f"keyway lists {name!r} from block {block}, which ssh does not apply to it"
        if answers[host["host"]][0] == [f"h{block}.test"]:
            found = shell.run(["ls", "--json", f"h{block}.test"]).json()["hosts"]
            if host not in found:
                return f"{host['host']!r} is not found by its HostName h{block}.test"
    listed = {name for host in document["hosts"] for name in host["names"]}
    for name, (_, blocks) in answers.items():
        rows, read = [b for b in order if b in blocks], [b for b in blocks if b in order]
        if rows != read:
            return f"for {name!r} ssh reads blocks {read}, keyway {rows}"
        for block in blocks if name not in listed else []:
            line = next(item.split("\n")[1] for lines in files.values() for item in lines if item.startswith(f"# b{block}\n"))
            words = re.sub(r"[\"']", "", line.split(" #")[0]).strip()[4:].strip().removeprefix("=").split()
            if name in words:
                return f"ssh applies block {block} to {name!r}; keyway omits it"
    return None


@promise
def hosts_are_the_ones_the_installed_ssh_applies(bench):
    needs_ssh(9)
    read = 0
    for seed in range(24):
        files = config_tree(random.Random(f"tree/{seed}"))
        why = disagrees(bench, files)
        read += why is None
        if why in (None, "refused"):
            continue
        smaller = True
        while smaller:
            smaller = False
            for name, at in [(name, at) for name, lines in files.items() for at in range(len(lines))]:
                less = {**files, name: files[name][:at] + files[name][at + 1 :]}
                if disagrees(bench, less) not in (None, "refused"):
                    files, smaller = less, True
                    break
        raise Broken(f"seed {seed}: {disagrees(bench, files)} in {({k: v for k, v in files.items() if v})}")
    want("trees ssh reads, of 24, are more than half", read > 12 or read, True)


@promise
def a_pasted_command_is_read_as_the_installed_ssh_reads_it(bench):
    needs_ssh(9)
    options = ["-p 2222", "-p2222", "-tp 2222", "-l bob", "-J a,b", "-v", "-4", "-tt", "-AC", "-o ConnectTimeout=3", "-oUser=eve", "-L 1:h:1",
               "-D 1080", "-i /nowhere", "-l -v", "-e none"]
    shell = Shell(bench, {**one("Host web\nHost db\nHost web-1\n"), "empty": ""})
    read = 0
    for seed in range(150):
        r = random.Random(f"pasted/{seed}")
        host = r.choice(["web", "db", "web-1"])
        words = [r.choice(options) for _ in range(r.randrange(3))] + ["--"] * (r.randrange(6) == 0)
        words.append(r.choice([f"bob@{host}", f"ssh://{host}", f"ssh://bob@{host}:2222/", host, host, host]))
        words += [r.choice(options) for _ in range(r.randrange(3))] + [r.choice(["uptime", "-v", "--", "ls", "-p"]) for _ in range(r.randrange(3))]
        line = " ".join(words)
        code, said, _ = real_ssh(shell.home / "empty", "", *line.split(" "))
        if code != 0:
            continue
        read += 1
        result = shell.run(["--print", "--json", f"ssh {line}"])
        if result.code == 0:
            ours, ignored = result.json()["host"], ""
        else:
            document = result.json("err")
            ours = re.search(r"connect with `keyway (\S+)`", document.get("fix", ""))
            ours = ours and ours[1]
            ignored = re.search(r"would ignore (.*), and |$", document["message"])[1] or ""
            ignored = re.split(r"(?:^|, )command ", ignored)[0]
        want(f"ssh {line}: the host", [ours], said["hostname"])
        want(f"ssh {line}: a port of its own", "2222" in ignored, said["port"] == ["2222"])
        for name in ("bob", "eve"):
            if said["user"] == [name]:
                want(f"ssh {line}: the user {name} is named", name in ignored or ignored, True)
    want("commands ssh reads, of 150, are more than half", read > 75 or read, True)


# --- Generated --------------------------------------------------------------------------------

ATOMS = ["stg", "prod", "db", "web", "01", "2", "Lab", "API", "ลูกค้า", "é", "e\u0301", "ß", "İ", "日本", "🚀", "x"]
JOINS = ["-", ".", "_", "", "", "1"]
SPACES = [" ", " ", " ", "\t", "  ", "\u00a0", "\u3000"]
WORDS = ["Bastion", "for", "prod", "—", "-", "the", "db:", "(old)", "ฐานข้อมูล", "ลูกค้า", "\x1b[31m", "\u202e", "a\u0301", "👩‍💻", "web1"]
LABELS = ["# STG — staging", "# PROD - live", "# LAB: things", "# Dev (old)", "#", "# (x)", "Host first", "", "#QA", "# a\tb", "\ufeff# BOM"]
NAMES = ["10-stg.conf", "20_prod.conf", "7", "7-", "lab.conf", ".hidden.conf", "a b.conf", "ไทย.conf", "x.y.conf", "[z].conf"]
if not MAC:  # APFS refuses such a name
    NAMES.append(os.fsdecode(b"x\xff.conf"))


def name(r):
    out = r.choice(ATOMS)
    for _ in range(r.randrange(3)):
        out += r.choice(JOINS) + r.choice(ATOMS)
    return out


def token(r, names):
    if names and r.random() < 0.2:
        return r.choice(names)
    kind = r.random()
    if kind < 0.08:
        return r.choice(["*", "stg-*", "!prod", "?x", '""', '"two words"', "#not", "a#b", '"q"x', "-dash", "it's", "ls", "\x07b",
            "!web*", "!*", "a\\ b", "a\\\\b", '"open', "'one two'", "a;b", "a$b", "a%b", "a\\*", "user@h", "h:22", "ssh://h", "[::1]", "a/b",
            "\u061cb", "x" * 300, "-", '"!db"', "!", "a,b", "(p)", "{a,b}", "~x", "é" * 130])
    names.append(name(r))
    return names[-1]


def include(r, paths):
    pick = lambda: r.choice(paths) if paths else "none.conf"
    choice = r.randrange(16)
    if choice < 6:
        paths = [path for path in paths if path.isprintable()]
        return pick() if " " not in (p := pick()) else f'"{p}"'
    return [
        "conf.d/*", "conf.d/*.conf", "conf.d/[0-9]*", "conf.d/[!0-9]*", "~/.ssh/conf.d/*_*", "%d/.ssh/conf.d/?*",
        "@HOME@/.ssh/conf.d/*", "${DIR}/*.conf", "${UNSET}/x", r.choice(["%h", "50%", "%%x", "${open", "[a", "a**b", "***", "conf.d/**", "**/x", "conf.d/\\*", "'conf.d/*'", '"conf.d/*.conf"', '"conf.d/a b.conf"', "conf.d/a\\ b.conf", "", '""']),
    ][choice - 6]


def config(r, names, paths):
    out = []
    if r.random() < 0.3:
        out.append(r.choice(LABELS))
    for _ in range(r.randrange(1, 14)):
        kind = r.random()
        space = r.choice(SPACES)
        pad = r.choice(["", "", "  ", "\t"])
        if kind < 0.40:
            words = [token(r, names) for _ in range(r.choice([1, 1, 1, 2, 3]))]
            key = r.choice(["Host", "Host", "host", "HOST"])
            gap = r.choice([space, space, " = ", "="])
            out.append(pad + key + gap + space.join(words) + r.choice(["", "", " # tail", " "]))
        elif kind < 0.60:
            out.append(pad + r.choice(["#", "# ", "##", "#\t"]) + " ".join(r.choices(WORDS, k=r.randrange(5))))
        elif kind < 0.72:
            out.append(r.choice(["", "", "  ", "\u00a0", "\x0b", "\x0c"]))
        elif kind < 0.87:
            if r.random() < 0.3:
                out.append("Host " + r.choice(["*", "stg*", "!stg* *", token(r, names)]))
            out.append(pad + r.choice(["Include", "include"]) + space + " ".join(include(r, paths) for _ in range(r.choice([1, 1, 2]))))
        else:
            out.append(pad + r.choice(["HostName 192.0.2.1", "User ops", "Match all", "Match host x", "RemoteCommand ssh root@10.0.0.5", "Port=22", "Host", "Garbage", "Hostile x"]))
    text = r.choice(["\n", "\n", "\n", "\r\n"]).join(out) + r.choice(["\n", "\n", ""])
    raw = text.encode()
    if r.random() < 0.08:
        at = r.randrange(len(raw) + 1)
        raw = raw[:at] + r.choice([b"\xff", b"\xe0\xb8", b"\xf0\x9f", b"\xc3", b"\x00", b"\xed\xa0\x80"]) + raw[at:]
    return (b"\xef\xbb\xbf" if r.random() < 0.04 else b"") + raw


def query(r, names):
    if r.random() < 0.08:
        return r.choice(["", " ", "zzz", "\\", "^", "$", "!", "'", "lst", "docter", "isnpect x", "\\ a", "a\x1bb", "-"])
    words = []
    for _ in range(r.choice([1, 1, 1, 2, 3])):
        word = r.choice(names) if names and r.random() < 0.8 else r.choice(ATOMS + WORDS)
        change = r.random()
        if change < 0.45 and len(word) > 1:
            a = r.randrange(len(word))
            word = word[a : r.randrange(a, len(word)) + 1]
        elif change < 0.6:
            word = "".join(r.sample(list(word), max(len(word) - 1, 1)))
        word = r.choice([str, str, str.upper, str.lower])(word)
        words.append(r.choice(["", "", "", "", "^", "'", "!", "!^", "\\"]) + word + r.choice(["", "", "", "$", "\\$"]))
    return r.choice([" ", " ", "  "]).join(words)


def informs(r, names):
    """Commands that only tell: help, the version, inspect and doctor."""
    word = r.choice(names) if names else "x"
    topic = r.choice(["pick", "ls", "list", "inspect", "doctor", "help"])
    kind = r.randrange(10)
    if kind < 3:
        return r.choice([["--help"], ["-h", word], ["help"], ["help", topic], [topic, "--help"], ["--help", "--nope", topic]])
    if kind == 3:
        return r.choice([["--version"], ["-V"], ["-v", word], ["doctor", "--version"]])
    if kind < 7:
        return ["inspect", *r.choice([[], [], ["--json"]]), *r.choice([["--", word], ["--", word], [query(r, names)], ["--", *query(r, names).split(" ")]])]
    return ["doctor", *r.choice([[], [], ["--json"], ["--non-interactive"], ["--json", "--no-color"]])]


def command(r, names):
    if r.random() < 0.25:
        return [w.encode() for w in informs(r, names)]
    q = query(r, names)
    words = q.split(" ") if r.random() < 0.3 else [q]
    exact = [r.choice(names)] if names else ["x"]
    out = r.choice([
        ["ls"], ["ls", *words], ["ls", *words], ["ls", "--json", *words], ["ls", "--json", *words], ["-l", *words],
        ["ls", "--recent", *words], ["ls", "--recent"], ["list", "--json", "--recent"],
        words, words, exact, exact, ["pick", *exact], ["--print", *words], ["--print", *exact],
        ["--print", "--json", *exact], ["--non-interactive", *words], ["--non-interactive", *words],
        ["--json", *words], ["--print", "--non-interactive", "--json", *words], ["pick", "--print", "--", *words],
        ["ls", "--", *words], ["ls", "--jsn", *words], ["--prnt"], ["-x"], ["ls", "--print"], ["-l", "--json"],
        ["pick", "--recent"], ["doctor", "extra"], ["help", "lst"], ["help", "zzz"], ["help", "ls", "more"],
        ["inspect"], ["inspect", "--json"],
    ])
    if out[0] == "inspect":
        return [w.encode() for w in out]
    out = [w.encode() for w in out]
    if r.random() < 0.03:
        out.append(r.choice([b"\xff", b"a\xe0\xb8"]))
    if r.random() < 0.15:
        out.insert(0, b"--no-color")
    return out


def world(r):
    """HOME, its files, and the variables that go with them."""
    names, paths, files = [], [], {}
    for leaf in r.sample(NAMES, r.randrange(5)):
        paths.append("conf.d/" + leaf)
    if r.random() < 0.15:
        files[".ssh/conf.d/dir.conf"] = None
    for path in paths:
        files[".ssh/" + path] = config(r, names, paths + ["config"])
        if r.random() < 0.5:
            files[".ssh/" + path] = r.choice(LABELS).encode() + b"\n" + files[".ssh/" + path]
    top = config(r, names, paths)
    if paths and r.random() < 0.7:
        top = b"Include conf.d/*\n" + top
    if r.random() < 0.98:
        files[".ssh/config"] = top
    modes = {}
    if paths and r.random() < 0.06:
        modes[".ssh/" + r.choice(paths)] = 0
    if r.random() < 0.01:
        modes[".ssh/config"] = 0
    env = {}
    now = int(time.time())
    if r.random() < 0.5 and names:
        lines = [f"{r.choice([now - r.randrange(10**7), 5, now + 9999])}\t{r.choice(names)}" for _ in range(r.randrange(8))]
        lines.insert(r.randrange(len(lines) + 1), r.choice(["", "x\ty", "+5\tstg", "12", "\t", f"{2**64}\tdb", "7\tdb\tmore"]))
        text = ("\n".join(lines) + r.choice(["\n", "\n", ""])).encode()
        where = ".local/state"
        if r.random() < 0.3:
            where = "state dir"
            env["XDG_STATE_HOME"] = r.choice(["@HOME@/state dir", "@HOME@/state dir", "relative"])
        files[where + "/keyway/" + r.choice(["history", "history", "history.old"])] = text
    if r.random() < 0.5:
        env["DIR"] = r.choice(["conf.d", "@HOME@/.ssh/conf.d", "~/.ssh/conf.d", ""])
    for key, values in {
        "NO_COLOR": ["1", ""], "CLICOLOR_FORCE": ["1", "0", ""], "TERM": ["dumb", "xterm", ""], "COLUMNS": ["40", "+30", "0", "x", "57", " 91 ", "63", "\u0660"],
    }.items():
        if r.random() < 0.15:
            env[key] = r.choice(values)
    home = r.choice(["home"] * 6 + ["h [a]*", "บ้าน", "a?b"])
    return names, files, modes, env, home


def ssh_on_path(r, files, modes, env):
    """Sometimes a PATH with a broken `ssh` or none. The system's own is never reachable."""
    kind = r.randrange(16)
    if kind == 0:
        env["PATH"] = "@HOME@/bin"
    elif kind == 1:
        files["bin/ssh"] = b"#!/bin/sh\necho wrong\n"
        modes["bin/ssh"] = 0o644
        env["PATH"] = r.choice(["@HOME@/bin", "@HOME@/bin:@FAKE@:/bin"])
    elif kind == 2:
        files["bin/ssh"] = b"#!@HOME@/none\n"
        modes["bin/ssh"] = 0o755
        env["PATH"] = "@HOME@/bin"
    elif kind == 3:
        files["bin/ssh"] = None
        env["PATH"] = "@HOME@/bin:@FAKE@:/usr/bin:/bin"
    elif kind == 4:
        files["ssh"] = b'#!/bin/sh\necho "here $*"\nexit 7\n'
        modes["ssh"] = 0o755
        env["PATH"] = r.choice(["@HOME@/none:", ":@HOME@/none"])
    elif kind == 5:
        files["bin/ssh"] = "#!/bin/sh\n" + r.choice([
            "echo '/c: line 12: Bad configuration option: foo' >&2; echo '/c: terminating' >&2; exit 255\n",
            "echo 'Pseudo-terminal will not be allocated because stdin is not a terminal.' >&2; exit 255\n",
            "echo 'line one: no number' >&2; exit 3\n",
            "kill -9 $$\n",
            "printf 'user a\\nhostname \\033[31mh\\nport\\nport 1\\nport 2\\nproxyjump  j \\nremotecommand\\n'\n",
            "printf '\\r\\n  OpenSSH_x \\r\\nmore\\n' >&2\n",
            "printf 'hostname a\\377b\\nuser \\342\\200\\256z\\n'; printf 'v\\377\\n' >&2\n",
            "true\n",
        ])
        files["bin/ssh"] = files["bin/ssh"].encode()
        modes["bin/ssh"] = 0o755
        env["PATH"] = "@HOME@/bin:@FAKE@:/usr/bin:/bin"


def generated(_bench, seed, n):
    r = random.Random(f"{seed}/{n}")
    names, files, modes, env, home = world(r)
    ssh_on_path(r, files, modes, env)
    return [[Case(f"seed {seed}/{n}", command(r, names), files, env, None, home, modes) for _ in range(4)]]


PIECES = ["web", "db", "api", "prod", "stg", "Web", "Db", "Api", "Prod", "lab", "bastion", "consul", "a", "b", "p", "ลูก", "ค้า", "é"]
GLUE = ["", "", "-", "-", "_", ".", "/", ":", "1", "02"]


def crowds(_bench, seed, n):
    """Many hosts that look alike, and short queries that find a lot of them: the order is the test."""
    out = []
    r = random.Random(f"{seed}/crowd/{n}")
    word = lambda: "".join(r.choice(PIECES) + r.choice(GLUE) for _ in range(r.randrange(1, 5)))
    hosts = [word() for _ in range(50)]
    lines = [f"{r.choice(['', '', f'# {word()} {word()}'])}\nHost {host}{r.choice(['', '', ' ' + word()])}\n" for host in hosts]
    files = {".ssh/config": "Include c/*\n" + "".join(lines[:30]), ".ssh/c/Db-web.conf": "".join(lines[30:])}
    for _ in range(12):
        words = []
        for _ in range(r.choice([1, 1, 1, 2])):
            host = r.choice(hosts)
            at = r.randrange(len(host))
            # A piece of a name, the starts of its words, or letters from anywhere in it.
            text = r.choice([
                host[at : at + r.randrange(1, 6)], host[at : at + r.randrange(1, 4)], r.choice(PIECES),
                "".join(re.findall(r"(?<![a-z])[a-zA-Z]", host)[:3]) or "a",
                "".join(c for c in host if r.random() < 0.3)[:4] or "b",
            ])
            words.append(r.choice(["", "", "", "", "'", "^"]) + r.choice([text, text, text.lower()]))
        out.append(Case(f"seed {seed}/crowd/{n}", ["ls", " ".join(words)], files))
    return [out]


SEARCHED = ["web", "db", "api", "consul", "Consul", "PROD", "stg", "bastion", "node", "x", "p", "ลูกค้า", "สำรอง", "é", "É", "ΣΑΣ", "ß"]
SSH_WORDS = [
    "ssh {}", "ssh ops@{}", "ssh -p 22 {}", "ssh -p2222 -i ~/.ssh/key {}", "ssh -v -- {}", "$ ssh {}", "sudo ssh {}", "ssh {} uptime",
    "ssh -J jump {}", "ssh -tt {} sudo -i", "ssh ssh://ops@{}:22", "ssh -o Port=22 {}", "ssh 'ops@{}'", "scp {}", "ssh -L 80:x:80 -N {}",
]


def slip(r, name):
    at = r.randrange(len(name))
    return r.choice([
        name[:at] + name[at + 1 :], name[:at] + r.choice("abnosx19-.") + name[at:], name[:at] + r.choice("abnosx19-.") + name[at + 1 :],
        name[:at] + name[at : at + 2][::-1] + name[at + 2 :],
    ])


def searches(_bench, seed, n):
    """What a person types to find a host: its name with a slip, a pasted ssh command, the starts of
    its words, its whole name among longer ones. Piped, and as a table whose bold shows each match."""
    out = []
    r = random.Random(f"{seed}/search/{n}")
    words = lambda most, glue: glue.join(r.choice(SEARCHED) + r.choice(["", "", "", "1", "02", "10", "101"]) for _ in range(r.randrange(1, most + 1)))
    hosts = []
    for _ in range(r.randrange(2, 24)):
        # Names one letter apart, and names inside other names.
        old = r.choice(hosts) if hosts and r.random() < 0.4 else None
        new = words(3, r.choice("-._")) if old is None else r.choice([slip(r, old), old + r.choice(["1", "-db", "0"]), "new" + old])
        if new not in hosts and new.strip("-.") and not new.startswith("-"):
            hosts.append(new)
    blocks = []
    for host in hosts:
        what = r.choice(["", f"# {words(4, ' ')}\n", f"# {words(2, ' ')} ({words(2, '/')})\n"])
        more = r.choice(["", "", f"  HostName {words(2, '.')}\n", f"  User {r.choice(SEARCHED)}\n"])
        blocks.append(f"{what}Host {host}{r.choice(['', '', ' ' + words(2, '-')])}\n{more}\n")
    cut = r.randrange(len(blocks) + 1)
    files = {".ssh/config": "Include c/*\n" + "".join(blocks[:cut]), ".ssh/c/20-Prod.conf": "".join(blocks[cut:])}
    for turn in range(16):
        host = r.choice(hosts)
        starts = "".join(re.findall(r"(?<![^\W\d_])\w|(?<!\d)\d+", host))
        text = r.choice([
            host, slip(r, host), slip(r, host), host.lower(), host.upper(), starts, starts.lower(), host[-r.randrange(1, 5) :],
            host[r.randrange(len(host)) :], "ops@" + host, "ops@" + slip(r, host), r.choice(SSH_WORDS).format(host),
            r.choice(SSH_WORDS).format(slip(r, host)), "^" + host, host + "$", "^" + host + "$", "'" + host[-3:],
            f"{r.choice(SEARCHED)} {starts}", f"{host[:2]} {host[-2:]}", f"!{r.choice(SEARCHED)} {host[:3]}",
        ])
        argv = r.choice([["ls", "--json", "--"], ["ls", "--"], ["--non-interactive", "--"], ["--print", "--json", "--"], ["--"]])
        width = r.choice([80, 132, 200]) if turn < 4 else None
        if width:
            argv = ["ls", "--"]
        out.append(Case(f"seed {seed}/search/{n}", [*argv, text], files, tty=width))
    return [out]


def terminal(bench, seed, n):
    """Tables, and hosts a query settles without the picker. The first binary says which those are."""
    r = random.Random(f"{seed}/tty/{n}")
    names, files, modes, env, home = world(r)
    width = r.choice([20, 40, 80, 80, 132, r.randrange(1, 140)])
    both = r.random() < 0.7
    make = lambda argv: Case(f"seed {seed}/tty/{n}", argv, files, env, width, home, modes, stderr_tty=both)
    out = [[make(["ls", *r.choice([[], ["--recent"], ["--json"]]), query(r, names)]), make(informs(r, names)), make(["doctor"])]]
    text = bench.play(bench.keyway, [make(["ls", "--json"]).but(tty=None)])[0].out
    hosts = [host["host"] for host in json.loads(text)["hosts"]] if text.startswith(b"{\n") else []
    if hosts and env.get("TERM") != "dumb":
        host = r.choice(hosts)
        out.append([make(r.choice([["pick", "--", host], ["--print", "pick", "--", host], ["pick", "--print", "--json", "--", host]]))])
    return out


# --- Two binaries -----------------------------------------------------------------------------

PIPED = [
    "doctor", "doctor --json", "inspect stg", "inspect --json consul1", "inspect lab", "ls", "-l", "list --json", "ls --recent",
    "ls --json --recent", "--no-color ls", "", "stg", ["'prod"], "--non-interactive pick stg", ["--non-interactive", "pick", "'prod"],
]


def on_fixtures():
    out = []
    for at in sorted(TESTS.glob("fixtures/*/.ssh")):
        runs = [*PIPED]
        for text in ("stg", "'prod", "web 1", "!db 1$", "ลูกค้า", "consul1"):
            runs += [["ls", text], ["--print", "--json", text]]
        out.append([case.but(name=f"fixture {at.parent.name}") for case in on(at.parent.name, *runs)])
    return out


def on_names():
    out = []
    for name, function in TOPICS.items():
        for block in function():
            shared = itertools.groupby(block.cases, key=lambda case: (case.files, case.modes, case.home))
            out += [[case.but(name=f"{name}: {block.name}") for case in cases] for _, cases in shared]
    return out


PARTS = {"generated": generated, "crowds": crowds, "searches": searches, "terminal": terminal}


def seen(bench, binary, result):
    """What two binaries must agree on. Each may say its own version."""
    own = lambda text: plain(text).replace(b"keyway " + bench.versions[binary] + b"\n", b"keyway <version>\n")
    return (result.code, own(result.out), own(result.err), result.changes, result.restored)


def differences(bench, cases):
    """For each case None, or what differs. Each binary gets a HOME of its own making."""
    pair = [[seen(bench, binary, result) for result in bench.play(binary, cases)] for binary in (bench.keyway, bench.other)]
    out = []
    for ours, theirs in zip(*pair):
        parts = [
            f"{label}\n      {bench.keyway.name:12} {a!r}\n      {'the other':12} {b!r}"
            for label, a, b in zip(("exit code", "stdout", "stderr", "files", "terminal restored"), ours, theirs) if a != b]
        out.append("\n    ".join(parts) or None)
    return out, collections.Counter(str(result[0]) for result in pair[0])


def shrink(bench, case, seconds=8):
    """The smallest input found in this time that still differs, by dropping one thing at a time."""
    until = time.monotonic() + seconds

    def attempts(now):
        for path in list(now.files):
            if path != ".ssh/config":
                yield now.but(files={k: v for k, v in now.files.items() if k != path})
        for key in list(now.env):
            yield now.but(env={k: v for k, v in now.env.items() if k != key})
        if now.modes:
            yield now.but(modes={})
        if now.home != "home":
            yield now.but(home="home")
        # Without its command, a query on a terminal opens the picker, which nobody here would close.
        first = 0 if now.tty is None else 1
        for i in range(first, len(now.argv)):
            yield now.but(argv=now.argv[:i] + now.argv[i + 1 :])
        held = {path: text for path, text in now.files.items() if text not in (None, FIFO, NULL)}
        for path, text in held.items():
            lines = text.splitlines(keepends=True)
            size = max(len(lines) // 2, 1)
            while lines and size:
                for i in range(0, len(lines), size):
                    yield now.but(files={**now.files, path: b"".join(lines[:i] + lines[i + size :])})
                size //= 2
        for i, word in enumerate(now.argv[first:], first):
            chars = os.fsdecode(word)
            for j in range(len(chars)):
                yield now.but(argv=now.argv[:i] + [os.fsencode(chars[:j] + chars[j + 1 :])] + now.argv[i + 1 :])
        for path, text in held.items():
            for word in re.findall(rb"\S+", text):
                yield now.but(files={**now.files, path: text.replace(word, b"", 1)})

    again = True
    while again:
        again = False
        for smaller in attempts(case):
            if time.monotonic() > until:
                return case
            # A smaller query can open the picker of both.
            bench.seconds = 2
            (why,), codes = differences(bench, [smaller])
            bench.seconds = SECONDS
            if why and "timed out" not in codes:
                case, again = smaller, True
                break
    return case


# --- The two ways to run ----------------------------------------------------------------------

BENCH = None


def set_up(root, keyway, other):
    """In each process that runs keyway. What the parent ignores or blocks must not reach it."""
    global BENCH
    for name in ("SIGHUP", "SIGINT", "SIGQUIT", "SIGPIPE", "SIGALRM", "SIGTERM", "SIGUSR1", "SIGUSR2", "SIGCHLD", "SIGCONT", "SIGTSTP", "SIGTTIN", "SIGTTOU", "SIGWINCH"):
        signal.signal(getattr(signal, name), signal.SIG_DFL)
    signal.pthread_sigmask(signal.SIG_SETMASK, [])
    os.umask(0o022)
    BENCH = Bench(root, keyway, other)
    if other:
        case = on({}, "--version")[0]
        BENCH.versions = {binary: BENCH.play(binary, [case])[0].out.strip().removeprefix(b"keyway ") for binary in (keyway, other)}


def write_block(block):
    try:
        writer, lines = Writer(BENCH), []
        shared = itertools.groupby(block.cases, key=lambda case: (case.files, case.modes, case.home))
        for _, cases in shared:
            cases = list(cases)
            for case, result in zip(cases, BENCH.play(BENCH.keyway, cases)):
                lines += writer.write(case, result)
        return "\n".join(lines), None
    except Broken as error:
        return None, str(error)


def keep_promise(name):
    try:
        PROMISES[name](BENCH)
    except (Broken, Skip) as error:
        return type(error).__name__, str(error)
    return None, None


def compare(job):
    """Runs a job on both binaries: its cases and why each differs, and how the first one exited."""
    groups = [job] if isinstance(job, list) else PARTS[job[0]](BENCH, *job[1:])
    found, runs, exits = [], 0, collections.Counter()
    for cases in groups:
        whys, codes = differences(BENCH, cases)
        exits += codes
        runs += len(cases)
        found += [(case, why) for case, why in zip(cases, whys) if why]
    return runs, exits, found


def read_blocks(path):
    parts = re.split(r"^=== (.*)\n", path.read_text() if path.exists() else "", flags=re.M)
    return {name: text.strip("\n") for name, text in zip(parts[1::2], parts[2::2])}


def write_blocks(path, blocks):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join(f"=== {name}\n{text}\n" for name, text in blocks.items()))


def recorded(pool, filter_, record):
    """Compares each block with its recording, or writes it, and checks each promise."""
    failed = total = skipped = 0
    topics = {name.rstrip("_"): function() for name, function in TOPICS.items()}
    chosen = [(name, block) for name, blocks in topics.items() for block in blocks if filter_ in f"{name}: {block.name}"]
    promises = [name for name in PROMISES if filter_ in name] if not record else []
    kept = {name: pool.submit(keep_promise, name) for name in promises}
    texts = pool.map(write_block, [block for _, block in chosen])
    files = collections.defaultdict(dict)
    for (name, block), (text, broken) in zip(chosen, texts):
        total += 1
        path = EXPECTED / (f"{name}.{SYSTEM}.txt" if block.system else f"{name}.txt")
        if broken:
            failed += 1
            print(f"FAIL  {name}: {block.name}: {broken}")
        elif record:
            files[path][block.name] = text
        else:
            wanted = read_blocks(path).get(block.name)
            if wanted != text:
                failed += 1
                print(f"FAIL  {name}: {block.name}: {first_difference(wanted, text)}")
    if record:
        for path, blocks in files.items():
            write_blocks(path, {**(read_blocks(path) if filter_ else {}), **blocks})
    elif not filter_:
        known = {(f"{name}.{SYSTEM}" if block.system else name, block.name) for name, blocks in topics.items() for block in blocks}
        other = "linux" if MAC else "macos"
        for path in sorted(EXPECTED.glob("*.txt")):
            for name in read_blocks(path) if not path.stem.endswith(f".{other}") else []:
                if (path.stem, name) not in known:
                    failed += 1
                    print(f"FAIL  {path.name}: {name}: recorded, and no case has this name")
    for name, future in kept.items():
        kind, why = future.result()
        total += 1
        if kind == "Skip":
            skipped += 1
            print(f"skip  {name}: {why}")
        elif kind:
            failed += 1
            print(f"FAIL  {name}: {why}")
    if not total:
        sys.exit(f"nothing has {filter_!r} in its name")
    print(f"{total} {'recorded' if record else 'checked'}, {failed} failed, {skipped} skipped")
    return failed


def first_difference(wanted, came):
    if wanted is None:
        return "wanted nothing, as it is not recorded; run with --record on a binary you trust"
    command = ""
    for a, b in itertools.zip_longest(wanted.split("\n"), came.split("\n"), fillvalue="<the end>"):
        if a != b:
            return f"{command}wanted {a!r}, came {b!r}"
        if a.startswith("$ "):
            command = f"{a}: "


def against(pool, given, root):
    wanted = lambda part: given.filter in ("", part)
    jobs = (on_names() if wanted("named") else []) + (on_fixtures() if wanted("fixtures") else [])
    share = {"generated": 1, "crowds": 5, "searches": 3, "terminal": 4}
    jobs += [(part, given.seed, n) for part in PARTS if wanted(part) for n in range(max(given.cases // share[part], 1))]
    total, exits, failed = 0, collections.Counter(), []
    for runs, codes, found in pool.map(compare, jobs, chunksize=4):
        total += runs
        exits += codes
        failed += found
    if failed:
        set_up(root, given.keyway, given.against)
    for case, why in failed[:3]:
        print(f"DIFFERS {case.name}: {case.argv}\n    {why}")
        if differences(BENCH, [case])[0][0]:
            small = shrink(BENCH, case)
            print(f"  shrunk to\n{small.show()}\n    {differences(BENCH, [small])[0][0]}\n")
        else:
            print(f"  only after the runs before it in the same HOME\n{case.show()}\n")
    for case, _ in failed[3:]:
        print(f"DIFFERS {case.name}: {case.argv}")
    print(f"{total} runs compared, {len(failed)} differ, seed {given.seed}")
    print(f"exit codes: {', '.join(f'{code} {count} times' for code, count in sorted(exits.items()))}")
    return len(failed)


def main():
    sys.stdout.reconfigure(errors="backslashreplace", line_buffering=True)
    parser = argparse.ArgumentParser(prog="commands.py", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("keyway", type=pathlib.Path)
    parser.add_argument("filter", nargs="?", default="", help="part of a topic, a block or a promise")
    parser.add_argument("--record", action="store_true")
    parser.add_argument("--against", type=pathlib.Path, metavar="OTHER")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--cases", type=int, default=160, help="generated configs; four commands each")
    parser.add_argument("--jobs", type=int, default=min(4, os.cpu_count() or 1))
    given = parser.parse_args()
    for name in ("keyway", "against"):
        if binary := getattr(given, name):
            if not os.access(binary, os.X_OK) or binary.is_dir():
                parser.error(f"{binary} is not a program")
            setattr(given, name, binary.resolve())
    if given.against and given.filter not in ("", "named", "fixtures", *PARTS):
        parser.error(f"{given.filter} is not a part")
    if os.geteuid() == 0:
        parser.error("root can read every file, so what an unreadable one does cannot be seen")
    # Not $TMPDIR: messages show the path, and how long it is decides where a terminal wraps them.
    root = pathlib.Path(tempfile.mkdtemp(prefix="keyway-", dir="/tmp"))
    try:
        for name, fake in (("fake", "bin"), ("fake-read-only", "bin-read-only")):
            shutil.copytree(TESTS / "fixtures" / fake, root / name)
        with concurrent.futures.ProcessPoolExecutor(given.jobs, initializer=set_up, initargs=(root, given.keyway, given.against)) as pool:
            failed = against(pool, given, root) if given.against else recorded(pool, given.filter, given.record)
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
