# v0.7.1 security rollout — 2026-12-17

Status: completed. v0.7.1 is published and deployed to all eight enabled
workload processes. The host was rebooted onto its pending kernel in the same
window, and post-reboot validation and monitoring checks passed.

## Source and gates

- Merged [PR #254](https://github.com/fastnear/x402-facilitator/pull/254)
  (`154c861c`): `serde_json` 1.0.157 and `url` 2.5.9 in both lockfiles, the
  guarded RUSTSEC-2026-0620 exception, and `viem` 2.58.14 / `ws` 8.23.1 in the
  example workloads. RUSTSEC-2026-0650 was reachable through `parse_request`;
  a bounded-stack regression test aborts on `serde_json` 1.0.154 and passes on
  1.0.157 (see the changelog).
- Merged [PR #255](https://github.com/fastnear/x402-facilitator/pull/255)
  (`6cc73642`, documentation only).
- [PR CI](https://github.com/fastnear/x402-facilitator/actions/runs/50147302956),
  [PR fuzzing](https://github.com/fastnear/x402-facilitator/actions/runs/50147302953),
  [merged-main CI for `154c861c`](https://github.com/fastnear/x402-facilitator/actions/runs/50151283455)
  and [for `6cc73642`](https://github.com/fastnear/x402-facilitator/actions/runs/50154656948)
  passed, including the production container build.
- Signed annotated tag `v0.7.1` on `6cc736420a6a8b3a9aa2e0c4e12facd578fb7c23`;
  local SSH signature verification passed.
- [Release workflow](https://github.com/fastnear/x402-facilitator/actions/runs/50154952591)
  passed all six jobs.

The tag was first pushed on `154c861c`. The release preflight
[refused it](https://github.com/fastnear/x402-facilitator/actions/runs/50154677427)
because a first checkpoint must be the current default-branch head, and #255 had
already merged. No draft release, checkpoint, or artifact existed. The tag was
deleted and re-signed on the branch head `6cc73642`, which differs from
`154c861c` only by documentation.

## Artifact admission

Published [v0.7.1](https://github.com/fastnear/x402-facilitator/releases/tag/v0.7.1)
has the same nine-asset set as v0.7.0, and every checksum sidecar verified.
The release manifest names source `6cc73642`. Native and OCI SLSA provenance and
CycloneDX SBOM attestations verified against the pinned release workflow,
`refs/tags/v0.7.1`, and the tag commit. The native SBOM lists `serde_json`
1.0.157, `url` 2.5.9, and `curve25519-dalek` 4.1.3. The packaged facilitator
and merchant installers and both example applications are byte-identical to the
signed tag, and `examples-assets.sha256` verified.

- Native archive SHA-256:
  `0432df997d5da6df942b1e3ac305cdfc3a64cb060e63dc42a61f29e7fd1cccac`.
- Immutable image:
  `ghcr.io/fastnear/x402-facilitator@sha256:8e324c4ff7dac96d2c68de73b3e655c9ee1275f606b8bb9aeb974bb80a539d1e`.

## Host and rollback preflight

At 20:51 UTC the three enabled facilitators were active on v0.7.0 with zero
nonterminal settlements and successful migrations 1–3; v0.7.1 adds no
migration. Root disk usage was 26 percent and the host had zero failed units.

| Workload | Previous immutable target |
| --- | --- |
| Three facilitators | `/opt/x402-near-facilitator/releases/v0.7.0` |
| NEAR and Base merchants | `/opt/x402-merchant/releases/v0.7.0` |
| Three demos | `/opt/x402-demo/releases/v0.7.0` |

The backup service completed checkpoint `20261217T205124Z`: four root-owned
mode-0600 dumps, each decoded completely with `pg_restore --file=/dev/null`,
and all four off-host uploads succeeded.

## Promotions

The archive and the signed-tag installer were copied into root-only staging
and matched their independently verified hashes before execution. The
immutable install reported `x402-near-facilitator 0.7.1` and
`x402-near-admin 0.7.1` on the host before any pointer changed. Each
facilitator promotion required zero nonterminal settlements before and after,
loopback readiness, `NRestarts=0` / `ExecMainStatus=0`, the running executable
resolving to the v0.7.1 release, the public deployment verifier, and three
further readiness samples.

The testnet checkpoint, including an authenticated canary `/verify` on
v0.7.1, was reviewed before either mainnet promotion. The merchant installer
passed all 97 checks before publishing its release. NEAR was promoted first,
then Base after the NEAR regression passed. The final dual-origin regression
covered readiness, listing, discovery, schemas, CORS, and all ten unpaid
challenges. The demo source was staged from the verified release, confirmed
byte-identical, installed with locked production dependencies and lifecycle
scripts disabled, and passed 20 runtime tests and import checks under Node.js
22.23.1. The shared pointer then moved atomically. After each one-at-a-time
restart, the demo's unpaid 402 (header and body, including Base's legacy v1
challenge) had to equal its pre-upgrade capture.

| Workload | Process start (UTC) | New immutable target |
| --- | --- | --- |
| NEAR testnet facilitator | 21:20:03 | facilitator `v0.7.1` |
| Base mainnet facilitator | 21:21:49 | facilitator `v0.7.1` |
| NEAR mainnet facilitator | 21:22:30 | facilitator `v0.7.1` |
| NEAR merchant | 21:23:37 | merchant `v0.7.1` |
| Base merchant | 21:23:51 | merchant `v0.7.1` |
| NEAR testnet demo | 21:24:57 | demo `v0.7.1` |
| Base mainnet demo | 21:25:02 | demo `v0.7.1` |
| NEAR mainnet demo | 21:25:07 | demo `v0.7.1` |

## Host changes in the same window

- **NEAR merchant RPC.** The pre-promotion canary found the NEAR merchant not
  ready: the legacy public NEAR endpoint in its host configuration returned
  HTTP 429 to the host for final-block reads. Its `RPC_URL` was changed to the
  keyless FastNEAR endpoint that `deploy/merchant/near.conf.example` already
  specifies, after final-block reads succeeded over IPv4 and IPv6. The prior
  file is kept under `/root/x402-retired-config/`. This explains the merchant's
  `rpc_unavailable` reports from 2026-12-11 18:27 UTC onward, which began
  before the facilitator backup-RPC failure.
- **Monitoring and merchant units from
  [PR #258](https://github.com/fastnear/x402-facilitator/pull/258).** Before
  installation, all seven replaced host files matched their pre-#258
  repository versions byte for byte. The prior copies are kept under
  `/root/x402-retired-config/`. `systemd-analyze verify` passed. A live
  recovery-unit run with no open episode published nothing. The merchant unit
  now reports `StartLimitIntervalUSec=0`, `RestartSteps=10`, and
  `RestartMaxDelayUSec=5min`.
- **Reboot.** Issued 21:26:10 UTC. SSH returned at 21:26:56 on kernel
  `7.0.0-1021-aws` (previously `6.17.0-1019-aws`) with no further reboot
  required. All ten services came back active with zero restarts and zero
  nonterminal settlements.

## Final validation

After the reboot, every facilitator executable and Node working directory
resolved to its v0.7.1 release, and the host had zero failed units. All five
public readiness endpoints reported every check ready. All three demos again
returned challenges identical to their pre-upgrade captures. The naturally
scheduled canary completed at 21:27:40 UTC with `Result=success`, and its new
recovery hook ran without publishing. All 27 scoped CloudWatch alarms were
`OK`.

Validation used public, unpaid requests and the existing canary credentials. It
created no payment signature, API credential, or funded broadcast. Database
schema, facilitator configuration, policies, budgets, keys, and DNS were
unchanged. Prior immutable targets remain available for rollback.

## Residual

- The Base merchant's keyed RPC URL is still in its configuration file.
  `RPC_URL_FILE` support (#258) ships in the next merchant release, after which
  the URL moves into a `LoadCredential` drop-in.
- The coordinated `@x402/*` 2.34.0 update
  ([PR #256](https://github.com/fastnear/x402-facilitator/pull/256)) is not
  part of this release.
