# keyway-core

## Purpose

keyway's domain, with no terminal in it: which hosts `~/.ssh/config` defines, how a query ranks
them, what each key does, and what `ssh -G` says about a host. This crate cannot name a terminal
type because it does not depend on one, and `cargo deny` fails if `ratatui` or `crossterm` is ever
added to it. `keyway-ui` owns the terminal (raw mode, drawing, reading keys); `keyway-cli`
decides what to say.
