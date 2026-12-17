# EarnFi verify-first access — 2026-11-13

Local operator evidence for the approved access step in
[#224](https://github.com/fastnear/x402-facilitator/issues/224).
The operator explicitly approved one zero-sponsorship production client and
posting its age-encrypted credential with the reviewed onboarding reply.
This record does not establish a completed payment integration.

## Enabled policy

| Field | Verified value |
| --- | --- |
| Owner | EarnFi / GitHub `earnfidotfun`, incident contact through #224 |
| Resource server | One production instance at `https://app.earnfi.fun` |
| Facilitator | `https://x402.mikedotexe.com` |
| Wire / scheme | Canonical x402 v2 / `exact`, classic NEP-366 authorization |
| Network | `near:mainnet` |
| Asset | `17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1` |
| Exact recipient | `earnfidotfun.near` |
| Verification rate | 60 requests/minute |
| Settlement route rate | 10 requests/minute |
| Daily sponsorship | `0` yoctoNEAR |
| Review | November 20, 2026; manual review, not automatic expiry |

At 20:59:14 UTC the dedicated client was active with one active key and one
exact payee row. At 21:01:31 UTC, the final database query confirmed exactly
one active EarnFi client, the same rates and zero budget, and zero settlement
records for that client. An allowed new settlement cannot reach broadcast
with this zero sponsorship budget. The applicant's expected USDC charge range
is not a separate database-enforced amount cap.

## Validation and delivery

- Before issuance, the database contained no EarnFi client or matching
  recipient policy. The issue scope and sole published SSH key were rechecked.
- Two finalized mainnet RPC reads confirmed the recipient account and canonical
  USDC storage registration. Public same-origin documentation names the
  recipient; these observations do not prove possession of its private key.
- An authenticated malformed `{}` request to `/verify` returned HTTP 400.
  This proves credential acceptance only, not successful verification of a
  valid signed payment. `/readyz` remained HTTP 200.
- The raw generated credential stayed in process memory. It was never printed
  to a tool, written to a plaintext file, or posted publicly. age encrypted it
  to the requesting account's published SSH key, fingerprint
  `SHA256:FSoIBeHeSpVe1NHTF0+cNoMOe1P1PSk0l8Sw5EifJlM`.
- The [onboarding reply](https://github.com/fastnear/x402-facilitator/issues/224#issuecomment-6864798758)
  and separate [encrypted delivery comment](https://github.com/fastnear/x402-facilitator/issues/224#issuecomment-6864801620)
  were posted and fetched back. Both bodies exactly matched their prepared
  content. No plaintext credential was present. The ciphertext SHA-256 is
  `586e070d44266f0480e39990650f5fb913221cb61e77a128af4492269a856f69`.
- Owner, contact, approval, client UUID, exact policy, manual review date and
  delivery actions were recorded in the root-only private client registry;
  that registry contains no raw key. Receipt is pending. Remove the ciphertext
  comment once the requester confirms receipt.

An initial provisioning attempt failed at its final evidence query because the
operator wrapper used `client_id` instead of `api_client_id` for settlements.
The wrapper revoked that undelivered client and key automatically. After the
query was corrected, its zero active keys and zero settlements were checked
before creating the replacement. The aborted row remains revoked in the audit
history; its ciphertext was discarded and was never posted.

Temporary SSH ingress was limited to the operator workstation's `/32` and
removed after administration. The final security-group query confirmed only
the original SSH rule remained. No service deployment, signer change, funded
transaction or positive sponsorship change occurred.

## Remaining integration gates

At 21:02:00 UTC, the documented NEAR-alias unsigned GET still returned HTTP 503
with `payment_network_unavailable` and no `PAYMENT-REQUIRED` header. EarnFi must
receive the credential and configure its rail, then return a canonical
NEAR-only unpaid 402 for the documented request. Review its exact resource,
atomic amount, timeout and extra fields, run the offline offer preflight, and
perform private read-only verification. Signed payment authorizations must
remain private. Durable delivery/idempotency and any positive sponsorship or
funded broadcast remain separate approval gates. The issue stays open.
