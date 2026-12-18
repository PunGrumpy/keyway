---
"keyway": patch
---

The picker no longer redraws every few milliseconds while `ssh -G` works out the selected host's route: it draws again only for a key or the answer. A 2 s wait now writes 2 frames to the terminal instead of about 250.
