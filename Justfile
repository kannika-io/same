# Common development tasks. Run `just` to list them.
#
# The checks: every CI job runs one recipe, so `just ci` locally runs what CI
# runs (`just ci-job-parity` keeps the two in step). Each check is a
# `cargo xtask` subcommand, in `xtask/`.

default:
    @just --list

# ── The umbrella recipes ────────────────────────────────────────────────────

# Everything CI runs, cheapest first
ci: fmt-check crate-rules sans-io ci-job-parity clippy test

# The fast subset, before every commit. Needs no Docker
pre-commit: fmt-check crate-rules sans-io clippy test

# Another name for `pre-commit`
check: pre-commit

# Install `just pre-commit` as the git pre-commit hook; refuses to replace another hook
install-hooks:
    #!/usr/bin/env bash
    set -euo pipefail
    hook="$(git rev-parse --git-path hooks)/pre-commit"
    ours=$'#!/bin/sh\nexec just pre-commit'
    if [ -e "$hook" ] && [ "$(cat "$hook")" != "$ours" ]; then
        echo "$hook already exists and is not ours; add 'just pre-commit' to it, or move it away and run 'just install-hooks' again" >&2
        exit 1
    fi
    printf '%s\n' "$ours" > "$hook"
    chmod +x "$hook"
    echo "installed $hook"

# ── The checks (each runs in one CI job) ────────────────────────────────────

# Formatting, check only
fmt-check:
    cargo xtask fmt-check

# Rewrite files to satisfy the formatter
fmt:
    cargo fmt --all

# Clippy over every target of every crate, warnings denied
clippy:
    cargo xtask clippy

# Every test that needs no Docker, the checks' own tests included
test:
    cargo xtask test

# The crate layout: each crate's kind and which crate may depend on which
crate-rules:
    cargo xtask crate-rules

# The sans-IO crates hold logic only: dependencies, clippy.toml, lib.rs
sans-io:
    cargo xtask sans-io

# Every `just ci` recipe has a CI job, and `ci-success` needs every job
ci-job-parity:
    cargo xtask ci-job-parity

# ── Building and the Docker-backed tests ────────────────────────────────────

# Build the debug binary
build:
    cargo build

# Full suite including the Redpanda-backed integration tests (needs Docker)
test-all:
    cargo test --workspace --no-fail-fast

# End-to-end run of `same map` against two Redpanda containers (needs Docker, curl, jq)
smoke:
    scripts/smoke-test.sh

# Same as `smoke`, and also runs a build of `main` for comparison
smoke-compare:
    scripts/smoke-test.sh --compare-main

# Open a release PR for the given version via the Prepare release workflow (needs gh). See RELEASING.md
prepare-release version:
    gh workflow run prepare-release.yml -f version={{version}}
    @echo "Dispatched. Follow with: gh run watch"
