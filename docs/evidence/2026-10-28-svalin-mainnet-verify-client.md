# Svalin mainnet verify-first client — 2026-10-28

At the operator's direction, a separate mainnet client was created for
Svalin's [access request](https://github.com/fastnear/x402-facilitator/issues/190).
The client is active with `near:mainnet`, canonical Circle USDC, and exact
payee `svalin-agent.near`. Its limits are 60 verify and 10 settle requests
per minute, with a zero daily sponsorship budget for read-only onboarding.
The live policy was read back and the facilitator was ready. An authenticated
malformed `/verify` returned HTTP 400; this establishes authentication, not
a successful payment verification.

At the read-only check, `svalin-agent.near` had not yet registered storage
with the mainnet USDC contract. Credential delivery to the requester is
pending; no signed payment or funded transaction was submitted. Mainnet
settlement requires a separate review, including the documented durable
delivery-recovery gate, before a positive budget is enabled.
