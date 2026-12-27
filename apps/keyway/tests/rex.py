"""The shipped Rex integration, `integrations/rex/keyway.lua`, loaded in Lua 5.1 as Rex runs it.

Usage: python3 -I tests/rex.py <keyway> [FILTER]

`rex_stub.lua` is Rex. `rex.exec` runs the real programs with a temporary HOME and the fake `ssh`
first on PATH, so a flag keyway no longer takes fails here. `rex.ui.pick` answers what a test
scripts. The programs of a tab and of the fallback layer are taken from the recorded calls and run
as Rex would run them: through pipes, and on a terminal with a person typing.
"""

import fcntl
import json
import os
import pathlib
import pty
import re
import select
import shutil
import signal
import struct
import subprocess
import sys
import termios
import time

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from checks import FIXTURES, ROOT, Wrong, cases, holds, later, main, same, scratch, test  # noqa: E402

KEYWAY = ""
WITHIN = 20
TERMINAL = "com.superlogical.terminal.shell"
INTEGRATION = ROOT / "integrations/rex"
PATH = f"{FIXTURES / 'bin'}:/usr/bin:/bin:/usr/sbin:/sbin"
ESCAPE = re.compile(rb"\x1b(?:\[[?0-9;]*[A-Za-z]|\]8;;\x1b\\)")
CANCELLED = (None, "cancelled")
HOLD = "Press Enter to close."


def fake(name):
    return str(FIXTURES / "rex" / name)


def session_argv(host):
    """The program of a host's tab: the shipped SESSION script around keyway."""
    script = re.search(r"local SESSION = \[\[\n(.*?)\]\]", (INTEGRATION / "keyway.lua").read_text(), re.S)
    return ["/bin/sh", "-c", script[1], "keyway-rex", KEYWAY, host]


def lua(value):
    """`value` as Lua source."""
    if value is None:
        return "nil"
    if isinstance(value, bool):
        return str(value).lower()
    if isinstance(value, (int, float)):
        return repr(value)
    if isinstance(value, dict):
        return "{" + ",".join(f"[{lua(key)}]={lua(field)}" for key, field in value.items()) + "}"
    if isinstance(value, (list, tuple)):
        return "{" + ",".join(map(lua, value)) + "}"
    data = value if isinstance(value, bytes) else value.encode()
    return '"' + "".join(chr(b) if 32 <= b < 127 and b not in b'"\\' else f"\\{b:03}" for b in data) + '"'


class Home:
    """A copy of a fixture's home, or a home with `config`, and a state directory of its own."""

    def __init__(self, name, config=None):
        top = scratch()
        self.path, self.state = top / "home", top / "state"
        self.env = {"HOME": str(self.path), "XDG_STATE_HOME": str(self.state), "PATH": PATH}
        self.record = top / "rex-record"
        self.env["REX_RECORD"] = str(self.record)
        if config is None:
            shutil.copytree(FIXTURES / name, self.path)
        else:
            (self.path / ".ssh").mkdir(parents=True)
            (self.path / ".ssh/config").write_text(config)

    @property
    def history(self):
        return self.state / "keyway/history"

    def recorded(self):
        """The arguments the fake rex was called with, or None when it was not called."""
        return self.record.read_text().splitlines() if self.record.exists() else None

    def run(self, argv, **more):
        # A session of its own has no /dev/tty, whether or not these tests run at a terminal.
        return subprocess.run(argv, env=self.env, cwd=self.path, capture_output=True, timeout=WITHIN, start_new_session=True, **more)


class Rex:
    """The shipped file required by name, as `init.lua` does. Both binaries are set in `paths`,
    the keyway under test and the fake rex, unless a test sets others."""

    def __init__(self, home, config=None):
        self.home = Home(home, config)
        env = {**os.environ}
        for name in ("LUA_INIT", "LUA_PATH", "LUA_CPATH"):
            env.pop(name, None)
        stub = pathlib.Path(__file__).with_name("rex_stub.lua")
        self.lua = subprocess.Popen(
            ["luajit", stub, self.home.path, INTEGRATION],
            env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        )
        later(self.close)
        self.do('require("keyway")')
        self.loaded_calls = self.calls()
        self.set_paths(KEYWAY, fake("rex"))

    def close(self):
        self.lua.kill()
        self.lua.communicate()

    def say(self, chunk):
        data = chunk.encode()
        self.lua.stdin.write(b"%d\n%s" % (len(data), data))
        self.lua.stdin.flush()

    def answer(self, question):
        if question["ask"] == "decode":
            try:
                return f"return {lua(json.loads(question['text']))}"
            except ValueError as error:
                return f"return nil, {lua(str(error))}"
        try:
            done = self.home.run(question["argv"], stdin=subprocess.DEVNULL)
        except OSError as error:
            return f"return nil, {lua(str(error))}"
        return "return " + lua({
            "code": done.returncode, "ok": done.returncode == 0, "timed_out": False,
            "stdout": done.stdout, "stderr": done.stderr,
        })

    def attempt(self, chunk):
        """Whether the chunk ended without an error, and its value or the error."""
        self.say(chunk)
        while line := self.lua.stdout.readline():
            told = json.loads(line)
            if "ask" not in told:
                return told["ok"], told.get("value")
            self.say(self.answer(told))
        raise Wrong("luajit ended")

    def do(self, chunk):
        ok, value = self.attempt(chunk)
        if not ok:
            raise Wrong(f"wanted no error, got {value!r}")
        return value

    def set_paths(self, keyway, rex):
        self.do(f'local paths = require("keyway").paths; paths.keyway = {lua(keyway)}; paths.rex = {lua(rex)}')

    def script(self, *answers):
        """What the next prompts return: a row's id, {"text": typed}, or (None, reason, detail)."""
        for answer in answers:
            values = answer if isinstance(answer, tuple) else (answer,)
            self.do(f"table.insert(rex._answers, {lua(values)})")

    def action(self, args):
        return f"return rex._actions[1].run({{}}, {lua(args)})"

    def run(self, **args):
        return self.do(self.action(args))

    def refused(self, **args):
        """The error the action ends with."""
        ok, value = self.attempt(self.action(args))
        if ok:
            raise Wrong(f"wanted an error, got {value!r}")
        return value

    def calls(self, kind=None):
        calls = self.do("return rex._calls") or []
        return [call for call in calls if kind in (None, call["call"])]

    def call(self, kind):
        found = self.calls(kind)
        same(len(found), 1, f"{kind} calls")
        return found[0]

    def kinds(self):
        return [call["call"] for call in self.calls()]

    def prompts(self):
        """The title and the row ids of every prompt."""
        picks = [pick["args"] for pick in self.calls("pick")]
        return [(pick["title"], [item["id"] for item in pick["items"]]) for pick in picks]

    def handoff(self, keyway):
        """The argv of the fallback layer's terminal, with `keyway` as the program it runs."""
        self.script((None, "unsupported"))
        same(self.run(), None)
        argv = self.call("new_layer")["args"]["layout"]["block"]["options"]["command"]
        argv[4] = keyway
        return argv


class Terminal:
    """`argv` on a terminal of its own. It answers no query, so a program that waits for one shows
    up as a missed deadline."""

    def __init__(self, argv, home):
        self.out = b""
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            try:
                fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
                os.chdir(home.path)
                os.execve(argv[0], argv, {**home.env, "TERM": "xterm-256color"})
            finally:
                os._exit(126)
        later(self.close)

    def close(self):
        if self.pid:
            os.killpg(self.pid, signal.SIGKILL)
            os.waitpid(self.pid, 0)
        os.close(self.fd)

    def read(self, left):
        """Whether the program still has the terminal, after what it writes within `left` seconds."""
        if not select.select([self.fd], [], [], max(left, 0))[0]:
            return True
        try:
            data = os.read(self.fd, 65536)
        except OSError:  # how Linux says that the other end is closed
            data = b""
        self.out += data
        return bool(data)

    def until(self, what, wanted):
        deadline = time.monotonic() + WITHIN
        while not wanted(self.out):
            if time.monotonic() > deadline or not self.read(deadline - time.monotonic()):
                raise Wrong(f"wanted {what}, got {self.out[-300:]!r}")

    def send(self, keys):
        os.write(self.fd, keys.encode())

    def exit(self):
        deadline = time.monotonic() + WITHIN
        while self.read(deadline - time.monotonic()):
            if time.monotonic() > deadline:
                raise Wrong(f"wanted an exit, got {self.out[-300:]!r}")
        while time.monotonic() < deadline:
            pid, status = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                self.pid = 0
                return os.waitstatus_to_exitcode(status)
            time.sleep(0.005)
        raise Wrong("wanted an exit, got a program that closed its terminal and still runs")


@test
def loading_defines_one_action_and_does_nothing_else():
    rex = Rex("inspect")
    same(rex.loaded_calls, [], "calls at load")
    actions = rex.do("return rex._actions")
    same(len(actions), 1, "actions")
    want = {"name": "keyway", "title": "Connect to SSH Host…", "category": "SSH", "args": {"host": "string?"}}
    same({key: actions[0].get(key) for key in want}, want)


@test
def a_host_opens_a_focused_tab_labelled_with_its_env_that_runs_keyway_under_a_hold_on_255():
    rex = Rex("inspect")
    same(rex.run(host="consul1.stg"), {"window_id": "window:1", "host": "stg-consul1"})
    ran = rex.call("exec")
    same(ran["argv"], [KEYWAY, "--print", "--json", "--non-interactive", "--", "consul1.stg"])
    same(ran["opts"]["timeout"], 10)
    same(rex.call("new_window")["args"], {
        "window_label": "stg-consul1 · STAGING",
        "focus": True,
        "layout": {"block": {
            "flavor": TERMINAL,
            "label": "stg-consul1",
            "options": {"shell": "none", "cwd": str(rex.home.path), "command": session_argv("stg-consul1")},
        }},
    })


@cases(
    ("no env is the host alone", "names", "pg-primary", "db-prod"),
    ("a host in the root config has no env", "home", "only-host", "only-host"),
    ("an env from the included file", "inspect", "stg-consul2", "stg-consul2 · STAGING"),
)
def the_tab_label_is_host_dot_env(home, host, want):
    rex = Rex(home)
    rex.run(host=host)
    same(rex.call("new_window")["args"]["window_label"], want)


@test
def a_long_label_is_cut_to_what_rex_takes():
    rex = Rex("rex-long")
    rex.run(host="long-host")
    label = rex.call("new_window")["args"]["window_label"]
    holds(len(label.encode()) <= 128, "at most 128 bytes", label)
    holds(label.startswith("long-host · ÉNVÉNV") and label.endswith("…"), "the label's start and an ellipsis", label)


@cases(
    ("no such host", "names", "nope",
     'no host matches "nope"\nFix: list every host with `keyway ls`.'),
    ("a loose match", "names", "db-pr",
     'no host is named "db-pr"; "db-prod" matches loosely\n'
     "Fix: connect with `keyway --non-interactive db-prod`, or list candidates with `keyway ls db-pr`."),
    ("a prefix is loose too", "names", "web-",
     'no host is named "web-"; "web-2" matches loosely\n'
     "Fix: connect with `keyway --non-interactive web-2`, or list candidates with `keyway ls web-`."),
    ("no hosts", "empty", "x",
     "no hosts found in ~/.ssh/config or the files it Includes\n"
     "Fix: add `Host` lines; ENV and WHAT come from comments."),
)
def a_host_keyway_refuses_is_an_action_error_with_its_fix(home, host, want):
    rex = Rex(home)
    same(rex.refused(host=host), want)
    same(rex.kinds(), ["exec"])


@test
def a_keyway_too_old_for_print_is_named_by_its_own_text():
    rex = Rex("names")
    rex.set_paths(fake("keyway-old"), None)
    same(rex.refused(host="web"),
         'Error: unknown option "--print"\n'
         "Fix: keyway accepts --help, --no-color, --non-interactive, --version.")


@test
def a_binary_set_in_paths_that_is_not_there_is_an_error_naming_it():
    rex = Rex("names")
    rex.set_paths("/nonexistent/keyway", None)
    error = rex.refused(host="web")
    holds(error.startswith("keyway not found at /nonexistent/keyway"), "the path it was given", error)
    holds("\nFix: " in error, "a fix", error)
    same(rex.kinds(), [])


@cases(
    ("keyway for a host", "keyway", {"host": "web"}, []),
    ("keyway for the palette", "keyway", {}, []),
    ("rex for the fallback layer, after the palette is tried", "rex", {}, ["exec", "pick"]),
)
def a_binary_in_none_of_the_usual_places_is_an_error_listing_them(name, args, ran):
    rex = Rex("names")
    rex.script((None, "unsupported"))
    other = fake("rex") if name == "keyway" else KEYWAY
    rex.set_paths(*((None, other) if name == "keyway" else (other, None)))
    # This machine may have either one installed. Only the other one is there to be found.
    rex.do(f"""
      local real = io.open
      io.open = function(path, mode)
        if path == {lua(other)} then return real(path, mode) end
        return nil
      end
    """)
    error = rex.refused(**args)
    home = rex.home.path
    want = f"{name} not found in {home}/.local/bin/{name}, /opt/homebrew/bin/{name}, /usr/local/bin/{name}"
    holds(error.startswith(want), repr(want), error)
    want = f'set require("keyway").paths.{name} in init.lua'
    holds(want in error, repr(want), error)
    same(rex.kinds(), ran)


@test
def no_host_lists_the_hosts_in_the_palette_and_a_pick_opens_the_tab_host_would():
    rex = Rex("ui")
    rex.set_paths(KEYWAY, None)
    rex.script("newstg-consul2")
    same(rex.run(), {"window_id": "window:1", "host": "newstg-consul2"})
    same(rex.kinds(), ["exec", "pick", "exec", "new_window"])
    same(rex.calls("exec")[0], {
        "call": "exec",
        "argv": [KEYWAY, "ls", "--recent", "--json"],
        "opts": {"timeout": 10, "cwd": str(rex.home.path)},
    })

    def row(host, env, what=None):
        shown = {"id": host, "title": host, "icon": "server", "detail": env}
        return {**shown, "subtitle": what} if what else shown

    same(rex.call("pick")["args"], {
        "title": "Connect to SSH Host",
        "placeholder": "Search host, ENV or what",
        "allow_other": True,
        "items": [
            row("lab-a", "LAB", "LAB — personal VMs"),
            row("lab-b", "LAB", "build box"),
            row("newstg-consul1", "NEW STAGING", "consul server 1 — mgmt"),
            row("newstg-consul2", "NEW STAGING"),
            row("newstg-bastion", "NEW STAGING", "bastion"),
        ],
    })

    rex.run(host="newstg-consul2")
    picked, named = rex.calls("new_window")
    same(named, picked, "the tab of a host given by name")


@test
def the_palette_lists_the_hosts_you_used_first_and_a_typed_query_breaks_ties_by_last_use():
    rex = Rex("ui")
    rex.home.history.parent.mkdir(parents=True)
    rex.home.history.write_text("1794556700\tnewstg-consul2\n1794556790\tlab-b\n1794556800\tnewstg-consul1\n")
    rex.script({"text": "newstg"}, CANCELLED)
    same(rex.run(), None)
    same(rex.prompts(), [
        ("Connect to SSH Host", ["newstg-consul1", "lab-b", "newstg-consul2", "lab-a", "newstg-bastion"]),
        ('3 hosts match "newstg"', ["newstg-consul1", "newstg-consul2", "newstg-bastion"]),
    ])


@test
def a_keyway_too_old_for_recent_fails_with_its_own_usage_error():
    rex = Rex("ui")
    rex.set_paths(fake("keyway-no-recent"), None)
    same(rex.refused(),
         'unknown option "--recent"\n'
         "Fix: keyway list accepts --help, --json, --no-color, --non-interactive, --version.")
    same(rex.kinds(), ["exec"])


@cases(
    ("several hosts", "web", '2 hosts match "web"', ["web", "web-2"]),
    ("an alias no row shows", "pg-primary", '1 host matches "pg-primary"', ["db-prod"]),
    ("an address no row shows", "192.0.2.3", '1 host matches "192.0.2.3"', ["db-prod"]),
    ("a query that starts with a dash is text", "-2", '1 host matches "-2"', ["web-2"]),
)
def typed_text_asks_keyway_again_and_the_title_counts_what_it_found(typed, title, ids):
    rex = Rex("names")
    rex.script({"text": typed}, CANCELLED)
    same(rex.run(), None)
    same(rex.kinds(), ["exec", "pick", "exec", "pick"])
    same(rex.calls("exec")[1]["argv"], [KEYWAY, "ls", "--recent", "--json", "--", typed])
    first, second = rex.prompts()
    same(first[0], "Connect to SSH Host")
    same(second, (title, ids))


@test
def a_query_that_matches_nothing_asks_again_and_a_later_pick_still_connects():
    rex = Rex("names")
    rex.script({"text": "zzz"}, {"text": "  pg-primary "}, "db-prod")
    same(rex.run(), {"window_id": "window:1", "host": "db-prod"})
    same(rex.prompts()[1:], [('No host matches "zzz"', []), ('1 host matches "pg-primary"', ["db-prod"])])
    same(rex.call("new_window")["args"]["window_label"], "db-prod")


@cases(("esc", "cancelled"), ("no answer in time", "timeout"))
def a_prompt_with_no_choice_ends_the_action_quietly(reason):
    rex = Rex("ui")
    rex.script((None, reason))
    same(rex.run(), None)
    same(rex.kinds(), ["exec", "pick"])


@cases(
    ("no app", "no_client", None,
     "no Rex app is connected to show the host list\nFix: open the Rex app, then run the action again."),
    ("another prompt is open", "busy", None,
     "Rex is showing another prompt\nFix: answer or close it, then run the action again."),
    ("failed, with its detail", "failed", "boom", "Rex could not show the host list: boom"),
    ("failed, with no detail", "failed", None, "Rex could not show the host list"),
    ("a reason Rex adds later", "later", None, "Rex gave no answer to the host list: later"),
)
def a_prompt_rex_cannot_show_is_an_action_error(reason, detail, want):
    rex = Rex("ui")
    rex.script((None, reason, detail))
    same(rex.refused(), want)
    same(rex.kinds(), ["exec", "pick"])


@test
def a_config_without_hosts_is_keyways_error_and_no_prompt_opens():
    rex = Rex("empty")
    same(rex.refused(),
         "no hosts found in ~/.ssh/config or the files it Includes\n"
         "Fix: add `Host` lines; ENV and WHAT come from comments.")
    same(rex.kinds(), ["exec"])


@test
def a_config_warning_is_logged_and_the_hosts_are_still_listed():
    rex = Rex("warns")
    rex.script(CANCELLED)
    same(rex.run(), None)
    same(rex.kinds(), ["exec", "log", "pick"])
    log = rex.call("log")
    same(log["level"], "warn")
    holds(log["message"].endswith(": skipped, include cycle"), "an include cycle", log["message"])
    same(rex.prompts()[0][1], ["warm-a", "warm-b"])


@test
def more_hosts_than_rex_takes_are_cut_and_the_title_says_so():
    rex = Rex("many hosts", "".join(f"Host host-{n:04}\n" for n in range(2345)))
    rex.script({"text": "host-"}, {"text": "host-1"}, CANCELLED)
    same(rex.run(), None)
    prompts = rex.prompts()
    same([title for title, _ in prompts], [
        "First 2,000 of 2,345 hosts",
        'First 2,000 of 2,345 hosts match "host-"',
        '1,000 hosts match "host-1"',
    ])
    same([(len(ids), ids[0], ids[-1]) for _, ids in prompts[:2]], [(2000, "host-0000", "host-1999")] * 2)
    same(len(prompts[2][1]), 1000)


@test
def a_rex_app_too_old_for_prompts_gets_a_focused_layer_that_runs_the_hand_off_with_both_binaries():
    rex = Rex("ui")
    rex.script((None, "unsupported"))
    same(rex.run(), None)
    same(rex.kinds(), ["exec", "pick", "new_layer"])
    layer = rex.call("new_layer")["args"]
    same((layer["bounds"], layer["focus"]), ([0.1, 0.1, 0.8, 0.8], True))
    block = layer["layout"]["block"]
    same((block["flavor"], block["label"], block["options"]["shell"]), (TERMINAL, "keyway", "none"))
    argv = block["options"]["command"]
    same(argv[:2] + argv[3:], ["/bin/sh", "-c", "keyway-rex", KEYWAY, fake("rex")])


def through_pipes(argv, home, **env):
    """Runs a layer's or a tab's program with Enter on stdin, for one that waits for it."""
    home.env.update(env)
    done = home.run(argv, input=b"\n")
    return done.returncode, done.stdout.decode(), done.stderr.decode()


@test
def the_hand_off_gives_the_picked_host_back_to_the_action():
    rex = Rex("home")
    same(through_pipes(rex.handoff(KEYWAY), rex.home)[:2], (0, ""))
    same(rex.home.recorded(), ["do", "keyway", "host=only-host"])
    rex.run(host="only-host")
    same(rex.call("new_window")["args"]["layout"]["block"]["options"]["command"], session_argv("only-host"))


@cases(
    ("esc closes quietly", "130", 0, False),
    ("enter on no match closes quietly", "1", 0, False),
    ("any other failure waits for enter", "2", 2, True),
    ("a missing ssh waits too", "127", 127, True),
)
def the_hand_off_closes_quietly_only_on_a_cancel(status, want, waits):
    rex = Rex("ui")
    code, out, err = through_pipes(rex.handoff(fake("keyway-exits")), rex.home, FAKE_EXIT=status)
    same((code, HOLD in out), (want, waits), "the exit status, and whether it waits")
    same(err, "keyway-exits --print\n")
    same(rex.home.recorded(), None)


@test
def the_hand_off_waits_when_keyway_is_too_old_for_print():
    rex = Rex("ui")
    code, out, err = through_pipes(rex.handoff(fake("keyway-old")), rex.home)
    same((code, HOLD in out), (2, True), "the exit status, and whether it waits")
    holds('unknown option "--print"' in err, "keyway's own error", err)
    same(rex.home.recorded(), None)


@test
def the_hand_off_waits_when_rex_refuses_the_host():
    rex = Rex("home")
    code, out, _ = through_pipes(rex.handoff(KEYWAY), rex.home, REX_EXIT="3")
    same((code, HOLD in out), (3, True), "the exit status, and whether it waits")
    same(rex.home.recorded(), ["do", "keyway", "host=only-host"])


@cases(
    ("ssh failing to connect waits for enter", "255", True),
    ("a logout closes the tab", "0", False),
    ("a remote status passes through", "130", False),
)
def the_tab_holds_only_when_ssh_itself_fails(status, waits):
    argv = session_argv("web")
    argv[4] = fake("keyway-exits")
    code, out, err = through_pipes(argv, Home("ui"), FAKE_EXIT=status)
    same((code, HOLD in out), (int(status), waits), "the exit status, and whether it waits")
    same(err, "keyway-exits -- web\n")


@test
def a_host_opened_in_a_tab_is_remembered_for_the_next_palette():
    home = Home("ui")
    same(Terminal(session_argv("lab-b"), home).exit(), 0)
    history = home.history.read_text()
    holds(re.fullmatch(r"\d+\tlab-b\n", history), "one use of lab-b", history)


@cases(
    ("enter hands the host to rex", "lab-a\r", ["do", "keyway", "host=lab-a"]),
    ("esc closes it without calling rex", "\x1b", None),
)
def the_picker_in_the_fallback_layer(keys, called):
    rex = Rex("ui")
    layer = Terminal(rex.handoff(KEYWAY), rex.home)

    def drawn(out):
        text = ESCAPE.sub(b"", out).decode(errors="replace")
        return b"\x1b[?1049h" in out and "Connect ↵" in text and "╰" in text

    layer.until("the picker", drawn)
    layer.send(keys)
    layer.until("the picker to close", lambda out: b"\x1b[?1049l" in out)
    same(layer.exit(), 0)
    same(rex.home.recorded(), called)


@test
def the_docs_show_the_lines_the_tests_load():
    for file, lines in {
        "docs/rex.md": [
            'require("keyway")', 'rex.bind("ctrl+a>s", "keyway")', "rex do keyway host=",
            "integrations/rex/keyway.lua",
        ],
        "docs/README.md": ["(rex.md)"],
        "README.md": ["docs/rex.md"],
    }.items():
        text = (ROOT / file).read_text()
        same([line for line in lines if line not in text], [], f"lines {file} lacks")


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3):
        sys.exit("usage: rex.py <keyway> [FILTER]")
    if shutil.which("luajit") is None:
        sys.exit("FAIL rex.py: wanted luajit on PATH, got none; install it with `brew install luajit` or `apt-get install luajit`")
    KEYWAY = str(pathlib.Path(sys.argv[1]).resolve())
    main(*sys.argv[2:])
