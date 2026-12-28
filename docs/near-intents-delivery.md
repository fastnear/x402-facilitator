# NEAR Intents delivery (`near-intents`): implementation record

Living record of the `near-intents` asset delivery method in this repository:
what upstream merged, what this facilitator implements, where it deliberately
stops, and what must be true before an operator enables it.

**Status on 2026-12-28.** The [v0.8.0 reference rollout](evidence/2026-12-28-v080-rollout.md)
installed the implementation and schema with delivery disabled. The public
Base instance does not advertise the method. No live quote or funded drill
has been run.

This method is distinct from the proposed `intents-verifier` transfer method
tracked in [near-intents-adoption-gates.md](near-intents-adoption-gates.md),
which is still unmerged upstream and unimplemented here.

## What upstream merged

Pinned upstream revision: `x402-foundation/x402` `main` at
`06279b235a501893a82f545719de3f7ff8a5498a` (2026-12-28).

| Upstream change | Merged | What it defines |
| --- | --- | --- |
| [#3145](https://github.com/x402-foundation/x402/pull/3145) | 2026-09-02 | `scheme_exact.md` v1.2: asset transfer methods are facilitator-submitted or client-submitted; a client-submitted method uses the `upfront` payment flow |
| [#4545](https://github.com/x402-foundation/x402/pull/4545) | 2026-12-16 | `scheme_exact_transaction_proof.md` and its EVM binding: the client broadcasts its own transfer and presents the transaction |
| [#3370](https://github.com/x402-foundation/x402/pull/3370) | 2026-12-16 | `scheme_exact_nearintents.md`: the `near-intents` asset delivery method, contributed by the NEAR Intents team |

In one sentence: the payer pays an asset on an origin network to a single-use
deposit address, NEAR Intents (through its 1Click API) swaps it, and the
merchant receives an exact amount of another asset on a destination network.
The facilitator quotes, proves the deposit, proves the delivery, and makes the
deposit address single-use. It never holds funds and broadcasts nothing.

## What this facilitator serves

| Aspect | Value |
| --- | --- |
| Origin | The Base mainnet instance (`eip155:8453`) and its canonical Circle USDC |
| Destination | Canonical Circle USDC on `near:mainnet` |
| Transfer method | `transaction-proof`, `instrument` binding mode only |
| Payment flow | `upfront` |
| Wire dialect | x402 v2 only |
| Default | Off. Enabled by a `near_intents` configuration block plus two credentials |
| Facilitator fee | None. No `appFees` are ever sent to 1Click |

The engine is `crates/x402-near-facilitator/src/near_intents/`. It has no
Axum or SQL in it: it reaches the durable store through the `Ledger` trait and
the origin network through the `OriginReader` trait, which `PgStore` and
`ChainProvider` implement. The ERC-20 `Transfer` log evidence lives in
`crates/x402-chain-eip155-provider/src/transfer_proof.rs`.

### The two `/settle` rounds

A resource server sends both payloads of the method to `POST /settle`, each
time with its own unquoted entry as `paymentRequirements`.

1. **Quote.** Payload `{"type": "quote", "refundTo": …, "slippageTolerance"?: …}`.
   After structure, readiness, exact destination policy and a per-client quote
   limit, the facilitator asks 1Click for one live `EXACT_OUTPUT` quote and
   answers `success: false`, `errorReason: "requirements_unresolved"` with
   `extra: {depositAddress, amountIn, refundDeadline, operationToken}`. This
   is not a receipt. Nothing is stored: the operation token is an HMAC over
   the instrument, amount, resource and destination terms.
2. **Transfer.** Payload `{"transactionId": …}` against the quoted entry. In
   order: structure; payment-identifier replay; readiness; destination policy;
   operation token; the client's ERC-20 transfer to the deposit address at the
   instance's confirmation depth on both RPC readers; the 1Click delivery
   status for that deposit address; then one atomic claim of the consumption
   key `<network>:<depositAddress>` and the receipt.

| Evidence | Answer |
| --- | --- |
| Transaction known before receipt, or transfer below confirmation depth | `200`, `settlement_pending` |
| Delivery `KNOWN_DEPOSIT_TX`, `PENDING_DEPOSIT`, `PROCESSING`, `INCOMPLETE_DEPOSIT` | `200`, `settlement_pending` with `extra.status` |
| Delivery `REFUNDED`, `FAILED`, `KYT_BLOCKED` | `200`, `invalid_exact_near_intents_payment_failed` with `extra.status` and `extra.refundTo` |
| Delivery `SUCCESS` and the claim is new | `200`, `success: true`, `transaction` = the client's transaction, `amount` = the quoted amount, `extra.destinationNetwork`, `extra.destinationTxHash` when reported, `extra.destinationAmount` |
| Deposit address already redeemed | `200`, `duplicate_settlement` |
| Same payment identifier and same request as a stored receipt | `200`, the stored receipt, byte for byte |
| Same payment identifier, different request | `409 payment_identifier_conflict` |
| RPC error or reader disagreement | `503 rpc_unavailable` |
| 1Click error, timeout, redirect, or an answer of an unexpected shape | `503 near_intents_unavailable` |
| Store unavailable | `503 database_unavailable` |
| Instance not ready to settle | `503 settlement_unavailable`, except that a stored receipt is still replayed |
| Per-client quote limit reached | `429 rate_limit_exceeded` |

Every `/settle` call makes one pass over the evidence and returns. The
upstream text allows a facilitator to poll inside one call; this one does not,
so the resource server or client retries `settlement_pending` with the same
quoted entry.

### What changes for the rest of the service

- `/supported` adds an `extra` object to the v2 kind only when the method is
  enabled: `{"transaction-proof": {"bindingModes": ["instrument"]},
  "near-intents": {"slippageTolerance": {"min", "max", "default"}}}`.
- `/verify` never serves the method. It answers `isValid: false` with
  `unsupported_asset_transfer_method`, on enabled and disabled instances
  alike.
- An instance without the block answers `unsupported_asset_transfer_method`
  on `/settle` too.
- The journal, sponsorship budgets, relayer and reconciliation are untouched.
  The method reserves no budget because the facilitator sponsors no gas.
- `SettleResponse` gained optional `amount` and `extra`. They appear only in
  answers of this method.
- A legacy v1 request that selects `transaction-proof` is malformed: the
  method postdates v1, which has no `resource` to bind a quote to.

## Recorded incompatibilities and limits

[AGENTS.md](../AGENTS.md) requires recording every divergence from the
upstream specification and from official interoperability fixtures.

1. **The merged method depends on unmerged core text.** The scheme
   specification uses `extra.assetDeliveryMethod`, the reserved `payTo` value
   `x402:unresolved`, `SettleResponse.extra`, and the non-terminal reason
   `requirements_unresolved`. Their core-specification definitions are still
   in the open
   [#4799](https://github.com/x402-foundation/x402/pull/4799). This
   implementation follows the merged scheme text. If #4799 lands with
   different names or shapes, the method must follow before it is enabled.
2. **There is no official interoperability oracle.** Upstream merged
   specifications only. The published `@x402/*` packages (2.35.0 is the
   latest; this repository pins 2.34.0) contain neither `transaction-proof`
   nor `near-intents`. The tests therefore use the specification's own
   examples and test vectors (JCS canonicalization, request hashes, operation
   token binding), a loopback stand-in for 1Click, and the 1Click SDK's
   quote-signature vectors. Replace or supplement them with official fixtures
   as soon as a reference implementation exists. For the same reason this
   repository ships no resource server or client for the method: its example
   workloads use the pinned official packages.
3. **EVM origins only.** Upstream binds `transaction-proof` to EVM networks.
   A NEAR instance cannot be an origin, and configuration validation rejects
   the block there. This is the recorded cross-chain parity exception for the
   method.
4. **Mainnet only.** 1Click has no testnet. Validation rejects the block on
   any non-mainnet instance, so there is no testnet rehearsal path.
5. **`instrument` mode only.** The `signature` and `commitment` modes of
   `transaction-proof` are not implemented and not advertised.
6. **`transaction-proof.maxTimeoutSeconds` is not advertised.** It is the
   proof-age bound of the `signature` and `commitment` modes. The method's
   own `/supported` example for an instrument-only origin omits it, and so
   does this facilitator.
7. **`KYT_BLOCKED`.** The x402 specification names this delivery status. The
   1Click OpenAPI document (v0.1.10) does not list it. It is implemented as
   the x402 text says. Any status word outside the documented set is treated
   as indeterminate (`503`), never as a result.
8. **Asset mapping is pinned.** The specification maps assets through
   `GET /v0/tokens`. This facilitator pins the two identifiers it needs
   (captured 2026-12-28) and checks them against a captured token list in
   tests, because an asset identity must never come from a remote response.
   Adding an asset is a reviewed code change.
9. **Quote signature.** 1Click signs quote responses. The algorithm is not in
   the x402 specification or the 1Click OpenAPI document; it is implemented
   from the 1Click TypeScript SDK
   (`defuse-protocol/one-click-sdk-typescript`, `src/quote-signature.ts`,
   commit `ae8b24e064785c8cba8081263e03e52fed4de089`) and checked against that
   SDK's vectors. Verification is on when `quote_signing_public_key` is set,
   which the checked-in example does. If 1Click rotates the key, quotes fail
   closed until the configuration is updated.
10. **`refundTo` must be a valid EIP-55 or single-case address** on the
    origin network. A mixed-case address with a wrong checksum is refused
    before 1Click is asked.
11. **Unknown members of `extra` are ignored**, as `extra` is the scheme's
    open map; every member the method defines is checked strictly.
12. **Payment identifiers are per method.** A payment identifier names a
    request in either the settlement journal or the near-intents consumption
    store, not both. A cached answer is only ever returned for the same
    request fingerprint, so this cannot return the wrong receipt; reuse of
    one identifier across the two methods is simply not detected as a
    conflict.
13. **Lost responses need a payment identifier.** Upstream gives no other
    recovery for a lost `success: true`. Resource servers should send the
    `payment-identifier` extension with every transfer payload of this
    method. The same success receipt can reach the server more than once,
    including on concurrent retries. Persist a delivery record keyed by
    operation before executing a paid action. Return the stored result on
    retries and make external side effects idempotent under that same key.
14. **No automatic pruning.** Consumption rows are kept. `retain_until`
    records the earliest moment a row may be removed (credential expiry plus
    skew); removing rows is a manual, reviewed operation.
15. **Token-key rotation.** The current and one previous key verify. A token
    minted under an older key stops verifying; keep the previous key
    installed until every token minted under it has expired (deposit window
    plus `token_grace_seconds`).

## Gates before the method is enabled anywhere

- [ ] **D1 — Core vocabulary settled.** #4799 or its successor is merged and
      this implementation matches it.
- [ ] **D2 — Threat review.** A new transfer method and delivery mode is a
      [security review trigger](threat-model.md#security-review-triggers).
      The [delta](threat-model.md#near-intents-delivery-delta) is the input.
- [x] **D3 — PostgreSQL suite green.** Migration `0004` and the database
      tests passed in [CI](https://github.com/fastnear/x402-facilitator/actions/runs/52379880671).
      The [upgrade rehearsal](evidence/2026-12-28-v080-rollout.md#rehearsal)
      also checked compatibility with the previous binary.
- [ ] **D4 — Dedicated credentials.** A 1Click partner key issued for this
      service alone, and an operation-token key generated on the host.
- [ ] **D5 — Funded mainnet drills, each explicitly confirmed.** Dust-scale:
      a delivered payment; a pending-then-delivered payment; a refunded
      deposit; a duplicate presentation; a lost response recovered by payment
      identifier; a 1Click outage during each round; a token-key rotation.
      The confirmation shows network, asset and atomic amount, payer, deposit
      address and merchant recipient. The facilitator sponsors no gas here.
- [ ] **D6 — Independent interoperability.** A resource server and a client
      not written from this repository complete a payment.
- [ ] **D7 — Operations.** Alerting on the method's counter, a rehearsed
      runbook section, and a dated evidence record.

## Dry delivery demo

The Base-to-NEAR demo requests **0.50 USDC** (500,000 atomic units) for
`count.mike.near`. Only the NEAR output is fixed. The Base input and the
bridge minimum can change. The [price check](evidence/2026-12-28-oneclick-demo.md)
records why the direct `/work` price of 0.001 USDC was too low for this route.

Run the [dry check](runbook.md#near-intents-delivery) before selecting a drill
amount. It works while delivery is disabled and does not satisfy the funded
drill or interoperability gates.

Operator steps are in the [runbook](runbook.md#near-intents-delivery),
configuration keys in [configuration](configuration.md#near-intents-delivery),
and the wire contract in [openapi.yaml](openapi.yaml).
