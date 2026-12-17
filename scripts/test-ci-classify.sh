#!/bin/bash
# Regression tests for scripts/ci-classify-changes.sh. A wrong "skip" would
# let a code change merge without the Rust gate, fuzzing, or container build,
# so every ambiguous case must classify as "run everything".
set -euo pipefail

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
classify="$repo_root/scripts/ci-classify-changes.sh"
bash -n "$classify"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git -C "$work" init -q
git -C "$work" config user.email ci@example.invalid
git -C "$work" config user.name ci
git -C "$work" config commit.gpgsign false
printf 'seed\n' >"$work/README.md"
git -C "$work" add -A
git -C "$work" commit -qm seed
base=$(git -C "$work" rev-parse HEAD)

fail() {
  echo "ci classification test failed: $*" >&2
  exit 1
}

# expect <label> <event> <expected docs_only,rust,container> <path>...
expect() {
  local label=$1 event=$2 want=$3
  shift 3
  git -C "$work" checkout -q "$base"
  git -C "$work" checkout -q -B "case-$RANDOM"
  local path
  for path in "$@"; do
    mkdir -p "$work/$(dirname "$path")"
    printf 'change %s\n' "$RANDOM" >>"$work/$path"
  done
  git -C "$work" add -A
  git -C "$work" commit -qm "$label"
  local head got
  head=$(git -C "$work" rev-parse HEAD)
  got=$(cd "$work" && GITHUB_OUTPUT= EVENT_NAME=$event BASE_SHA=$base HEAD_SHA=$head \
    bash "$classify" | sed 's/^[a-z_]*=//' | paste -sd, -)
  [ "$got" = "$want" ] || fail "$label: expected $want, got $got"
}

expect "evidence and changelog" pull_request true,false,false \
  docs/evidence/2026-01-01-example.md CHANGELOG.md
expect "top-level readme" pull_request true,false,false README.md
expect "compiled-in OpenAPI" pull_request false,true,true docs/openapi.yaml
expect "compiled-in catalog" pull_request false,true,true docs/catalog/resources.json
expect "crate README is packaged" pull_request false,true,true crates/x/README.md
expect "migration" pull_request false,true,true migrations/0004_example.sql
expect "lockfile" pull_request false,true,true Cargo.lock
expect "fuzz target" pull_request false,true,true fuzz/fuzz_targets/x.rs
expect "example workload only" pull_request false,false,false examples/merchant-api/app.mjs
expect "deploy asset only" pull_request false,false,false deploy/monitoring/x402-canary.sh
expect "container recipe" pull_request false,false,true Dockerfile
expect "license text" pull_request false,false,true NOTICE
expect "workflow change runs everything" pull_request false,true,true \
  .github/workflows/ci.yml docs/x.md
expect "docs plus code" pull_request false,true,true docs/x.md crates/y.rs
expect "push to main runs everything" push false,true,true docs/x.md

got=$(cd "$work" && GITHUB_OUTPUT= EVENT_NAME=pull_request BASE_SHA= HEAD_SHA= \
  bash "$classify" | sed 's/^[a-z_]*=//' | paste -sd, -)
[ "$got" = false,true,true ] || fail "missing SHAs must run everything, got $got"
got=$(cd "$work" && GITHUB_OUTPUT= EVENT_NAME=pull_request \
  BASE_SHA=0000000000000000000000000000000000000000 HEAD_SHA=$base \
  bash "$classify" 2>/dev/null | sed 's/^[a-z_]*=//' | paste -sd, -) || true
[ "$got" = false,true,true ] || fail "an unreadable diff must run everything, got $got"

echo "CI change classification checks passed"
