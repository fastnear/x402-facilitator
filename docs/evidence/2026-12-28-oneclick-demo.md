# Base to NEAR dry delivery check, 2026-12-28

The [initial rehearsal](2026-12-28-v080-rollout.md#rehearsal) found that the
direct demo price was below the bridge minimum. We checked the route again
with the public NEAR demo recipient `count.mike.near`, canonical Circle USDC
on both chains, `EXACT_OUTPUT`, 100 basis points of slippage tolerance and
`dry: true`. All amounts below are six-decimal atomic units.

| UTC | Requested NEAR output | HTTP | 1Click result |
| --- | ---: | ---: | --- |
| 21:55:35 | 500,000 | 201 | Estimated Base input of 505,206. Both output fields were 500,000. |
| 21:55:56 | 1,000 | 400 | Amount too low for the bridge. Suggested minimum of 149,983. |

The v0.8.0 verifier accepted the [signed dry response](../../crates/x402-near-facilitator/src/near_intents/fixtures/oneclick.json)
and rejected a changed amount. The [repeatable demo](../runbook.md#near-intents-delivery)
also returned HTTP 201 for 500,000 units. Recheck before each drill because
the bridge minimum and input estimate can change.

The primary and archival NEAR readers both reported a positive USDC
`storage_balance_of` for `count.mike.near` at final block 231,128,024.
This checks the recipient's token registration separately from the estimate.

The public Base facilitator advertised only direct settlement. Unpaid
`POST /work` requests to Base, NEAR mainnet and NEAR testnet returned
HTTP 402 with their original 1,000-unit price. The delivery demo called the
public 1Click quote endpoint directly. No partner key, deposit address,
operation token, signed payment or transfer was involved.

At 22:00 UTC the inactive activation checklist was updated to use a
500,000-unit output for the dry demo. All three staged checksums passed.
The configuration fragment and credential template stayed unchanged.
No service was restarted or enabled.
