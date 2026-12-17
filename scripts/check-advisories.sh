#!/bin/sh
# Dependency-policy and RustSec advisory gate, shared by scripts/check.sh (every
# CI run) and the release workflow, which re-runs it against the advisory
# database current at release time. With X402_REQUIRE_ADVISORY_TOOLS=1 a
# missing cargo-deny or cargo-audit fails instead of printing a note.
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo_root"

if command -v cargo-deny >/dev/null 2>&1; then
  # RustSec is checked by cargo-audit below. Keeping the advisory scan out of
  # cargo-deny also avoids making this gate depend on cargo-deny's support for
  # the newest CVSS document version.
  cargo deny check bans licenses sources
else
  [ "${X402_REQUIRE_ADVISORY_TOOLS:-0}" != 1 ] || {
    echo "error: cargo-deny is required" >&2
    exit 1
  }
  echo "note: cargo-deny is not installed; CI must run this gate" >&2
fi

if command -v cargo-audit >/dev/null 2>&1; then
  # sqlx's facade declares every optional database driver, so Cargo.lock
  # contains the inactive sqlx-mysql -> rsa edge. Refuse the exception if rsa
  # ever becomes reachable by a production workspace target.
  if cargo tree --workspace --edges normal,build -i rsa 2>/dev/null | grep -q .; then
    echo "error: rsa became reachable; remove the RUSTSEC-2023-0071 exception" >&2
    exit 1
  fi
  # rust_decimal still lists optional rkyv 0.7 metadata in Cargo.lock. Keep the
  # RustSec exception only while rkyv is absent from normal/build edges in both
  # the production workspace and the fuzz workspace.
  if cargo tree --workspace --edges normal,build --target all -i rkyv 2>/dev/null | grep -q '^rkyv v'; then
    echo "error: rkyv became reachable; remove the RUSTSEC-2026-0235 exception" >&2
    exit 1
  fi
  if cargo tree --manifest-path fuzz/Cargo.toml --edges normal,build --target all -i rkyv 2>/dev/null | grep -q '^rkyv v'; then
    echo "error: fuzz rkyv became reachable; remove the RUSTSEC-2026-0235 exception" >&2
    exit 1
  fi
  # sqlx's inactive optional SQLite driver also contributes lockfile metadata.
  # This service uses PostgreSQL only. Refuse the SQLite advisory exception if
  # either workspace ever starts building that driver on any target.
  sqlite_tree=$(cargo tree --workspace --edges normal,build --target all -i libsqlite3-sys 2>/dev/null)
  if printf '%s\n' "$sqlite_tree" | grep -q '^libsqlite3-sys v'; then
    echo "error: SQLite became reachable; remove the RUSTSEC-2026-0459 exception" >&2
    exit 1
  fi
  sqlite_tree=$(cargo tree --manifest-path fuzz/Cargo.toml --edges normal,build --target all -i libsqlite3-sys 2>/dev/null)
  if printf '%s\n' "$sqlite_tree" | grep -q '^libsqlite3-sys v'; then
    echo "error: fuzz SQLite became reachable; remove the RUSTSEC-2026-0459 exception" >&2
    exit 1
  fi
  # curve25519-dalek 4.x (required by ed25519-dalek 2.x through near-crypto)
  # selects its AVX-512 backend (RUSTSEC-2026-0620) only when compiled by a
  # nightly rustc; the fix exists only in 5.1. Production builds use the
  # pinned stable toolchain, so keep the exception only while that toolchain
  # is stable, the production lockfile stays on 4.x, and no build opts into
  # AVX-512. The fuzz workspace is built with nightly, but it is a
  # development-only harness that never ships or handles real key material.
  if grep -Eq '^channel *= *"nightly' rust-toolchain.toml \
    || grep -Eq '^FROM rust:nightly' Dockerfile; then
    echo "error: a production toolchain is nightly; remove the RUSTSEC-2026-0620 exception" >&2
    exit 1
  fi
  if awk '/^name = "curve25519-dalek"$/ { getline; print }' Cargo.lock | grep -qv '^version = "4\.'; then
    echo "error: curve25519-dalek left the 4.x line; reassess the RUSTSEC-2026-0620 exception" >&2
    exit 1
  fi
  if printf '%s %s\n' "${RUSTFLAGS:-}" "${CARGO_ENCODED_RUSTFLAGS:-}" | grep -Eq 'curve25519_dalek_backend|avx512|target-cpu=native' \
    || grep -Eqs 'curve25519_dalek_backend|avx512|target-cpu=native' .cargo/config.toml Dockerfile .github/workflows/release.yml; then
    echo "error: a build opts into AVX-512; remove the RUSTSEC-2026-0620 exception" >&2
    exit 1
  fi
  cargo audit --ignore RUSTSEC-2023-0071 --ignore RUSTSEC-2026-0235 --ignore RUSTSEC-2026-0459 --ignore RUSTSEC-2026-0620
  cargo audit --file fuzz/Cargo.lock --ignore RUSTSEC-2023-0071 --ignore RUSTSEC-2026-0235 --ignore RUSTSEC-2026-0459 --ignore RUSTSEC-2026-0620
else
  [ "${X402_REQUIRE_ADVISORY_TOOLS:-0}" != 1 ] || {
    echo "error: cargo-audit is required" >&2
    exit 1
  }
  echo "note: cargo-audit is not installed; CI must run this gate" >&2
fi
