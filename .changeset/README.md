# Changesets

A user-facing change adds a changeset: run `bun run changeset`, pick `keyway`, choose the bump, and
write the entry as it should read in `crates/keyway/CHANGELOG.md`. The first line is the list
item; later lines are indented under it.

On `main`, the Release workflow keeps a `chore: Release keyway` pull request open that applies
the pending changesets: it bumps `crates/keyway/package.json`, mirrors the version into
`Cargo.toml`, `Cargo.lock` and `README.md` with `scripts/sync-version.ts`, and writes the
changelog. Merging it publishes the release. See [CONTRIBUTING.md](../CONTRIBUTING.md#releasing).

Docs and CI need no changeset. CI asks for one when a pull request changes `crates/*/src`,
`integrations`, `skills` or `install.sh`; when such a change does nothing for users, add an empty
one with `bunx changeset --empty`.
