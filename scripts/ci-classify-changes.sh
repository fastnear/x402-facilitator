#!/bin/bash
# Classify a pull request's changed files so CI can skip work the change
# cannot affect. Writes four flags to $GITHUB_OUTPUT (stdout when unset):
#
#   docs_only  every changed file is Markdown under docs/ or at the top level
#   rust       a Rust source, lockfile, toolchain, or compiled-in file changed
#   container  an input of the production container recipe changed
#   gate       which quality gate to run: full, docs, or release
#
# "release" means a pure lockstep version bump (scripts/ci-release-prep.py):
# the pull request runs lockfile, release-guard, and docs checks only.
#
# Pull requests skip the container build for Rust source-only changes: the
# quality gate compiles the same code, and every push to main still builds the
# container, which the release requires as evidence. Anything other than a
# pull request (pushes to main, manual runs), an empty or unreadable diff, and
# any change to a workflow runs everything. The binary embeds
# docs/openapi.yaml, docs/catalog/, and migrations/, so those are code.
set -euo pipefail

docs_only=false
rust=true
container=true
gate=full

event=${EVENT_NAME:-}
base=${BASE_SHA:-}
head=${HEAD_SHA:-}
script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)

if [ "$event" = pull_request ] && [ -n "$base" ] && [ -n "$head" ] \
  && files=$(git diff --name-only "$base...$head") && [ -n "$files" ] \
  && ! printf '%s\n' "$files" | grep -Eq '^\.github/workflows/'; then
  if ! printf '%s\n' "$files" | grep -Evq '^(docs/[^[:space:]]+\.md|[^/[:space:]]+\.md)$'; then
    docs_only=true
    gate=docs
  fi
  rust_inputs='^(\.cargo/|crates/|fuzz/|vendor/|migrations/|docs/openapi\.yaml$|docs/catalog/|Cargo\.(toml|lock)$|rust-toolchain\.toml$|deny\.toml$)'
  if ! printf '%s\n' "$files" | grep -Eq "$rust_inputs"; then
    rust=false
  fi
  container_inputs='^(Dockerfile|\.dockerignore|LICENSE|NOTICE|\.cargo/|vendor/|migrations/|docs/openapi\.yaml$|docs/catalog/|Cargo\.(toml|lock)$|rust-toolchain\.toml$|crates/[^/]+/(Cargo\.toml|build\.rs)$)'
  if ! printf '%s\n' "$files" | grep -Eq "$container_inputs"; then
    container=false
  fi
  if [ "$gate" = full ] \
    && [ "$(python3 -B "$script_dir/ci-release-prep.py" "$base" "$head" 2>/dev/null || true)" = true ]; then
    gate=release
    rust=false
    container=false
  fi
fi

{
  echo "docs_only=$docs_only"
  echo "rust=$rust"
  echo "container=$container"
  echo "gate=$gate"
} >>"${GITHUB_OUTPUT:-/dev/stdout}"
