---
"keyway": patch
---

Several keyway processes that fill the history file at once no longer throw away the older half of it, and a line cut short by a crash or a full disk no longer swallows the next connection.
