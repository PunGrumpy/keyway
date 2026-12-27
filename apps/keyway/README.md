# keyway

The `keyway` and `kw` binary, written in [Blood](https://github.com/anomalyco/blood) 0.0.24. Users
read [the documentation](../../docs/README.md). This page is for changing the code, and
[CONTRIBUTING.md](../../CONTRIBUTING.md) says how to build and test it.

## How the parts fit

- `args.blood` and `spec.blood` read the command line, and `help.blood` prints it. `main.blood` runs
  the command: `list.blood`, `inspect.blood`, `examine.blood` (doctor) or `pick.blood`.
- `config.blood` reads `~/.ssh/config` and its Includes, `history.blood` the hosts used before.
- `picker.blood` is the picker's state and knows no terminal. `rank.blood` orders the hosts with the
  matcher in `nucleo.blood`. `typo.blood` and `pasted.blood` find a host when nothing matches.
- A frame is a value. `screen.blood` draws the whole terminal into a new `Grid` of cells, and
  `grid.blood` writes the cells that differ from the frame before. `app.blood` waits for bytes, a new
  size or the preview, applies all that came, and draws once.
- There is no thread. `preview.blood` moves the one `ssh -G` that runs on by a step each time the loop
  comes round, and kills its process group after 2 seconds or 1 MiB.
- `output.blood` is everything keyway prints outside the picker. Text from a config goes through
  `keyway.text.printable` first.

`needs` in each signature says what a function touches, so most unit tests give it a disk, a clock or
a terminal that is only in memory. `package.blood` lists the C functions keyway calls itself.

## Tests

- `picker_tests.blood` walks every state a small picker can reach, and checks that the selection is a
  listed host, that a frame shows it, and that Esc, Ctrl-C and Enter always lead out.
- `bots_tests.blood` plays seeded users against the picker and checks what
  [the picker's page](../../docs/picker.md) promises after every step.
- `search_tests.blood` compares the order of the hosts with a second, slow reading of the rules in
  the docs.
- `tests/*.py` run the built binary. Each says at its top what it checks.

## Known limits

- A `HOME` or `XDG_STATE_HOME` that is not UTF-8 is not found, because Blood's paths are text. File
  names under it that are not UTF-8 work.
- When keyway traps, the terminal is given back and the trap's own message is lost.
- A `blood` store (`--db`) serves one directory: a second checkout that shares one can get the test
  results of the first.

## Upgrading Blood

Blood is pre-alpha and may change in any release. Change the version in `package.blood` and in
`.github/actions/setup-blood`, run `blood pkg fetch` and `make quality`, and compare the new binary
with the old one: `python3 tests/commands.py <new> --against <old>`, and the same with `picker.py`.

`unicode.blood` and `cells.blood` hold generated tables, because Blood's own Unicode data is
newer and would rank and align some text differently. `nucleo.blood`, `glob.blood` and these tables
are copies by hand, so a fix in the projects [the notices](../../THIRD_PARTY_NOTICES.md) name does
not arrive by itself.
