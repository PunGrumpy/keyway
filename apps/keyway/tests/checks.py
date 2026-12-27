"""Named tests for `rex.py`, `install.py` and `repo.py`: a filter picks them by name, and each
failure is one line with what was wanted and what came."""

import os
import pathlib
import shutil
import signal
import sys
import tempfile
import traceback

ROOT = pathlib.Path(__file__).resolve().parents[3]
FIXTURES = ROOT / "apps/keyway/tests/fixtures"
SHOWN = 400

_tests = []
_closers = []


class Wrong(Exception):
    pass


def test(run):
    _tests.append((run.__name__, run, ()))
    return run


def cases(*rows):
    """One test for each row: what the case is, then the arguments."""

    def add(run):
        _tests.extend((f"{run.__name__}: {name}", run, args) for name, *args in rows)
        return run

    return add


def same(got, want, what=""):
    if got == want:
        return
    got, want = repr(got), repr(want)
    start = max(len(os.path.commonprefix([got, want])) - SHOWN // 4, 0)
    raise Wrong(f"{what and what + ': '}wanted {_part(want, start)}, got {_part(got, start)}")


def _part(text, start):
    if len(text) <= SHOWN:
        return text
    return "…" * (start > 0) + text[start : start + SHOWN] + "…" * (start + SHOWN < len(text))


def holds(right, want, got):
    if not right:
        raise Wrong(f"wanted {want}, got {_part(repr(got), 0)}")


def later(close):
    """Runs `close` when the test ends, the last one first."""
    _closers.append(close)


def scratch():
    path = pathlib.Path(tempfile.mkdtemp(prefix="keyway-test-")).resolve()
    later(lambda: shutil.rmtree(path, ignore_errors=True))
    return path


def _failure(run, args):
    try:
        run(*args)
    except Wrong as wrong:
        return str(wrong)
    except Exception as error:
        at = traceback.extract_tb(error.__traceback__)[-1]
        said = _part(repr(error), 0)
        return f"{said} at {pathlib.Path(at.filename).name}:{at.lineno}"
    finally:
        while _closers:
            _closers.pop()()
    return None


def main(wanted=""):
    # A signal this process ignores stays ignored in every program it starts.
    for sig in (signal.SIGHUP, signal.SIGINT, signal.SIGQUIT, signal.SIGTERM):
        if signal.getsignal(sig) == signal.SIG_IGN:
            signal.signal(sig, signal.SIG_DFL)
    signal.pthread_sigmask(signal.SIG_SETMASK, [])

    chosen = [each for each in _tests if wanted in each[0]]
    if not chosen:
        sys.exit(f"no test has {wanted!r} in its name")
    failed = 0
    for name, run, args in chosen:
        wrong = _failure(run, args)
        if wrong is not None:
            failed += 1
            print(f"FAIL {name}: {wrong}".replace("\n", "\\n"), flush=True)
    print(f"{len(chosen) - failed} of {len(chosen)} passed")
    sys.exit(1 if failed else 0)
