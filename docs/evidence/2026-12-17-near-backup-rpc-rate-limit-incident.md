# NEAR backup RPC rate-limit incident — 2026-12-11 to 2026-12-17

Status: resolved 2026-12-17 19:42 UTC. Both NEAR facilitator instances and the
NEAR merchant are ready; the next canary run passed all twelve probes.

The operator investigated after receiving repeated
`x402-near unit failure: x402-canary.service` notifications. Collection used
AWS account `341982967115` (CloudWatch alarms and metrics, Route 53 health
checks, EC2 status), sanitized host logs, credential-safe read-only RPC
probes, and the settlement journals through the observer role. The SSH
ingress rule was moved to the workstation's current address to reach the host.
No RPC URL, credential, provider response body, balance, or account
identifier is recorded here.

## Finding

Both NEAR instances (`near:mainnet`, `near:testnet`) failed readiness from
2026-12-11 22:23 UTC because the **backup** reader could not complete its
`status` read (`dependency_error=rpc_request`); the primary reader stayed
healthy throughout. Readiness requires both independent readers, so the
instances failed closed as designed. Base was unaffected.

The backup endpoints were the documented keyless FastNEAR archival hosts.
From the host, the same request returned HTTP 429 (rate limited) over IPv6 and
HTTP 200 over IPv4; from an unrelated network it returned 200. The provider
was therefore throttling unauthenticated traffic from the host's IPv6 egress,
plausibly aggregated across the shared cloud address range. The same
provider's authenticated URL (the credential the primary already uses) returned
200 over IPv6 on both networks. A deliberately invalid credential was rejected
with HTTP 403, so the configured credential is valid and was not revoked.

The NEAR merchant was collateral damage. Its startup requires the facilitator
to report `ready: true`. A routine unattended upgrade on 2026-12-13 06:45 UTC
restarted host services; the merchant then failed its dependency check five
times, reached systemd's start limit, and stayed down until manually started.
Earlier, from 2026-12-11 18:27 UTC, its own legacy public NEAR RPC had already
reported `rpc_unavailable`; that endpoint answered (slowly) when retested on
2026-12-17.

## Detection

| Signal | Behavior |
| --- | --- |
| `x402-{mainnet,testnet}-readyz-unhealthy` | Entered ALARM 2026-12-11 22:27 UTC; one notification each |
| `x402-{mainnet,testnet}-readyz-flapping` | Entered ALARM 2026-12-11 22:32 UTC; one notification each |
| `x402-merchant-mainnet-api-canary-failing` | Entered ALARM 2026-12-11 18:33 UTC |
| `x402-canary.service` `OnFailure=` | One notification **per failed run** (every five minutes) |
| `VerifyCanaryOk{mainnet,testnet}` | Stayed 1: the NEAR fixture is rejected before any RPC read |

The per-run unit-failure notifications buried the one-time readiness alarms.
The NEAR verify canary cannot observe RPC readiness by construction.

## Impact

From 2026-12-10 00:00 to 2026-12-17 19:47 UTC the facilitator access logs
contain 18 `POST /settle` requests: 17 unauthenticated (401) and one
authenticated Base settlement that succeeded. No authenticated NEAR
settlement was attempted during the outage, so no paying NEAR client was
refused. All 71,918 facilitator 5xx responses in the current log were
`GET /readyz`. Neither NEAR settlement journal holds a nonterminal row.

## Timeline (UTC)

| Time | Event |
| --- | --- |
| 2026-12-11 18:27 | NEAR merchant RPC dependency reports `rpc_unavailable`; merchant canary starts failing |
| 2026-12-11 18:33 | Merchant canary alarm enters ALARM; per-run unit-failure emails begin |
| 2026-12-11 22:23 | Testnet backup reader begins failing with `rpc_request`; mainnet follows |
| 2026-12-11 22:27 | Mainnet and testnet `/readyz` alarms enter ALARM |
| 2026-12-13 06:45 | Unattended upgrade restarts services; NEAR merchant reaches the start limit |
| 2026-12-17 19:3x | Investigation; 429-over-IPv6 cause isolated |
| 2026-12-17 19:41:23 | Mainnet restarted with authenticated backup; `ready: true` |
| 2026-12-17 19:42:43 | Testnet restarted with authenticated backup; `ready: true` |
| 2026-12-17 19:42:56 | NEAR merchant started; `ready: true` |
| 2026-12-17 19:43 | Manual canary run: 12/12 probes healthy, unit `success` |

## Remediation

For each NEAR instance:

1. Created `/etc/x402-near-facilitator/credentials/<instance>/backup-rpc-url`
   (root, 0600, one line) on the host by replacing the primary credential's
   host with the provider's archival host. The value never left the host.
2. Enabled the two backup lines already present (commented) in
   `/etc/systemd/system/x402-near-facilitator@<instance>.service.d/rpc-credentials.conf`,
   as shipped in `deploy/systemd/x402-rpc-credentials.conf.example`. The prior
   drop-in is preserved under `/root/x402-retired-config/`.
3. `systemctl daemon-reload`, restarted the instance, confirmed both
   `*_RPC_URL_FILE` variables and `ready: true`.

Then `systemctl reset-failed` and start for `x402-merchant-api@near`.

The effective primary and backup remain different hosts, as validated at
startup, but now share one provider credential. Readiness already requires
both readers, so this does not reduce availability. Reconciliation evidence
still comes from two independent node fleets.

## Verification

- `/readyz` `ready: true` for mainnet, testnet, base, and both merchants;
  Route 53 checks 16/16 healthy for all six targets.
- Zero readiness dependency failures on mainnet after the restart; zero 5xx on
  any facilitator or merchant virtual host after 19:43 UTC.
- Canary run at 19:43 UTC: all `VerifyCanaryOk`, `DemoWorkOk`,
  `FacilitatorDiscoveryOk`, and `MerchantApiOk` values 1.

## Follow-up

- Notify on canary state change rather than on every failed run.
- Let the merchant start and report not-ready instead of exiting while a
  dependency is down, or otherwise avoid the permanent start-limit state.
- Move the NEAR merchant off the legacy public NEAR RPC.
- Add an RPC-exercising NEAR readiness signal to the canary, or alarm
  directly on the facilitator readiness gate.
- Documentation now recommends an authenticated backup for production NEAR
  instances (`docs/configuration.md`, `docs/runbook.md`).
