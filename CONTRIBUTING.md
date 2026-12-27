Thank you for your interest in contributing to keyway!

- [General dependencies](#general-dependencies)
- [Structure of the repository](#structure-of-the-repository)
- [Building keyway](#building-keyway)
- [Running tests](#running-tests)
- [Opening a pull request](#opening-a-pull-request)

## General dependencies

You will need these installed to work on this repository:

- [Blood](https://github.com/anomalyco/blood) 0.0.24, the version
  [`apps/keyway/package.blood`](apps/keyway/package.blood) names. An installed `blood` of another
  version downloads that one by itself. On macOS it needs the Xcode Command Line Tools, on Linux
  Clang 16 or newer.
- Python 3.12 or newer and [LuaJIT](https://luajit.org) for the tests that run the built binary. On
  macOS: `brew install luajit`.
- [Bun](https://bun.com) 1.4.5, the version `package.json` names, for Changesets, Turborepo, the
  scripts in `scripts` and the website. On macOS: `brew install oven-sh/bun/bun`, then
  `bun install`.

## Structure of the repository

- `apps/keyway/src` is keyway: the `keyway` and `kw` binary, one namespace per file, and its unit
  tests in `*_tests.blood`. Its [README](apps/keyway/README.md) says how the parts fit.
- `apps/keyway/tests` runs the built binary, and holds the fixtures and the recorded results.
- `docs` is the user documentation.
- `apps/web` is the website, a Next.js static export built from `README.md` and `docs`.
- `scripts/sync-version.ts` copies the version from `apps/keyway/package.json` into
  `apps/keyway/src/version.blood`.

The repository is also a [Turborepo](https://turborepo.dev) and Bun workspace:
`bunx turbo run build lint test` runs the Blood tasks through `apps/keyway/package.json` and builds
the website. `bun run check` lints and checks the formatting of the website, `scripts` and
the root JS/TS/JSON config with [Ultracite](https://www.ultracite.ai); `bun run fix` fixes what
it can.

The tests say the rest: add an option without its docs row, or start a process outside the files that
may, and `make quality` names the rule.

## Building keyway

```bash
make setup     # once per clone, opt-in: a pre-push hook that runs make quality
make install   # builds keyway and installs it as keyway and kw in ~/.local/bin
make build     # only builds apps/keyway/dist/keyway
```

## Running tests

```bash
make quality   # blood check, blood lint, the unit tests and the tests of the built binary; CI runs the same
make unit      # only the unit tests
make cli       # only the tests of the built binary
make web       # version mirror, Ultracite, scripts typecheck and the website build; CI runs the same
```

The pre-push hook runs `make quality`, and a failure stops the push. Without `make setup`, run
`make quality` yourself before pushing. The hook does not run `make web`: run it when you change
`apps/web`, `scripts` or the root JS/TS/JSON config.

`blood test -k <text>`, in `apps/keyway`, runs the unit tests with that text in their name. Some play
random input and print the seed of a failure. `KEYWAY_BOTS=10000 blood test -k "bots never break the
picker"` plays that many picker sessions, and `KEYWAY_BOT=<seed>` starts from another one.

Tests read `apps/keyway/tests/fixtures`, never your `~/.ssh`, and put a fake `ssh` first on `PATH`.
`tests/commands.py` and `tests/picker.py` compare the built binary with the results in
`tests/expected`. After a change you want, run them with `--record` and read the diff before you
commit. With `--against <another keyway>` they play generated input to both binaries and show what
differs, which is how to check a refactor or a new Blood version.

## Releasing

The version lives in `apps/keyway/package.json`, and [Changesets](https://changesets.dev)
writes it.

1. A pull request that changes what users see runs `bun run changeset`, picks `keyway` and the
   bump, and commits the `.changeset/*.md` file it writes. Its text becomes the changelog entry.
   Docs, CI and refactors need none.
2. On `main`, the Release workflow keeps a `chore: Release keyway` pull request open. It runs
   `bun run version-packages`, which bumps `apps/keyway/package.json`, writes
   `apps/keyway/CHANGELOG.md` and mirrors the version into `apps/keyway/src/version.blood` with
   `scripts/sync-version.ts`.
3. Merge that pull request. The Release workflow sees no tag for the new version, builds Linux and
   macOS binaries, tests each on its own system, and publishes a GitHub release and its `vX.Y.Z` tag with that changelog
   section as its notes.

`make test` fails when `package.json` and `version.blood` disagree.

## Opening a pull request

Fill in the pull request template. Titles follow
[Conventional Commits](https://www.conventionalcommits.org/) without a scope, and the subject
starts with a capital letter:

```
feat: Add Ctrl-W to delete the last word
fix: Keep the ENV label when line 1 has a BOM
```

A change to a command name, flag, exit code, environment variable or TSV column needs a test and
a line in `docs`.
