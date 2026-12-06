---
"keyway": patch
---

`keyway --print --json` keeps stderr empty when a picked host cannot be saved to the recent hosts, as it already did for config warnings. Plain `--print` still warns.
