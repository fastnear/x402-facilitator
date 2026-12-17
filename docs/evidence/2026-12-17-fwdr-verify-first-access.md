# fwdr.link verify-first access — 2026-12-17

Operator evidence for the approved access step in
[#236](https://github.com/fastnear/x402-facilitator/issues/236).
The operator approved two zero-sponsorship production clients, one per
requested environment, and posting their age-encrypted credentials with the
reviewed onboarding reply. This record does not establish a completed payment
integration.

## Enabled policy

| Field | Verified value (both clients) |
| --- | --- |
| Owner | fwdr.link / Bonzer Boys Studio, GitHub `bonzerboysstudio`; incident contact through #236 |
| Resource servers | Production `https://fwdr.link`; staging `https://fwdr-staging.up.railway.app` (one credential each) |
| Facilitator | `https://x402.mikedotexe.com` |
| Wire / scheme | Canonical x402 v2 / `exact`, classic NEP-366 authorization |
| Network | `near:mainnet` |
| Asset | `17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1` |
| Exact recipient | `fwdrlink.near` |
| Verification rate | 60 requests/minute (equal to the instance ceiling) |
| Settlement route rate | 10 requests/minute |
| Daily sponsorship | `0` yoctoNEAR |
| Review | January 16, 2027; manual review, not automatic expiry |

The final database read-back at 22:01 UTC showed both clients active, each
with exactly one active key, the single exact payee row above, the rates and
zero budget above, and zero settlement records. A new valid settlement cannot
reach broadcast with a zero sponsorship budget. The requested fixed price of
10,000 atomic USDC is not a separate database-enforced amount cap.

## Validation and delivery

- Before issuance, a read-only check found that no client named for this
  requester existed. A finalized mainnet RPC read confirmed the
  `fwdrlink.near` account and its canonical-USDC storage registration. These
  observations do not prove possession of its private key.
- The unsigned `GET /v1/pay/links` challenge, which the public documentation
  says never takes a payment, returned HTTP 402 with a canonical x402 v2
  `exact` offer. It was Base-only, as expected before the NEAR rail has a
  credential.
- The requester's GitHub account publishes one ssh-ed25519 key,
  `SHA256:myKsyP6dK+bGKKNSl2kTS3JpqrV6rx3XNFc+QOfhjLQ`. The fingerprint matched
  the operator-reviewed preview immediately before issuance.
- Each new key passed an authenticated malformed `{}` `/verify` probe with
  HTTP 400. This proves credential acceptance only, not verification of a
  valid signed payment. The mainnet `/readyz` stayed HTTP 200.
- Raw keys stayed in root-only tmpfs. They were never printed, never passed as
  arguments, and never written outside tmpfs, and were destroyed after
  encryption. Output was scanned for the API-key pattern with zero matches.
  Host ciphertext copies were removed after retrieval.
- The [onboarding reply](https://github.com/fastnear/x402-facilitator/issues/236#issuecomment-7822524426)
  and the separate [encrypted delivery comment](https://github.com/fastnear/x402-facilitator/issues/236#issuecomment-7822524850)
  were posted and fetched back. Both bodies matched their prepared content
  exactly. Ciphertext SHA-256: production
  `6417b20e239e640140baa3f8ff559eb961825d5babb12ba0829748b43d7ab2d6`, staging
  `b1a4163c7649a3aa18c287cc4be67cd6f9d27909aa21bc9d769c58b3610d7e33`.
- Owner, contact, approval, client UUIDs, exact policy, review date, and
  delivery actions are recorded in the root-only private client registry,
  which contains no raw key. Receipt is pending. Remove the ciphertext comment
  once the requester confirms receipt.

No service deployment, signer change, funded transaction, or positive
sponsorship change occurred.

## Remaining integration gates

fwdr.link must receive the credentials and add a canonical `near:mainnet`
`exact` offer (amount `10000`, `payTo` `fwdrlink.near`) to its 402. That offer
then goes through the offline offer preflight, followed by a private `/verify`
with a real signed authorization from each environment. Signed payment
authorizations must stay private. Durable delivery and idempotency evidence,
any positive sponsorship, and any funded broadcast remain separate approval
gates. The issue stays open.
