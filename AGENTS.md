# Agent guidelines

Run `make quality` before pushing; CI runs the same: formatting, lints, dependency rules, every
test and the docs tables. CI also asks for a changeset (`bun run changeset`) when a change is
user-facing, and checks the pull request title: `type: Subject`, uppercase subject, no scope.
