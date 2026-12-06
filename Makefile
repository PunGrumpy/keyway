.PHONY: quality all web fmt toml lint deny test bench fix setup install

quality: fmt toml lint deny test

all: quality web

# What the CI web job runs after bun install. The diff names the files sync-version.ts writes, so
# other uncommitted work does not fail it.
web:
	bun scripts/sync-version.ts && git diff --exit-code -- Cargo.toml Cargo.lock README.md
	bun run check
	bunx tsc --noEmit -p scripts
	bunx turbo run build typecheck --filter=web

fmt:
	cargo fmt --check
toml:
	taplo format --check
lint:
	cargo lint
deny:
	cargo deny --all-features check licenses advisories bans sources
test:
	cargo test --workspace --locked
bench:
	cargo bench -p keyway --bench scale

fix:
	cargo fmt
	taplo format

setup:
	git config core.hooksPath .githooks

install:
	if [ -L "$(HOME)/.local/bin/keyway" ]; then rm "$(HOME)/.local/bin/keyway"; fi
	cargo install --locked --path crates/keyway --root $(HOME)/.local
