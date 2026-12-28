# Operations runbook

This runbook describes the controls every self-hosted facilitator needs. It is
deliberately independent of a particular domain, cloud, account, balance, or
release version. The original reference-deployment procedure is preserved as a
[dated historical snapshot](evidence/2026-07-26-reference-deployment-runbook-snapshot.md);
it is not go-live evidence, and its identities or credentials must not be
copied.

Read [configuration.md](configuration.md) and
[threat-model.md](threat-model.md) before operating a funded instance.

## Safety gate

Read-only RPC calls, `/verify`, mock tests, and loopback database tests do not
need a funded-action approval. The following actions require a fresh human
preview and explicit confirmation immediately before execution:

- generating, rotating, adding, or removing a service signing key;
- creating or changing a funded account;
- changing public DNS or TLS;
- issuing a production API key; and
- broadcasting any testnet or mainnet transaction.

For a funded broadcast, the preview must show the network, asset contract,
atomic amount, payer, recipient, relayer or signer, and maximum sponsored gas
in the chain's native unit. Confirmation applies to one exact broadcast only.
An indeterminate result is reconciled by the stored transaction hash and exact
bytes; it is never retried with newly signed replacement bytes.

## Provision an instance

Run one process, database, signer, configuration, and public hostname per
network. Do not share credentials, databases, or policy rows across
environments or other services.

1. Copy the appropriate non-secret example from `deploy/config/` and replace
   all operator-specific identities, URLs, limits, and paths.
2. Provision a PostgreSQL owner/migration role and a separate DML-only service
   role. Keep the database on a private interface.
3. Put the database URLs, dedicated relayer/signer key, and API-key pepper in
   root-owned mode-0600 credential files. Never put their values in JSON, unit
   files, command-line arguments, logs, or source control.
4. Run forward-only migrations with `x402-near-admin migrate` under the
   privileged migration role. Production service startup never migrates.
5. Validate the configuration and credential ownership before starting the
   process.
6. Create an API client and exact network/asset/payee policy. Transfer the raw
   API key once over an authenticated private channel; the reference instances
   age-encrypt it to an SSH public key on the requester's GitHub account (see
   [reference access](reference-access.md#request-access)).
7. Start the service on loopback, require `/readyz` to return 200, and only
   then expose it through a TLS reverse proxy.

The service should run under a dedicated unprivileged account with a
read-only filesystem where practical. The checked-in systemd and Nginx
templates are starting points, not authority to change a host.

## Release installation and upgrade

Use an immutable version directory and an atomic per-instance pointer. Before
promotion:

1. verify the release signature/provenance, checksums, SBOM, and expected
   source revision;
2. inspect the changelog and every migration newer than the installed schema;
3. stop if the release changes the wire contract, database rollback boundary,
   chain policy, credential format, or required operating dependency;
4. install the artifacts without changing the active pointer;
5. run the binary's version and configuration checks on the target host;
6. back up the database and test that the backup is readable;
7. apply required migrations with the privileged admin binary;
8. promote one testnet instance first, require startup reconciliation and
   readiness, then perform the approved acceptance drill; and
9. promote mainnet only after reviewing the dated testnet evidence.

The reference deployment runs these steps with `deploy/rollout.sh vX.Y.Z` from
an operator checkout (`X402_ROLLOUT_SSH=user@host`). It stops at the first
failed gate and prints the previous targets for rollback. In order it runs:

- admission: checksums, the manifest source, provenance and SBOM attestations,
  and installers and example applications identical to the signed tag;
- preflight: zero nonterminal settlements, and a backup checkpoint whose dumps
  decode and reach S3;
- the immutable install and a check of every required migration checksum
  against the signed tag on all three databases before any promotion;
- testnet, Base, then mainnet facilitator promotions, each with readiness, the
  public verifier, and readiness samples, plus a testnet canary `/verify`;
- merchant promotion with the live regression;
- one-at-a-time demo restarts that must reproduce their pre-upgrade unpaid 402;
- final validation, including the next scheduled canary.

`--check-only` runs admission and preflight read-only. For a schema upgrade,
run `--install-only` first. This stops after backup and installation, with
all pointers and processes unchanged. Apply each reviewed migration with the
new release's admin binary and the matching migration credential. Verify
grants, then run the normal rollout. Neither mode runs SQL migrations.

Never describe a promotion or canary as complete without a dated record under
`docs/evidence/`.

Dependency maintenance must pass the current advisory gates as well as the
functional tests. The [2026-11-13 update](evidence/2026-11-13-dependency-updates.md)
removes the reachable crypto-bigint advisory through a temporary, source-verified
Alloy API migration to published k256 0.14. Release checks verify the vendor
copies and both dependency graphs; do not remove the patches or enable optional
signer backends until their upstream migration is reviewed. The guarded SQLx
SQLite exception is limited to its inactive
optional driver and must be removed if SQLite becomes a built dependency.

Migration `0003` has one deliberate post-transaction maintenance step. After
dropping the legacy full EVM authorization column, `x402-near-admin migrate`
runs `VACUUM (FULL, ANALYZE) settlements` while the service is stopped so the
dropped signature bytes are removed from the current table heap and associated
TOAST storage. It records a completion marker only after the rewrite; v0.5
startup rejects a database whose marker is absent or pending. Allow temporary
disk space for a second copy of the table and do not substitute
`cargo sqlx migrate run`, which cannot complete the out-of-transaction rewrite.

The rewrite cannot erase pre-migration backups or archived WAL. Keep the
pre-migration rollback copy encrypted and access-controlled, do not make a new
post-migration baseline backup until the rewrite completes, and retire the old
backup/WAL at the end of the reviewed rollback-retention window. Record that
external retention decision in the sanitized upgrade evidence.

Migration `0004` is additive: it creates `near_intents_destinations` and
`near_intents_consumptions` and changes no existing table. Every instance
needs it before promotion, on every network and whether or not the method
will be enabled there, because startup requires every embedded migration.
An instance that leaves the method off never reads or writes the two tables
and needs no privilege on them. An instance that enables it needs the service
role to hold `SELECT` on `near_intents_destinations` and `SELECT, INSERT` on
`near_intents_consumptions`; grant those as the owner role if the deployment
grants table by table. The observer role gets neither table: they hold
recipient accounts, payment identifiers, and stored receipts. The previous
release ignores both tables, so rolling the binary back needs no schema
change. Check default privileges after migration. Revoke any inherited
read or write grants on the two new tables from service and observer roles
while the method is off. Enabling it requires only the grants listed above.

## Startup and readiness

Startup must remain unready until the service:

- validates the configured network, canonical asset, signer identity, and
  policy;
- validates every migration checksum and the completed authorization-scrub
  maintenance marker;
- connects through both database URLs and acquires session-pinned leadership;
- confirms primary and backup RPC identity and liveness;
- confirms the signer balance is above the hard stop;
- loads at least one active client and exact recipient policy;
- strictly validates the release-embedded merchant catalog before listening;
  and
- reconciles every nonterminal settlement.

NEAR additionally checks the configured FullAccess key, final chain state, and
relayer quarantine. EVM additionally checks `eth_chainId`, live head, fee
policy, and confirmation depth.

`/healthz` proves only process liveness. Route paid traffic only while
`/readyz` returns 200.

## NEAR Intents delivery

The `near-intents` method is optional, off by default, and for a Base mainnet
instance only. Read the
[implementation record](near-intents-delivery.md) first. Its gates, including
the threat review and funded drills, come before enabling the method on any
instance that serves real payers. Nothing below is authority to enable it.

To check whether 1Click can currently deliver **0.50 USDC** on NEAR for
Base USDC, run the dry demo from the repository root. It sends one public
`dry: true` request without credentials and checks the signed estimate,
recipient, route and exact output. No deposit address is needed.

```sh
cargo test --locked -p x402-near-facilitator --lib oneclick_dry_demo -- --ignored --nocapture
```

The displayed Base input is an estimate. If the request fails, stop and
check the current bridge minimum and route availability. Keep the direct
payment price and facilitator minimum independent of the bridge minimum.

To enable it on an instance:

1. Apply migration `0004` and grant the service role the two privileges
   above.
2. Obtain a 1Click partner key for this service alone. Generate the
   operation-token key on the host with
   `x402-near-admin key generate-near-intents-token-key`. Install both as
   root-owned mode-0600 credential files through a drop-in based on
   `deploy/systemd/x402-near-intents-credentials.conf.example`.
3. Add the `near_intents` block to the instance configuration, starting from
   `deploy/config/base-near-intents.json.example`. Confirm `api_base_url` and
   `quote_signing_public_key` against 1Click's own published values rather
   than this repository.
4. For each API client that will sell through the method, record the review
   of the merchant's destination account, then add one exact row with
   `x402-near-admin client allow-near-intents-destination`.
5. Restart the instance. The log carries `near_intents_enabled`, `/readyz`
   returns 200, and `/supported` shows the `transaction-proof` and
   `near-intents` capabilities on the v2 kind. `/llms.txt` gains one line.
6. Run the funded drills only through the safety gate at the top of this
   runbook. The facilitator broadcasts nothing in this method, but a live
   quote allocates a real deposit address and the drill moves a payer's
   funds, so each drill needs its own explicit confirmation of network, asset
   and atomic amount, payer, deposit address, and merchant recipient.

To disable it, remove the block and restart. Unredeemed quotes then cannot be
settled here: a payer who already deposited is still delivered to or refunded
by 1Click, but the resource server gets `unsupported_asset_transfer_method`.
Prefer to stop new quotes at the resource servers first and remove the block
after the longest outstanding token has expired (deposit window plus
`token_grace_seconds`).

Operating notes:

- **Counter.** `x402_near_intents_settlements_total` has two bounded labels:
  `round` (`quote`, `transfer`, `request`) and `result` (an x402 reason code
  or a fixed word such as `quoted`, `settled`, `replayed`, `rate_limited`).
  Alert on a sustained share of `near_intents_unavailable`,
  `rpc_unavailable`, or `database_unavailable`.
- **Token-key rotation.** Generate a key with a new key id, move the current
  key file to the previous-key credential, install the new key, and restart.
  Remove the previous key only after every token minted under it has expired.
  Removing it earlier turns outstanding quoted entries into
  `invalid_exact_transaction_proof_credential`; those payers are still
  delivered to or refunded by 1Click.
- **Retention.** Consumption rows are not pruned automatically. A row may be
  removed no earlier than its `retain_until`; removing it earlier would let a
  still-valid token redeem the same deposit address again.
- **Rate limits.** Every `settlement_pending` retry is a `/settle` call and
  counts against the client's settle rate. Size `settle_per_minute` and the
  client's settle rate for two calls per payment plus pending retries.
- **Readiness.** The database gate checks the method's table privileges when
  enabled. Destination admission repeats this check before allocating an
  address. A 1Click outage returns a retryable 503 on the affected call and
  leaves ordinary settlement available.

## Review an inbound integration

Use the [offline offer preflight](../conformance/http-client/README.md#merchant-offer-preflight)
with a captured unsigned challenge and independently reviewed terms before
private verification. It checks a static offer's compatibility; live endpoint
checks, recipient control, authenticated key delivery and the access-policy
gates remain separate. Keep applicant code and supplied commands out of this
operator check. Record dated observations without signed payment material.

## Routine checks

At least daily, and after every restart or provider incident:

- check `/readyz` and bounded error/settlement metrics;
- inspect protected `chain_readiness_failure` transition events and
  `x402_readiness_failure_transitions_total` when either chain or signer readiness
  changes; record only their fixed reason code and outcome in evidence;
- inspect `chain_readiness_dependency_failure` events for RPC-dependent
  readiness failures; record the fixed reader, operation, dependency-error,
  HTTP status, and JSON-RPC code fields only;
- confirm both RPC endpoints report the configured network;
- compare signer balance with warning and hard-stop thresholds;
- inspect counts and ages of nonterminal states without exposing payer,
  authorization, transaction, or API-key material;
- on an instance that enables `near-intents`, review the method's counter by
  result and the count and age of consumption rows, without exposing deposit
  addresses, recipients, identifiers, or stored receipts;
- verify database backups and the age of the last restore drill;
- review API-client budgets, policy changes, and credential rotations;
- check certificate expiry and the reverse proxy's authentication-header
  redaction;
- confirm `/llms.txt`, `/openapi.yaml`, and `/discovery/resources` remain
  public only through their exact Nginx allowlist and agree on the configured
  network and canonical asset; and
- treat catalog admission as a source/release review: never derive it from
  client or settlement data, and remove an entry promptly if consent or public
  payTo evidence is withdrawn.

On Ubuntu hosts using the packaged Nginx logrotate policy, let its
`/var/log/nginx/*.log` wildcard own every facilitator, demo, and merchant log.
Do not add an overlapping per-service stanza. Validate the full configuration
with `logrotate --debug /etc/logrotate.conf` after changing a virtual host or
rotation policy.

Alert labels must stay low-cardinality. Account IDs, addresses, payment IDs,
authorization hashes, and transaction hashes belong only in access-controlled
investigation data, never metric labels.

## Incident decisions

### Readiness fails

Remove the instance from paid traffic. Determine whether the failure is
configuration, leadership, database, RPC identity/liveness, signer balance,
startup reconciliation, or a chain-specific quarantine. Do not override
readiness or settle manually.

For a NEAR dual-reader liveness transition, the protected event and metric use
one of these fixed codes: `primary_rpc_unavailable`,
`backup_rpc_unavailable`, `both_rpc_unavailable`, or `chain_id_mismatch`.
The first three identify which reader failed to return both the configured
chain identity and a final block; they do not distinguish authentication,
transport, timeout, or provider-side failure. Confirm the named reader through
credential-safe read-only checks. Treat `chain_id_mismatch` as a configuration
or provider-integrity incident.

A keyless reader that fails while the same host answers from another network
is usually being rate-limited by source address. Probe it from the host over
each address family (`curl -4` and `curl -6`) without printing the URL or the
response. Remediate by installing an authenticated URL through the
`*_RPC_URL_FILE` credential drop-in, not by forcing an address family or
removing the reader.

For a Base signer-head transition, the protected event and metric use one of
these fixed codes: `primary_rpc_unavailable`, `backup_rpc_unavailable`,
`both_rpc_unavailable`, `chain_id_mismatch`, or
`pending_nonce_disagreement`. The first three require a credential-safe
provider availability investigation; `chain_id_mismatch` is a configuration or
provider-integrity incident; and `pending_nonce_disagreement` is ambiguous
signer state. For both chain families, keep paid traffic off, do not select a
single reader as authoritative, and do not place an RPC URL, provider response,
observed value, signer, balance, or nonce in a ticket or evidence record.

`relayer_policy_lookup_failed`, `relayer_policy_inactive`, and
`signer_balance_hard_stop` similarly remain fail-closed. Restore database
policy access, the exact active policy, or sufficient native gas respectively;
never bypass the gate to resume settlement.

### Settlement is indeterminate

Keep the journal row nonterminal. Query the stored transaction identity through
the configured independent evidence paths. If the submission was prepared,
rebroadcast only its exact stored bytes when the provider's recovery rule
permits it. Never create a replacement transaction merely because an RPC
timed out.

For NEAR, if the relayer nonce advanced while the stored transaction is unknown
on both independent RPCs, keep the relayer quarantined and the instance
unready. For EVM, a mined transaction that disappears before the required
confirmation depth returns to nonterminal reconciliation.

### NEAR Intents delivery cannot determine a result

A `503` with `near_intents_unavailable` means 1Click did not give a usable
answer: an outage, a timeout, a redirect, an authentication failure, a quote
that did not echo the request or did not verify, or a status of an unknown
shape. Nothing was recorded and the client retries with the same quoted
entry. Protected logs carry only a fixed reason label. Check the partner
key, the configured origin, and the quote-signing key before anything else; a
rotated 1Click signing key shows as every quote failing closed.

Never settle from origin evidence alone, never record a consumption row by
hand, and never tell a merchant a payment succeeded on any basis other than a
`success: true` receipt. A payer whose deposit is confirmed but whose
delivery stays pending past the refund deadline is refunded by 1Click to
their `refundTo`; `invalid_exact_near_intents_payment_failed` then reports
the status. `KYT_BLOCKED` means 1Click holds the deposit: the payer must
resolve it with NEAR Intents, and the facilitator can only report it.

If the operation-token key is suspected compromised, rotate it without
installing the old key as the previous key. Outstanding quoted entries stop
redeeming; their payers are still delivered to or refunded by 1Click. If the
partner key is suspected compromised, have 1Click revoke it, then install the
replacement.

### Database is unavailable or restored

Stop paid traffic until leadership, schema compatibility, journal integrity,
and reconciliation are re-established. After a restore, prove that the restore
point does not omit a broadcast that the chain may still accept. If that
cannot be proven, keep the instance unready and escalate; do not create fresh
submissions for uncertain rows.

On an instance that enables `near-intents`, a restore point that omits a
consumption row lets the same deposit address be redeemed again while its
token is valid. Before serving the method again, either prove no claim was
lost or rotate the operation-token key without a previous key, which voids
every outstanding quoted entry.

### RPCs disagree

Treat disagreement as ambiguous evidence. Keep the affected row nonterminal
and the relevant readiness check failed until independent observations agree
or an operator can establish the authoritative result.

### Signing key is suspected compromised

Stop the instance and paid traffic. Preserve the journal and sanitized audit
evidence. Inventory pending authorizations and stored submissions without
printing them. Rotate or revoke the chain credential only through the safety
gate, then review every nonterminal row before restoring readiness.

### API key or pepper is suspected compromised

Revoke affected clients immediately, disable sponsorship budgets if needed,
and review recent request and settlement identifiers. Rotate the server pepper
as a coordinated all-client credential migration. In-flight settlement
recovery continues by journal identity, not by API-key validity.

## Rollback

Prefer rolling back the binary through the immutable version pointer. Before
doing so, verify that the older binary accepts the current configuration and
database schema. Forward-only migrations are not automatically reversed;
their comments and the release changelog define the safe rollback boundary.

After rollback, restart one instance, require full reconciliation and
readiness, and verify that no nonterminal state lacks a recovery path. Record
the reason, source revision, schema version, observations, and outcome in
dated evidence.

## Full host rebuild

Recovery order when the host itself is lost. Image-level recovery (an EBS
snapshot of the root volume, when one is recent enough) is fastest; the
from-scratch path below is authoritative and doubles as the periodic drill.

1. **Provision** a fresh instance per [Provision an instance]
   (Ubuntu LTS, nginx, PostgreSQL, Node.js LTS for the demo, AWS CLI with
   the backup instance role). Reattach the elastic/static IPs before DNS
   changes; the zone's records then keep working unchanged.
2. **Secrets** come only from the operator's credential backup (relayer and
   signer keys, API-key pepper, per-instance database URLs). None of them
   are recoverable from this repository, the release artifacts, or S3
   database dumps. If any key is unrecoverable, treat it as compromised:
   create and fund a fresh relayer or signer, and re-issue client keys.
3. **Databases**: create the per-instance databases, then restore the most
   recent nightly dumps from the backup bucket. Dumps taken before a
   forward-only migration must be upgraded by the current binary's
   migration on first start — never start a binary older than the dump's
   schema comment allows.
4. **Service**: install the current attested release with
   `deploy/install-release.sh`, point the per-instance `current-<instance>`
   symlinks with `deploy/promote-release.sh`, install configs and systemd
   units, and start instance by instance behind readiness.
5. **Edge**: install the nginx vhosts, re-issue certificates through the
   shared ACME webroot, and re-enable HTTP.
6. **Demo + monitoring**: follow `deploy/demo/README.md` and install the
   monitoring assets and timers from `deploy/monitoring/`, including the
   canary fixtures described there.
7. **Verify** with the deployment verification script and the demo
   verification list, confirm metrics and canaries publish, and record the
   rebuild as dated evidence.

## Evidence record

An operational evidence entry should state:

- date and operator;
- exact source revision and artifact digest;
- network and sanitized instance identity;
- migration and rollback status;
- checks performed and their results;
- transaction links only when the broadcast was explicitly approved; and
- unresolved risks or follow-up actions.

Never include raw credentials, signed payment authorizations, signed
transaction bytes, credentialed URLs, or private telemetry data.
