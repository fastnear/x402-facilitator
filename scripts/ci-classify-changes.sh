#!/bin/bash
# Classify a pull request's changed files so CI can skip work the change
# cannot affect. Writes three flags to $GITHUB_OUTPUT (stdout when unset):
#
#   docs_only  every changed file is Markdown under docs/ or at the top level
#   rust       a Rust source, lockfile, toolchain, or compiled-in file changed
#   container  an input of the production container image changed
#
# Anything other than a pull request (pushes to main, manual runs), an empty
# or unreadable diff, and any change to a workflow runs everything. The binary
# embeds docs/openapi.yaml, docs/catalog/, and migrations/, so those are code.
set -euo pipefail

docs_only=false
rust=true
container=true

event=${EVENT_NAME:-}
base=${BASE_SHA:-}
head=${HEAD_SHA:-}

if [ "$event" = pull_request ] && [ -n "$base" ] && [ -n "$head" ] \
  && files=$(git diff --name-only "$base...$head") && [ -n "$files" ] \
  && ! printf '%s\n' "$files" | grep -Eq '^\.github/workflows/'; then
  if ! printf '%s\n' "$files" | grep -Evq '^(docs/[^[:space:]]+\.md|[^/[:space:]]+\.md)$'; then
    docs_only=true
  fi
  rust_inputs='^(\.cargo/|crates/|fuzz/|vendor/|migrations/|docs/openapi\.yaml$|docs/catalog/|Cargo\.(toml|lock)$|rust-toolchain\.toml$|deny\.toml$)'
  if ! printf '%s\n' "$files" | grep -Eq "$rust_inputs"; then
    rust=false
  fi
  if [ "$rust" = false ] \
    && ! printf '%s\n' "$files" | grep -Eq '^(Dockerfile|\.dockerignore|LICENSE|NOTICE)$'; then
    container=false
  fi
fi

{
  echo "docs_only=$docs_only"
  echo "rust=$rust"
  echo "container=$container"
} >>"${GITHUB_OUTPUT:-/dev/stdout}"
