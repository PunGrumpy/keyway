# Changesets

A user-facing change adds a changeset: run `bun run changeset`, pick `keyway`, choose the bump, and
write the entry as it should read in `apps/keyway/CHANGELOG.md`. The first line is the list
item; later lines are indented under it.

On `main`, the Release workflow keeps a `chore: Release keyway` pull request open that applies
the pending changesets: it bumps `apps/keyway/package.json`, mirrors the version into
`apps/keyway/src/version.blood` with `scripts/sync-version.ts`, and writes the changelog. Merging it publishes the release. See [CONTRIBUTING.md](../CONTRIBUTING.md#releasing).

Docs and CI need no changeset. CI asks for one when a pull request changes `apps/keyway/src`,
`integrations`, `skills` or `install.sh`; when such a change does nothing for users, add an empty
one with `bunx changeset --empty`.
