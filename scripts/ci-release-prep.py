#!/usr/bin/env python3
"""Decide whether a pull request is nothing but a lockstep version bump.

Prints "true" only when every changed file is a version manifest, a lockfile,
or CHANGELOG.md, and the manifests and lockfiles differ from the merge base
solely by replacing the old workspace version with the new one:

* manifests: only `version = "X"` lines and exact `version = "=X"` pins;
* lockfiles: only the `version` line of this workspace's own path crates
  (no `source`), with every other package byte-identical.

Anything else, including any parse or git problem, prints "false", so CI falls
back to the full gate. A version bump still runs the full gate on the push to
main, and the release requires that evidence.
"""

from __future__ import annotations

import re
import subprocess
import sys

MANIFESTS = {
    "Cargo.toml",
    "crates/x402-chain-eip155-provider/Cargo.toml",
    "crates/x402-chain-near/Cargo.toml",
    "crates/x402-near-facilitator/Cargo.toml",
    "fuzz/Cargo.toml",
}
LOCKFILES = {"Cargo.lock", "fuzz/Cargo.lock"}
ALLOWED = MANIFESTS | LOCKFILES | {"CHANGELOG.md"}
WORKSPACE_CRATES = {
    "x402-chain-eip155-provider",
    "x402-chain-near",
    "x402-near-facilitator",
}
VERSION = r"[0-9]+\.[0-9]+\.[0-9]+"


def git(*args: str) -> str:
    return subprocess.run(
        ["git", *args], check=True, capture_output=True, text=True
    ).stdout


def show(revision: str, path: str) -> str:
    return git("show", f"{revision}:{path}")


def workspace_version(manifest: str) -> str:
    match = re.search(
        rf'(?ms)^\[workspace\.package\]\n(?:(?!^\[).*\n)*?^version = "({VERSION})"$',
        manifest,
    )
    if not match:
        raise ValueError("no workspace version")
    return match.group(1)


def manifest_is_version_bump(base: str, head: str, old: str, new: str) -> bool:
    base_lines, head_lines = base.split("\n"), head.split("\n")
    if len(base_lines) != len(head_lines):
        return False
    for before, after in zip(base_lines, head_lines):
        if before == after:
            continue
        if before.replace(f'"{old}"', f'"{new}"').replace(
            f'"={old}"', f'"={new}"'
        ) != after:
            return False
        if not (
            re.fullmatch(rf'version = "{VERSION}"', after)
            or re.search(rf'version = "={VERSION}"', after)
        ):
            return False
    return True


def lock_packages(lockfile: str) -> list[str]:
    return lockfile.split("\n[[package]]\n")


def lockfile_is_version_bump(base: str, head: str, old: str, new: str) -> bool:
    base_blocks, head_blocks = lock_packages(base), lock_packages(head)
    if len(base_blocks) != len(head_blocks):
        return False
    for before, after in zip(base_blocks, head_blocks):
        if before == after:
            continue
        name = re.search(r'(?m)^name = "([^"]+)"$', before)
        if (
            not name
            or name.group(1) not in WORKSPACE_CRATES
            or re.search(r"(?m)^source = ", before)
            or before.replace(f'version = "{old}"', f'version = "{new}"', 1) != after
        ):
            return False
    return True


def is_release_prep(base_revision: str, head_revision: str) -> bool:
    merge_base = git("merge-base", base_revision, head_revision).strip()
    files = [
        line
        for line in git("diff", "--name-only", f"{merge_base}...{head_revision}").splitlines()
        if line
    ]
    if not files or any(path not in ALLOWED for path in files):
        return False
    if "Cargo.toml" not in files:
        return False
    old = workspace_version(show(merge_base, "Cargo.toml"))
    new = workspace_version(show(head_revision, "Cargo.toml"))
    if old == new:
        return False
    for path in files:
        if path == "CHANGELOG.md":
            continue
        before, after = show(merge_base, path), show(head_revision, path)
        check = lockfile_is_version_bump if path in LOCKFILES else manifest_is_version_bump
        if not check(before, after, old, new):
            return False
    return True


def main() -> int:
    if len(sys.argv) != 3:
        print("usage: ci-release-prep.py <base-sha> <head-sha>", file=sys.stderr)
        return 2
    try:
        result = is_release_prep(sys.argv[1], sys.argv[2])
    except (subprocess.CalledProcessError, ValueError, OSError):
        result = False
    print("true" if result else "false")
    return 0


if __name__ == "__main__":
    sys.exit(main())
