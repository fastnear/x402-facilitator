# Svalin testnet sponsorship budget — 2026-10-27

On 2026-10-27, at the operator's direction, the existing Svalin client for
[#190](https://github.com/fastnear/x402-facilitator/issues/190) was changed
from zero to a daily sponsorship cap of 0.3 testnet NEAR
(`300000000000000000000000` yoctoNEAR). The cap applies per UTC day and
covers facilitator gas, not the payer's USDC.

Later the same day, at the operator's direction, the cap was raised to 0.6
testnet NEAR (`600000000000000000000000` yoctoNEAR) per UTC day. The live
client row was read back and `/readyz` again returned HTTP 200.

The client remained active with `near:testnet`, canonical testnet USDC,
payee `svalin-agent.testnet`, and limits of 120 verify and 10 settle requests
per minute. The live database row was read back after the change and the
testnet facilitator's `/readyz` returned HTTP 200. No settlement was submitted
as part of this change.

The requester reported a successful private `/verify` on 2026-10-26. The
available key-use timestamp establishes authentication, not a valid verify
result. Durable paid-response recovery was not established from the public
integration source; the operator explicitly chose to enable this limited
testnet budget with that uncertainty. Review the cap after the hackathon on
2026-11-15; it does not expire automatically.
