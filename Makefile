.PHONY: quality all web toolchain check lint test unit cli build install setup

# The CPU a build may use. Blood's default needs a Haswell or newer.
export BLOOD_CPU := generic

APP := apps/keyway
BIN := $(APP)/dist/keyway
TESTS := python3 -I $(APP)/tests

quality: check lint test

all: quality web

# What the CI web job runs after bun install. The diff names the files sync-version.ts writes, so
# other uncommitted work does not fail it.
web:
	bun scripts/sync-version.ts && git diff --exit-code -- $(APP)/src/version.blood
	bun run check
	bunx tsc --noEmit -p scripts
	bunx turbo run build typecheck --filter=web

toolchain:
	cd $(APP) && blood pkg fetch

check: toolchain
	cd $(APP) && blood check
lint: check
	cd $(APP) && blood lint

test: unit cli
unit: toolchain
	cd $(APP) && blood test
cli: build
	cd $(APP) && blood build keyway.history_writer.main -o dist/history-writer
	$(TESTS)/repo.py
	$(TESTS)/install.py
	$(TESTS)/commands.py $(BIN)
	$(TESTS)/history_processes.py $(BIN) $(APP)/dist/history-writer
	$(TESTS)/picker.py $(BIN)
	$(TESTS)/terminal.py $(BIN)
	$(TESTS)/rex.py $(BIN)

build:
	mkdir -p $(APP)/dist
	cd $(APP) && blood build --release -o dist/keyway

setup:
	git config core.hooksPath .githooks

# Copied beside the old file and renamed, so a keyway that is running keeps the file it has.
install: build
	mkdir -p "$(HOME)/.local/bin"
	for exe in keyway kw; do \
		cp $(BIN) "$(HOME)/.local/bin/.$$exe.new" && mv -f "$(HOME)/.local/bin/.$$exe.new" "$(HOME)/.local/bin/$$exe" || exit 1; \
	done
