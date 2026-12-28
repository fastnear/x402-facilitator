#!/bin/sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo_root"

python3 scripts/check-vendored-alloy.py
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps --locked
# The fuzz workspace is excluded from the root workspace but pins the same
# local provider crates. Resolve it here so a lockstep version bump cannot
# wait for the separate fuzz workflow to reveal a stale exact dependency.
cargo metadata --manifest-path fuzz/Cargo.toml --locked --format-version 1 >/dev/null
cargo package --locked --allow-dirty -p x402-chain-near
cargo package --locked --allow-dirty -p x402-chain-eip155-provider
python3 -m json.tool docs/catalog/resources.json >/dev/null

sh scripts/check-advisories.sh

python3 -m json.tool deploy/config/mainnet.json.example >/dev/null
python3 -m json.tool deploy/config/testnet.json.example >/dev/null
python3 -m json.tool deploy/config/base-sepolia.json.example >/dev/null
python3 -m json.tool deploy/config/base.json.example >/dev/null
python3 -m json.tool deploy/config/base-near-intents.json.example >/dev/null
python3 -B scripts/test_release_guard.py
bash scripts/test-monitoring.sh
bash scripts/test-ci-classify.sh
bash scripts/test-ci-release-prep.sh
bash -n deploy/rollout.sh
python3 scripts/check-docs.py

git diff --check
