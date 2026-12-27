"""Rules about the repository's shape that no compiler or lint checks.

Usage: python3 -I tests/repo.py [FILTER]
"""

import json
import os
import re
import sys
import urllib.parse

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from checks import FIXTURES, ROOT, holds, main, same, test  # noqa: E402

APP = ROOT / "apps/keyway"
# What std starts a program with: a `Command`, or one of the calls below it.
STARTS = re.compile(
    r"\bstd\.sys\.(?:[Cc]ommand|exec_\w+|spawn_\w+|run_\w+|Process\.run\w*|ProcSys\.(?:execve|spawn_\w+))\b"
    r'|"(?:execve|execvp?|posix_spawnp?|v?fork|system|popen)"'
)


def shown(paths):
    return sorted(str(path.relative_to(ROOT)) for path in paths)


@test
def no_expected_file_holds_an_escape_byte():
    files = [path for path in (APP / "tests").rglob("*") if path.is_file() and FIXTURES not in path.parents]
    holds(any(path.parent.name == "snapshots" for path in files), "files in tests/snapshots", shown(files))
    same(shown(path for path in files if b"\x1b" in path.read_bytes()), [], "files with an escape byte")


@test
def only_ssh_and_preview_start_a_process():
    sources = [path for path in (APP / "src").rglob("*.blood") if not path.stem.endswith("_tests")]

    def starts(path):
        return any(STARTS.search(line.split("//")[0]) for line in path.read_text().splitlines())

    same(shown(filter(starts, sources)), ["apps/keyway/src/preview.blood", "apps/keyway/src/ssh.blood"],
         "sources that start a process")


@test
def every_file_that_says_the_version_says_the_same_one():
    version = json.loads((APP / "package.json").read_text())["version"]
    holds(re.fullmatch(r"\d+\.\d+\.\d+", version), "X.Y.Z in package.json", version)
    source = (APP / "src/version.blood").read_text()
    same(re.findall(r'pub const VERSION: str = "([^"]*)"', source), [version], "src/version.blood")
    pinned = re.findall(r"(?:--tag |/releases/(?:download|tag)/)v(\d[\w.]*\w)", (ROOT / "README.md").read_text())
    same([other for other in pinned if other != version], [], f"versions README.md pins besides {version}")


@test
def every_relative_link_in_the_docs_points_at_a_file():
    files = [ROOT / "README.md", ROOT / "CONTRIBUTING.md", *sorted((ROOT / "docs").rglob("*.md"))]
    missing, found = [], 0
    for file in files:
        text = re.sub(r"^( *)(```|~~~).*?^\1\2", "", file.read_text(), flags=re.M | re.S)
        text = re.sub(r"`[^`\n]*`(?!\])", "", text)
        links = re.findall(r'\]\(<?([^)\s>]+)|^\[[^\]]+\]:\s*<?([^\s>]+)|\b(?:href|src)="([^"]+)"', text, re.M)
        for link in map("".join, links):
            path = urllib.parse.unquote(link.partition("#")[0])
            if not path or re.match(r"[a-z][a-z0-9+.-]*:", path):
                continue
            found += 1
            if not (file.parent / path).exists():
                missing.append(f"{file.relative_to(ROOT)}: {link}")
    holds(found, "relative links in the docs", found)
    same(missing, [], "links to nothing")


if __name__ == "__main__":
    if len(sys.argv) > 2:
        sys.exit("usage: repo.py [FILTER]")
    main(*sys.argv[1:])
