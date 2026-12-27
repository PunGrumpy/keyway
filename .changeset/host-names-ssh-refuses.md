---
"keyway": minor
---

keyway warns about a `Host` name that ssh does not use as written: `ops@web` and `ssh://web`, which ssh looks up as `web`, and names it refuses, such as `we$b`, `-x` or `a,b`. The host stays in the list and keyway still tries to connect. In `ls --json` the warning has the kind `bad_host`.
