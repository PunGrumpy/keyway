# keyway-cli

## Purpose

The command line of keyway: it parses argv, runs the command, prints what went wrong and picks
the exit code. The `keyway` binary is one call into `keyway_cli::main`. Rules live in
`keyway-core`; `keyway-ui` owns the terminal, the colour and the host table, while the help and
`inspect` text is written here.
