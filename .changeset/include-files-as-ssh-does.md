---
"keyway": patch
---

`Include` finds the files ssh does, in the same order: `**` is `*`, `\*` is a literal star, and `*/x.conf` sorts by the whole path. Files that all include each other no longer hang keyway.
