---
"keyway": patch
---

keyway reads at most 1 MiB from `ssh -G`, so an `ssh` that never stops printing cannot fill the memory.
