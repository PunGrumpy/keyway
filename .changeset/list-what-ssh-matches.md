---
"keyway": patch
---

keyway lists the hosts ssh would match. A name that a `!pattern` on the same `Host` line excludes no longer gets a row, nor does a host whose file is included from inside another `Host` block, which now shows a warning. Single quotes, backslash escapes and quoted keywords read as ssh reads them.
