# Svalin testnet settlement — 2026-10-28 UTC

The Svalin operator reported a successful testnet payment in the private
access discussion for [#190](https://github.com/fastnear/x402-facilitator/issues/190).
On 2026-10-28, a read-only check of the facilitator journal and public NEAR
testnet RPC corroborated the result:

- Transaction: `7USoPGh4w221dS8FMoSvK78VHJz6Nn7tTBUDZouZkQ5y`.
- The transaction was final, and the unique inner receipt at the canonical
  testnet USDC contract completed with `SuccessValue`.
- The token transfer event names `svalin-agent.testnet` and 4,000 atomic USDC
  units (0.004 USDC). The journal recorded `succeeded` and HTTP 200.
- The journal finalized the settlement at 2026-10-28 05:14:32 UTC. Its recorded
  sponsorship cost was 0.0003346263951676 testnet NEAR.

This verifies one testnet settlement; it does not establish mainnet readiness
or durable recovery of a paid response after interruption. The operator did
not submit a transaction as part of this verification.
