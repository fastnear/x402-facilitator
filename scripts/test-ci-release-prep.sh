#!/bin/bash
# Adversarial tests for scripts/ci-release-prep.py: only a pure lockstep
# version bump may skip the full pull-request gate.
set -euo pipefail
repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
detect="$repo_root/scripts/ci-release-prep.py"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "release-prep test failed: $*" >&2; exit 1; }
cd "$work"
git init -q && git config user.email ci@example.invalid && git config user.name ci && git config commit.gpgsign false
mkdir -p crates/x402-near-facilitator fuzz
cat >Cargo.toml <<'T'
[workspace]
members = ["crates/*"]

[workspace.package]
version = "1.2.3"
edition = "2024"

[workspace.dependencies]
serde = "1.2.3"
T
cat >crates/x402-near-facilitator/Cargo.toml <<'T'
[package]
name = "x402-near-facilitator"
version.workspace = true

[dependencies]
x402-chain-near = { version = "=1.2.3", path = "../x402-chain-near" }
features-crate = { version = "0.4", features = ["a"] }
T
cat >Cargo.lock <<'T'
version = 4

[[package]]
name = "serde"
version = "1.2.3"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "x402-chain-near"
version = "1.2.3"
dependencies = [
 "serde",
]

[[package]]
name = "x402-near-facilitator"
version = "1.2.3"
T
printf '# Changelog\n' >CHANGELOG.md
printf 'fn main() {}\n' >crates/x402-near-facilitator/lib.rs
git add -A && git commit -qm base
base=$(git rev-parse HEAD)

# expect <label> <true|false> <shell edits...>
expect() {
  local label=$1 want=$2; shift 2
  git checkout -q "$base" && git checkout -q -B "case-$RANDOM"
  eval "$@"
  git add -A && git commit -qm "$label" --allow-empty
  local got; got=$(python3 -B "$detect" "$base" HEAD)
  [ "$got" = "$want" ] || fail "$label: expected $want, got $got"
}
bump='sed -i.bak "s/^version = \"1.2.3\"$/version = \"1.2.4\"/" Cargo.toml && sed -i.bak "s/=1.2.3/=1.2.4/" crates/x402-near-facilitator/Cargo.toml && python3 - <<P
p="Cargo.lock"; s=open(p).read()
for n in ("x402-chain-near","x402-near-facilitator"):
    s=s.replace(f"name = \"{n}\"\nversion = \"1.2.3\"", f"name = \"{n}\"\nversion = \"1.2.4\"")
open(p,"w").write(s)
P
rm -f Cargo.toml.bak crates/x402-near-facilitator/Cargo.toml.bak'

expect "pure lockstep bump with changelog" true "$bump; printf '## 1.2.4\n' >>CHANGELOG.md"
expect "pure lockstep bump" true "$bump"
expect "bump plus external crate at the same version" false "$bump; sed -i.bak '/name = \"serde\"/{n;s/1.2.3/1.2.4/;}' Cargo.lock; rm -f Cargo.lock.bak"
expect "bump plus workspace dependency requirement" false "$bump; sed -i.bak 's/^serde = \"1.2.3\"/serde = \"1.2.4\"/' Cargo.toml; rm -f Cargo.toml.bak"
expect "bump plus feature change" false "$bump; sed -i.bak 's/features = \[\"a\"\]/features = [\"a\", \"b\"]/' crates/x402-near-facilitator/Cargo.toml; rm -f crates/x402-near-facilitator/Cargo.toml.bak"
expect "bump plus workspace crate dependency edit" false "$bump; sed -i.bak 's/^ \"serde\",$/ \"serde\",\n \"extra\",/' Cargo.lock; rm -f Cargo.lock.bak"
expect "bump plus source change" false "$bump; printf 'fn other() {}\n' >>crates/x402-near-facilitator/lib.rs"
expect "changelog only" false "printf 'x\n' >>CHANGELOG.md"
expect "version unchanged manifest edit" false "sed -i.bak 's/edition = \"2024\"/edition = \"2021\"/' Cargo.toml; rm -f Cargo.toml.bak"
got=$(python3 -B "$detect" 0000000000000000000000000000000000000000 HEAD)
[ "$got" = false ] || fail "unknown base must be false, got $got"
echo "CI release-preparation checks passed"
