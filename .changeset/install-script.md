---
"keyway": minor
---

Install keyway with `curl -fsSL https://raw.githubusercontent.com/PunGrumpy/keyway/main/install.sh | sh`.
The script downloads the release for your platform, checks it against its SHA-256 and puts
`keyway` and `kw` in `~/.local/bin` (or `KEYWAY_BIN`). Run it again to upgrade, with
`--uninstall` to remove keyway, and with `--dry-run` to see each step without changing anything.
