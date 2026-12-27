"""`install.sh` at the repository root, run with `sh` against a fake release in a temporary
directory: the archive and `.sha256` the release workflow publishes, at a `file://` URL, with two
tiny scripts for `keyway` and `kw`.

Usage: python3 -I tests/install.py [FILTER]
"""

import hashlib
import os
import platform
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from checks import ROOT, holds, main, same, scratch, test  # noqa: E402

VERSION = "9.9.9"
BINARIES = ["keyway", "kw"]
PATH = "/usr/bin:/bin:/usr/sbin:/sbin"


def target():
    """The release target `install.sh` picks on this machine."""
    arch = {"arm64": "aarch64", "aarch64": "aarch64", "x86_64": "x86_64"}[platform.machine()]
    return arch + {"Darwin": "-apple-darwin", "Linux": "-unknown-linux-musl"}[platform.system()]


NAME = f"keyway-{VERSION}-{target()}"


class Release:
    """A fake release, and an install directory that does not exist yet."""

    def __init__(self):
        self.root = scratch()
        self.bin = self.root / "bin"
        self.url = f"file://{self.root}/releases"
        unpacked = self.root / "build" / NAME
        unpacked.mkdir(parents=True)
        for binary in BINARIES:
            (unpacked / binary).write_text(f"#!/bin/sh\necho {binary} {VERSION}\n")
            (unpacked / binary).chmod(0o755)
        release = self.root / "releases" / f"v{VERSION}"
        release.mkdir(parents=True)
        self.archive = release / f"{NAME}.tar.gz"
        with tarfile.open(self.archive, "w:gz") as archive:
            archive.add(unpacked, NAME)
        digest = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        # As `shasum -a 256` and `sha256sum` write it.
        (release / f"{NAME}.tar.gz.sha256").write_text(f"{digest}  {NAME}.tar.gz\n")

    def install(self, *args):
        """The exit status, stdout and stderr of `install.sh`."""
        done = subprocess.run(
            ["sh", ROOT / "install.sh", *args],
            env={"PATH": PATH, "HOME": f"{self.root}/home", "KEYWAY_BIN": str(self.bin), "KEYWAY_BASE_URL": self.url},
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60,
        )
        return done.returncode, done.stdout, done.stderr

    def installed(self):
        return sorted(os.listdir(self.bin)) if self.bin.exists() else []


@test
def installs_keyway_and_kw_into_keyway_bin():
    release = Release()
    code, out, err = release.install("--version", VERSION)
    same(code, 0, f"the exit status, with {err!r}")
    same(release.installed(), BINARIES)
    for binary in BINARIES:
        path = release.bin / binary
        same(oct(path.stat().st_mode & 0o777), "0o755", f"the mode of {binary}")
        same(subprocess.run([path], capture_output=True, text=True, timeout=60).stdout, f"{binary} {VERSION}\n")
    holds(out.endswith("Run keyway to pick a host.\n"), "the next step last", out)
    holds("\x1b" not in out, "no escapes in a pipe", out)
    holds(err.startswith(f"! {release.bin} is not on your PATH."), "a warning about PATH", err)


@test
def running_it_again_replaces_the_binaries():
    release = Release()
    release.bin.mkdir()
    (release.bin / "keyway").write_text("old")
    code, _, err = release.install("--version", VERSION)
    same(code, 0, f"the exit status, with {err!r}")
    same((release.bin / "keyway").read_text(), f"#!/bin/sh\necho keyway {VERSION}\n")


@test
def dry_run_prints_every_step_and_installs_nothing():
    release = Release()
    code, out, err = release.install("--version", VERSION, "--dry-run")
    same(code, 0, f"the exit status, with {err!r}")
    same(out.splitlines(), [
        f"› Install keyway {VERSION} for {target()} into {release.bin}",
        f"› Download {release.url}/v{VERSION}/{NAME}.tar.gz",
        f"› Download {release.url}/v{VERSION}/{NAME}.tar.gz.sha256",
        f"› Check {NAME}.tar.gz against its SHA-256",
        f"› Unpack {NAME}.tar.gz",
        f"› Move keyway to {release.bin}/keyway",
        f"› Move kw to {release.bin}/kw",
        "Dry run: nothing was downloaded or changed.",
    ])
    same(release.bin.exists(), False, "the install directory is there")


@test
def a_corrupted_archive_fails_and_installs_nothing():
    release = Release()
    with release.archive.open("ab") as archive:
        archive.write(b"\0")
    code, _, err = release.install("--version", VERSION)
    same(code, 1, "the exit status")
    holds(err.startswith(f"Error: {NAME}.tar.gz does not match its SHA-256"), "the archive that does not match", err)
    holds("\nFix: " in err, "a fix", err)
    same(release.installed(), [])


@test
def uninstall_removes_both_and_keeps_the_history():
    release = Release()
    same(release.install("--version", VERSION)[0], 0, "the exit status of the install")
    history = release.root / "home/.local/state/keyway/history"
    history.parent.mkdir(parents=True)
    history.write_text("1794556700\tlab-a\n")

    code, _, err = release.install("--uninstall", "--dry-run")
    same(code, 0, f"the exit status of the dry run, with {err!r}")
    same(release.installed(), BINARIES, "after a dry run")

    code, out, err = release.install("--uninstall")
    same(code, 0, f"the exit status, with {err!r}")
    same(release.installed(), [])
    same(out.splitlines(), [
        f"› Remove {release.bin}/keyway",
        f"› Remove {release.bin}/kw",
        f"Your history in {history.parent} stays; remove it yourself if you want it gone.",
    ])
    same(history.read_text(), "1794556700\tlab-a\n", "the history")


@test
def an_unknown_option_is_a_usage_error():
    same(Release().install("--nope"), (
        2, "", 'Error: unknown option "--nope"\nFix: run install.sh --help for the options.\n',
    ))


if __name__ == "__main__":
    if len(sys.argv) > 2:
        sys.exit("usage: install.py [FILTER]")
    main(*sys.argv[1:])
