# keyway-ui

## Purpose

The terminal side of keyway: the colour decision for each output stream, console output, the `ls`
host table and the picker. The text of the help pages and of `inspect` is written in `keyway-cli`,
with a `ColorConfig` from here. The picker owns raw mode and the alternate screen, draws with
ratatui through crossterm and maps crossterm key events to `keyway_core::Key`. This is the only
crate that names a ratatui or crossterm type. What a key does and which rows match live in
`keyway-core`; what to say lives in `keyway-cli`.
