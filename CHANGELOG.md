# Changelog

All notable changes to the x402 facilitator workspace are recorded here. The
format follows [Keep a Changelog](https://keepachangelog.com/) and the project
uses [Semantic Versioning](https://semver.org/).

## Versioning policy

The workspace and its publishable provider crates use one lockstep version.
Before 1.0, a minor release may intentionally change a public Rust API or
operator contract; each break must be called out here with upgrade guidance.
Patch releases remain backward compatible within the current minor line.

## [Unreleased]

## [0.8.0] - 2026-12-28

### Upgrade notes

- Apply migration `0004` on **every** instance before promoting this release,
  whether or not the instance will enable `near-intents`: startup requires
  every embedded migration. It is additive (two new tables, no change to an
  existing one). Use `deploy/rollout.sh v0.8.0 --install-only`, apply the
  migration with the new admin binary, review default privileges, then run
  the full rollout. The previous release runs against the migrated schema,
  so a binary rollback needs no schema change. An instance that leaves the
  method off never reads the new tables and needs no privilege on them. See the
  [runbook](docs/runbook.md#release-installation-and-upgrade).
- The service crate adds `ServiceConfig.near_intents`, optional settlement
  response fields and a method-enabled argument to both store readiness
  checks. Set the new configuration field to `None` and pass `false` for
  ordinary service instances. The provider API adds read-only transfer
  observation.

### Added

- The `near-intents` asset delivery method of x402 `exact`, as merged
  upstream on 2026-12-16
  ([#3370](https://github.com/x402-foundation/x402/pull/3370), over the
  `transaction-proof` transfer method of
  [#4545](https://github.com/x402-foundation/x402/pull/4545)). A payer sends
  their own USDC transfer on Base mainnet to a single-use deposit address and
  the merchant receives Circle USDC on NEAR mainnet through NEAR Intents. The
  facilitator quotes, reads the transfer at confirmation depth and the
  delivery status, and claims each deposit address once; it signs, sponsors,
  and broadcasts nothing. **Off by default**: it needs a `near_intents`
  configuration block, a 1Click partner key, an operation-token key, and an
  exact per-client destination row. The upstream incompatibilities and
  the gates before enabling it are
  in [docs/near-intents-delivery.md](docs/near-intents-delivery.md).
- `POST /settle` serves the method's quote and transfer payloads on an
  instance that enables it. New protocol reasons include
  `requirements_unresolved`, `settlement_pending` with a delivery status,
  `invalid_exact_near_intents_*`, and `invalid_exact_transaction_proof_*`;
  new retryable `503` code `near_intents_unavailable`; quotes are limited per
  API client with `429`. `/supported` adds an `extra` capability object to
  the v2 kind, and `/llms.txt` one line, only on such an instance.
- `x402-near-admin client allow-near-intents-destination` and
  `x402-near-admin key generate-near-intents-token-key`.
- Counter `x402_near_intents_settlements_total` with bounded `round` and
  `result` labels.
- `deploy/config/base-near-intents.json.example` and
  `deploy/systemd/x402-near-intents-credentials.conf.example`.

- `deploy/rollout.sh` runs the reference deployment's gated rollout. It covers
  admission, preflight with a verified backup checkpoint, the immutable
  install, facilitator promotions (testnet first, with a canary `/verify`),
  merchants with their live regression, and demos that must reproduce their
  pre-upgrade unpaid 402, then final validation. It stops at the first failed
  gate. `--check-only` runs admission and preflight read-only. The full
  rollout verifies migration checksums before changing any pointer and
  requires a newly completed scheduled canary.

### Changed

- Both wire dialects reject duplicate JSON members and conflicting versions
  with HTTP 400. Sponsored payments must omit delivery selectors. Direct
  Base payments may omit the transfer selector or specify `eip3009`.
- Base RPC evidence rejects noncanonical hexadecimal quantities. For
  transaction proofs, both readers must agree on the mined transfer's
  identity. A transaction known before its receipt stays pending.
- A request whose `paymentRequirements.extra.assetTransferMethod` is
  `transaction-proof` on an eip155 network is now parsed as that method. An
  instance without the `near_intents` block answers it with the protocol
  reason `unsupported_asset_transfer_method` on `/verify` and `/settle`;
  before, it failed strict parsing as a malformed ERC-3009 payload (`400`).
  `/verify` gives the same answer on an instance that enables the method.
- `SettleResponse` may carry `amount` and `extra`. They appear only in
  near-intents answers; every existing response is byte-for-byte unchanged.
- The service crate depends on `reqwest` directly, for the 1Click client. It
  is the version and TLS stack the EVM RPC transport already used.
- The release builds the container image alongside the native binaries; the
  image still waits for the CI evidence and advisory checks, and publication
  still requires every job.
- Pull-request CI skips the container build when only Rust source changed.
  Pushes to `main` still build it, and the release requires that evidence. A
  pure lockstep version bump runs only lockfile, release-guard, and
  documentation checks.

## [0.7.3] - 2026-12-17

### Changed

- Updated both Cargo lockfiles to `anyhow` 1.0.105 and `borsh` 1.9.0, and the
  resource server's development `tsx` to 4.23.16.
- The release workflow no longer re-runs the full gate and fuzzing on the
  tagged commit, which must be the protected default-branch head. It verifies
  that the merged-main CI and fuzz runs for that exact commit succeeded with
  every required job (a skipped job is not evidence), and re-runs only the
  dependency-policy, RustSec, and npm advisory checks, whose results change
  over time. Binaries build alongside that check, and publication still
  requires every gate. Provenance, SBOM attestations, the signed-tag
  checkpoint, and the reproducible image digest are unchanged. The advisory
  gate now lives in `scripts/check-advisories.sh`, which CI and the release
  share.

## [0.7.2] - 2026-12-17

### Added

- The merchant API accepts `RPC_URL_FILE`, so an RPC URL that embeds a
  provider access key arrives through systemd `LoadCredential` instead of the
  configuration file. Exactly one of `RPC_URL` and `RPC_URL_FILE` must be set,
  and validation errors never echo either value. An optional
  `deploy/merchant/rpc-credential.conf.example` drop-in installs it.

### Changed

- The pinned toolchain moves from Rust 1.94.1 to 1.100.1, including the
  container builder image, and the NEAR crates from 0.37.4 to 0.39.1
  (`near-jsonrpc-client` 0.24.0, `near-account-id` 3.0.0). Final outcomes now
  carry a transaction envelope: outcome identity accepts only a signed
  transaction and returns the typed, indeterminate
  `UnexpectedTransactionEnvelope` for a protocol-originated external call. The
  new `ContractNotFound` and `ExternalCallChunkShareReached` transaction
  rejections depend on mutable chain state and stay indeterminate after
  submission. JSON-RPC requests are unchanged on the wire.
- Host unit-failure notices are sent once per failure episode: the first
  failure publishes, repeats stay quiet apart from a daily reminder, and the
  next success (`OnSuccess=`) publishes one recovery notice. A persistently
  failing canary previously emailed every five minutes and buried the
  one-time readiness alarms during the 2026-12-11 NEAR backup-RPC incident.
- The merchant systemd unit retries indefinitely, backing off from 5 seconds
  to 5 minutes, instead of stopping after five quick exits. The merchant
  deliberately exits while its RPC or facilitator is not ready, and the start
  limit had left it stopped for four days after its dependencies recovered.
- Updated every pinned `@x402/*` package together from 2.30.0 to 2.34.0 in
  both example applications, the HTTP conformance client, and the NEAR
  fixture generator. Upstream 2.33–2.34 stop `@x402/express` from settling
  after a handler writes an error status, drop handler headers from a failed
  settlement's response, and strip an internal settlement header from error
  responses. The regenerated NEAR oracle fixtures are byte-identical, the
  legacy-v1 matcher contract test passes, and all three demo configurations
  produce unpaid 402 challenges (v2 header and body, including Base's legacy
  v1 challenge) identical to the deployed 2.30 demos.

- Updated both Cargo lockfiles to `tokio` 1.54.2 and `uuid` 1.29.2, and the
  pinned GitHub Actions (`setup-node` 7.2.0, `dependency-review-action` 5.0.1,
  `sbom-action` 0.24.4).
- Pull-request CI skips work a change cannot affect. Markdown-only changes run
  only the documentation gate, the container builds only when an image input
  changes, and fuzzing runs only when a Rust input changes. A failed
  classification runs everything. The container builds alongside the gate,
  and Dependabot runs monthly with grouped updates. The release workflow is
  unchanged.

### Removed

- The vendored `near-crypto` 0.37.4, its `[patch.crates-io]` entries, and its
  `check.sh` guard. Published `near-crypto` 0.39.1 depends on `aws-lc-rs`
  ^1.18.2, which carries the change the copy existed for.

## [0.7.1] - 2026-12-17

### Security

- Updated both Cargo lockfiles to `serde_json` 1.0.157, `url` 2.5.9, and
  `form_urlencoded` 1.2.3. RUSTSEC-2026-0650 was reachable: with the
  `raw_value` feature (enabled through Alloy), parsing a `Value` restarted the
  128-level nesting budget inside each `$serde_json::private::RawValue`
  string. The request parser reads every authenticated `/verify` and
  `/settle` body into a `Value`, so a crafted body within the 64 KiB limit
  could overflow a worker stack and abort the process. API-key
  authentication still precedes parsing, and the settlement journal keeps
  funds safe across a restart. A bounded-stack regression test now aborts
  deterministically if either lockfile regresses. RUSTSEC-2026-0649,
  RUSTSEC-2026-0659, and RUSTSEC-2026-0592 are resolved by the same
  updates; this workspace's code does not deserialize `RawValue` from a map,
  use bool-keyed maps, or call `Url::origin()`.
- Added a guarded RUSTSEC-2026-0620 exception for `curve25519-dalek` 4.1.3,
  which `ed25519-dalek` 2.x requires through `near-crypto`. Its affected
  AVX-512 backend is selected only under a nightly compiler; the fix exists
  only in 5.1. `scripts/check.sh` refuses the exception if a production
  toolchain becomes nightly, the production lockfile leaves the 4.x line, or
  any build opts into AVX-512. The nightly fuzz harness is development-only.
- Updated `viem` to 2.58.14 in both example applications, resolving `ws`
  8.23.1 (GHSA-37g9-w4hg-h9qr, unbounded automatic pong responses). The
  deployed demo and merchant workloads pick this up on their next release.

### Added

- An offline merchant-offer preflight in the HTTP conformance harness. It
  checks captured unsigned x402 v2 offers against independently reviewed exact
  terms, the canonical NEAR/Base USDC profiles, the strict forwarded-field
  boundary, and the pinned official schema/matcher. It neither contacts a
  merchant/facilitator nor accepts a credential or payment authorization.
  The full local and CI/release gates run its regression tests.

### Changed

- The CI and fuzz workflows no longer run on a weekly schedule. They run on
  pull requests, pushes to `main`, and manual dispatch; Dependabot pull
  requests continue to surface new advisories.

## [0.7.0] - 2026-11-13

### Security

- Updated all pinned `@x402/*` packages together from 2.28.0 to 2.30.0,
  resolving GHSA-mrhx-c7xc-m3w5 through Zod 4.6.7 without leaving older
  nested core packages in either example application. Both applications also
  resolve `body-parser` 2.4.0 (GHSA-27r3-jxmh-p828) and `qs` 6.17.1.
- Updated both Cargo lockfiles to `ctutils` 0.4.8, `zstd` 0.13.5,
  `zstd-safe` 7.4.1, `zstd-sys` 2.1.3, and `quinn-udp` 0.5.16. The
  reachable `crypto-bigint` advisory RUSTSEC-2026-0387 is fixed by moving
  the signer to published k256 0.14.0 / elliptic-curve 0.14.3 /
  crypto-bigint 0.7.11. Five checksum-verified Alloy crates carry temporary
  dependency/API adapters, with the complete patch and provenance under
  `vendor/`; no cryptographic arithmetic or audit exception is added. The inactive
  optional SQLite driver has a guarded RUSTSEC-2026-0459 exception, checked
  against normal/build dependencies in both workspaces on all targets.
- Updated `proxy-addr` to 2.0.8 in both example applications to resolve
  GHSA-jqcg-44mw-7w3h (IP spoofing through an IPv4-mapped IPv6 trusted
  subnet).
- Updated every pinned `@x402/*` package from 2.25.0 to 2.28.0. Upstream 2.27.0
  closed an unpaid-access gap in the HTTP resource-server adapters where a
  protected route could be reached by percent-encoding its path separator; the
  pinned NEAR interoperability fixtures are unchanged under 2.28.0.
- Updated `quinn-proto` to 0.11.19 (RUSTSEC-2026-0338, -0339, -0340, -0341,
  -0342), `webpki-roots` and `webpki-root-certs` to 1.0.10 (RUSTSEC-2026-0381,
  -0383), and replaced the yanked `chacha20` 0.10.1 with 0.10.2 in both
  lockfiles.
- Vendored `near-crypto` 0.37.4 with nearcore's `aws-lc-rs` 1.18 change
  (near/nearcore#16420 and #16617) applied through `[patch.crates-io]`
  (`vendor/near-crypto`, provenance in `vendor/README.md`). Every published
  `near-crypto` 0.37.x and 0.38.0 release candidate still pins
  `aws-lc-rs =1.16.2`, which blocked the `rustls` 0.23.46 and `rustls-webpki`
  0.103.16 releases that fix RUSTSEC-2026-0285, -0346, -0348, -0349 and
  -0382. Both lockfiles now carry those versions and `aws-lc-rs` 1.18.2, and
  `scripts/check.sh` refuses to move the NEAR pins while the vendored copy
  remains, so the patch leaves with the first published fix.

### Changed

- **Rust API upgrade:** `PrivateKeySigner` and the exposed Alloy signer types
  now use k256 0.14 / elliptic-curve 0.14. Downstream Rust integrations must
  align those types and carry this workspace's temporary `[patch.crates-io]`
  entries until Alloy publishes the migration; Cargo does not propagate
  dependency patches to consumers. Optional mnemonic, keystore, HSM, and
  alternate signer backends are outside this patch's supported feature set.
  The service's wire format, config, journal, and database schema are compatible
  with v0.6.0; journaled transactions remain byte-for-byte recoverable.
- Updated the OpenTelemetry API, SDK, HTTP/proto layers, and OTLP exporters
  together to 0.33.1 with `tracing-opentelemetry` 0.34.0, and the Alloy 2.x
  crates together to 2.5.0, in both Cargo workspaces. Updated Express to
  5.3.0, the merchant's viem pin to 2.57.13, and the resource server's test
  tooling pins. The NEAR pins, Rust minimum version, public wire contract,
  configuration, and database schema are unchanged.
- Added an executable legacy-v1 matcher contract against the pinned official
  x402 packages for Base mainnet and Sepolia. The November dependency review
  and signer migration are recorded in
  [dated evidence](docs/evidence/2026-11-13-dependency-updates.md).
- Bumped the NEAR crate pins to 0.37.4 and refreshed the production and fuzz
  lockfiles together (Rust patch group: `rand`, `serde_json`, `sha2`,
  `thiserror`, `tokio`, `zeroize`, `alloy-primitives`, `alloy-sol-types`),
  with the release SBOM assertions updated to match.
- Dependabot now updates the production and fuzz Cargo workspaces as one
  grouped pull request and also covers `examples/merchant-api`; CI runs the
  full gate on `main` weekly so advisory drift surfaces without a pull
  request.
- Updated the pinned container base image and GitHub Actions
  (`actions/setup-node` 7.1.0, `actions/upload-artifact` 7.0.2,
  `actions/download-artifact` 8.0.2, `anchore/sbom-action` 0.24.3).
- Documented the default credential-delivery channel for reference-instance
  access: the approved key is age-encrypted to an SSH public key published on
  the requester's GitHub account and posted in the request issue as
  ciphertext (`docs/reference-access.md`, the runbook, and the access-request
  issue template).

### Fixed

- The systemd credentials-directory exception to the owner-only secret-file
  mode check now canonicalizes both paths and fails closed, so a `..`
  component or symlinked parent under `$CREDENTIALS_DIRECTORY` can no longer
  claim the exception (reported in #182).

## [0.6.0] - 2026-07-31

This backward-compatible discovery release adds public onboarding and merchant
catalog surfaces without changing the canonical v2 payment endpoints, database
schema, settlement engine, or credential model. The embedded production catalog
launches empty; catalog publication is opt-in and does not imply settlement
volume or activity.

### Added

- Public, same-origin `GET /openapi.yaml` and instance-specific `GET /llms.txt`
  onboarding documents. The OpenAPI response is byte-identical to the signed
  release document, and generated URLs never trust an inbound `Host` header.
- Public Bazaar-compatible `GET /discovery/resources` with strict query
  parsing, stable pagination and ordering, canonical network/asset filtering,
  and case-insensitive comparison only for EVM addresses.
- A versioned, release-embedded merchant manifest with strict startup
  validation for canonical v2 `exact` requirements, Circle USDC profiles, Base
  EIP-712 domains, HTTPS evidence, payTo control, explicit listing consent, and
  bounded metadata. Operator review provenance is retained privately in the
  manifest and omitted from public discovery responses.
- Tested TypeScript recipes using the pinned official Bazaar client and
  authenticated `HTTPFacilitatorClient`, plus release, Nginx, deployment, and
  secret-free discovery-canary validation.

### Fixed

- Merchant readiness now cancels a pending `/supported` request when its
  caller, deadline, or peer `/readyz` check completes unsuccessfully, preventing
  stale background discovery work without changing payment-bearing retry
  behavior.

### Security

- Updated `ruint` to 1.20.0 to resolve RUSTSEC-2026-0220. The existing
  low-severity transitive `elliptic` advisory remains monitored because the
  pinned `@x402/near` dependency has no available fix.

## [0.5.6] - 2026-07-29

This backward-compatible startup-readiness scheduling patch has no
database-schema, migration, service configuration, settlement-engine, or
public wire-contract change. Public `/readyz` remains a sanitized boolean gate
surface.

### Fixed

- After the synchronous startup readiness snapshot, the background monitor now
  waits its full 15-second period before refreshing. This avoids a duplicate
  immediate dual-RPC probe during process startup without changing the
  subsequent monitoring cadence.

## [0.5.5] - 2026-07-29

This backward-compatible readiness-diagnostics patch has no database-schema,
migration, service configuration, settlement-engine, or public wire-contract
change. Public `/readyz` remains a sanitized boolean gate surface.

### Changed

- Base dual-RPC signer-head readiness now preserves a closed, secret-free
  diagnostic class for reader unavailability, chain-ID mismatch, and
  pending-nonce disagreement. Protected transition logs and telemetry also
  distinguish relayer-policy and native-gas hard-stop causes without exposing
  endpoint, account, balance, nonce, transaction, or provider-response values.

## [0.5.4] - 2026-07-29

The NEAR hardening in this backward-compatible security patch has no
database-schema, migration, facilitator-core configuration, or supported
transfer-mechanism change. This tag also packages the previously merged
merchant API and immutable deployment tooling; their separate rollout evidence
remains historical.

### Fixed

- NEAR now rejects any supplied `extra.assetTransferMethod` selector before it
  interprets the mechanism payload, fingerprints a payment, enters the
  settlement journal, or reaches an RPC provider. The existing classic
  `delegate` route remains selected only when the selector is absent on both
  the accepted and requirements sides.

### Changed

- Replaced the deprecated SBOM-attestation wrapper with the direct,
  SHA-pinned GitHub action and disabled unused OCI artifact-catalog records.
  Provenance and SBOM publication to the repository and registry are
  unchanged, without adding the broader metadata write permission.

## [0.5.3] - 2026-07-27

This backward-compatible release supersedes the unpublished v0.5.2 release
checkpoint and carries forward the complete operations patch documented
immediately below. There are no additional runtime, wire-contract, settlement,
or database-schema changes.

### Fixed

- Updated native and OCI SBOM validation to match the workspace's locked
  `near-primitives` dependency, and added a repository gate that prevents
  future release-workflow dependency assertions from drifting behind the
  authoritative workspace pins.

## [0.5.2] - 2026-07-27

This backward-compatible operations patch has no wire-contract, settlement, or
database-schema changes. Its signed checkpoint passed the source, quality, and
fuzz gates, but no release was published because a stale SBOM assertion stopped
artifact creation; v0.5.3 supersedes it without rewriting the public tag.

### Added

- Optional protected primary and backup RPC URL credentials, loaded through
  the existing secret-file/systemd-credential boundary and revalidated after
  they replace the public JSON fallbacks. This permits authenticated provider
  endpoints without putting their keys in the repository, process arguments,
  or ordinary environment variables.
- Bounded readiness transition events that identify the `database`,
  `leadership`, `reconciliation`, `rpc`, or `relayer` gate and its `ready` or
  `not_ready` state without logging account, network, transaction,
  authorization, or endpoint details.

### Changed

- Base readiness now derives RPC and signer health from one conservative
  primary/backup EVM head snapshot instead of repeating the same multi-call
  read twice per refresh.
- Balance monitoring tries the effective primary endpoint and then the
  independent backup for both chain families. Provider URLs and response
  bodies remain suppressed, and persistent missing-data alarms now debounce
  a single failed five-minute interval before notifying.

### Fixed

- Removed the facilitator-specific Nginx logrotate stanza that overlapped
  Ubuntu's packaged `/var/log/nginx/*.log` rule and caused the host logrotate
  unit to fail.

## [0.5.1] - 2026-07-26

### Fixed

- Aligned the OCI image description and its release guard on the canonical
  x402 v2 NEAR-and-Base product identity, with regression coverage that catches
  future Dockerfile/guard drift before a tag is created. There are no runtime,
  wire-contract, configuration, or migration changes from `0.5.0`.

## [0.5.0] - 2026-07-26

This release makes the shared NEAR/Base engine ready for broader reuse and
hardens the durable EVM boundary. It records software changes only; it does not
claim that a particular public instance has been upgraded or canaried.

### Added

- Chain-neutral OpenAPI 3.1 documentation for canonical v2 NEAR and EVM
  requests, the gated EVM-only legacy-v1 branch, protocol responses, discovery,
  and readiness.
- A contributor guide, categorized documentation index, security-aware issue
  forms and pull-request checklist, provider-crate READMEs/notices/licenses,
  and an explicit in-tree chain-extension guide.
- Migration `0003_retry_anchors.sql`, which gives every settlement a durable
  scoped single-use anchor and adds an explicit `awaiting_retry` state for
  retryable failures before signed submission bytes exist.
- Exact EVM signed-transaction validation during recovery, including envelope,
  signer, chain, nonce, token, calldata, authorization, payment hash, gas, and
  fee-policy binding.
- Independent EVM durable reads: both configured endpoints must agree on chain
  identity, pending signer nonce, and mined receipt facts before the engine
  advances.
- A required EVM `max_fee_per_gas_wei` ceiling and Base L1 data-fee estimation
  over the exact signed bytes.
- A public facilitator landing page, reference-instance access workflow, and
  target-specific registry submission documentation.

### Changed

- Pre-broadcast retries now release sponsorship budget and active EVM signer
  ownership atomically. A retry of the same canonical payment reacquires
  current policy and budget in one transaction while retaining its replay
  anchor and attempt history.
- The EVM journal retains only the authorization nonce anchor and minimum
  validity metadata before preparation, instead of the full signed ERC-3009
  authorization. Exact signed RLP remains durable once a transaction exists.
- EVM readiness requires the signer balance to cover the configured hard stop
  plus one full reservation. The reservation must exceed
  `gas_limit × max_fee_per_gas_wei` so Base L1 data fees remain covered.
- EVM sponsorship accounting now reconciles the execution fee plus the Base
  receipt's L1 data fee; malformed or conflicting receipt fee evidence fails
  closed.
- A persisted EVM confirmation requirement may be raised by later
  configuration but never silently lowered for an existing submission.
- Sensitive payer, payee, amount, authorization, signer, nonce, transaction,
  and chain-reference values are redacted from shared settlement `Debug`
  output.
- Post-upstream EVM verification accepts only EOA and deployed EIP-1271
  settlement shapes. Counterfactual EIP-6492 is a definitive
  `unsupported_eip6492` rejection, malformed signatures are
  `invalid_signature`, and upstream failures map to stable typed reason codes
  instead of error-text matching.
- EVM `/supported` now advertises `payment-identifier`, and official-client
  conformance is parameterized by the instance's canonical network.
- Project and container metadata now describe the production NEAR and Base
  facilitator. The historical `x402-near-facilitator` package, binary, and
  deployment names remain for compatibility.

### Upgrade notes

- All workspace packages move in lockstep to `0.5.0`. The service package is
  explicitly non-publishable; the two mechanism/provider crates carry their
  standalone package documentation and legal files.
- Before starting `0.5.0`, apply migration `0003` with the privileged admin
  role. It backfills replay anchors, replaces the legacy full EVM
  authorization column with minimal metadata, and adds retry/signer
  constraints. It fails closed if a legacy EVM authorization is malformed or
  existing rows violate the new anchor, signer-ownership, or account-nonce
  uniqueness rules; reconcile those rows before retrying the migration.
  The admin command then performs an out-of-transaction `VACUUM FULL` table
  rewrite to remove the dropped authorization bytes from the current heap and
  associated TOAST storage, then records a completion marker. Production
  startup still never migrates and rejects a pending marker. Pre-migration
  backups and archived WAL remain sensitive until their reviewed retention
  window ends.
- Migration `0003` is a one-way binary rollback boundary: `0.4.x` does not
  understand the new retry state and expects the dropped
  `evm_authorization` column. Do not point a pre-`0.5.0` binary at a migrated
  database. A pre-migration database restore is safe only when operators can
  prove it does not omit any authorization or broadcast the chain may accept;
  otherwise recover forward.
- Every EVM configuration must add a positive decimal-string
  `eip155.max_fee_per_gas_wei` and keep `sponsorship.reservation_yocto_near`
  greater than `eip155.gas_limit × eip155.max_fee_per_gas_wei`. Existing NEAR
  configurations do not gain a new required field.
- EVM instances now require two distinct RPC URLs. Both endpoints must provide
  the durable head/nonce/receipt fields used by the provider, including Base's
  receipt `l1Fee`; preparation also calls the canonical Base GasPriceOracle.

### Public Rust API changes

As permitted by the pre-1.0 minor-version policy:

- EVM provider connection constructors append the required maximum-fee-per-gas
  argument.
- `EvmVerifiedPayment::authorization_json` is replaced by the minimal
  `authorization_identity` projection.
- Stored-transaction validation now takes `ExpectedEvmSubmission` and returns
  the strictly decoded durable facts.
- Reconciliation accepts the confirmation policy persisted for each record,
  and EVM terminal outcomes expose separate execution and L1 fee fields.

## [0.4.1]

Operational hardening after the first third-party paid traffic on Base
(2026-07-26): public RPC endpoints rate-limit under real paid-flow bursts,
and one throttled call previously surfaced as a client-facing 503 through
the engine's fail-closed ambiguity handling.

### Fixed

- **Bounded retry with backoff for read-only EVM RPC operations** (verify,
  signer head/nonce/balance, fee estimation, reconcile receipt lookups): up
  to two short retries absorb burst throttling without masking real
  outages. Broadcast is deliberately not retried — submission recovery
  remains the journaled reconcile loop's job, which rebroadcasts exact
  stored bytes.
- **Chain parity for the same retry on NEAR's read-only verify paths**: the
  `/verify` endpoint, the settle-time verification gate, and the neutral
  provider's NEAR verification retry ambiguous RPC lookups with the same
  bounded backoff before surfacing a 503. NEAR's dual-RPC reconciliation
  and nonce-quarantine machinery is deliberately untouched.
- Chain-neutral wording for the shared verify-timeout, settle re-verify,
  and settlement-worker unavailability messages, which said "NEAR" on
  eip155 instances.
- `deploy/config/base.json.example` now carries the burst-tolerant public
  RPC pair (`base.drpc.org` primary, Blast API backup) matching the live
  Base instance.

## [0.4.0]

Legacy x402 v1 wire compatibility, gated and off by default. Aimed at
merchants still on the 0.x Coinbase SDKs who point their facilitator URL at
this service. NEAR instances are unaffected: the gate is rejected at config
validation for `near` chain kinds, and v1 never covered NEAR networks.

### Added

- `accept_v1` config flag (default `false`; eip155 only). When enabled,
  `/verify` and `/settle` also accept legacy x402 v1 wire requests —
  top-level `x402Version: 1`, `paymentPayload` with `scheme`/`network`
  (legacy aliases `base` / `base-sepolia`) instead of an `accepted` echo, and
  `maxAmountRequired` in place of `amount`. Requests are strictly translated
  (deny-unknown-keys at every level, mirroring the v2 parser) to the
  canonical v2 shape before the normal pipeline runs, so the durable journal
  fingerprint and every downstream check see one settlement identity
  regardless of wire dialect.
- v1-dialect responses: 200 protocol responses to v1 requests echo `network`
  as the legacy alias (all other emitted fields were already a v1-compatible
  superset — `isValid`/`invalidReason`/`payer`,
  `success`/`errorReason`/`transaction`). Non-200 errors are unchanged.
- `/supported` on gated eip155 instances advertises an additional
  `{"x402Version": 1, "scheme": "exact", "network": "base"}` kind, matching
  the dual-advertising precedent of the x402.org hosted facilitator.
- Fuzz coverage: `parse_http_request` now exercises the v1 sniff/translation
  branch, with a legacy v1 request seeded in the corpus.

## [0.3.0]

Multi-chain settlement. The durable engine is now chain-neutral, and a second
chain — **Base (EVM, `eip155`)** — settles through the same hardened journal.
**NEAR behavior is unchanged**, validated by the full DB-backed suite (recovery,
store, leadership, HTTP) at every step.

### Added

- **EVM (Base) settlement** through a new `x402-chain-eip155-provider` built on
  upstream `x402-chain-eip155` 2.0.2: ERC-3009 `transferWithAuthorization`
  verification (EIP-712), durable submission through our journal, and a
  confirmation-depth policy — a settlement becomes terminal only after N
  confirmations and is re-evaluated if a mined transaction disappears
  (reorg-aware). Exactly-once is anchored on the on-chain EIP-3009 authorization
  nonce. Networks: Base mainnet (`eip155:8453`) and Base Sepolia
  (`eip155:84532`).
- A `chain_kind` configuration discriminator (`near` | `eip155`) with
  chain-specific sub-config, defaulting to `near` so existing NEAR host configs
  parse unchanged. `eip155` instances parse, validate, and serve `/verify`,
  `/settle`, `/supported`, and `/readyz`. Relayer-key parsing is chain-conditional
  (ed25519 for NEAR, secp256k1 for EVM); readiness for an EVM instance checks
  `eth_chainId`, block liveness, and the signer gas balance against the hard-stop.
- Migration `0002`: additive, nullable EVM columns on `settlements`
  (authorization JSON, signer address/nonce, submitted-tx RLP/hash, mined
  block/hash, confirmations) plus chain-conditional integrity CHECKs. Existing
  NEAR rows and the prior binary are unaffected; rollback to `0.1.3` is
  schema-safe on the `0002` schema.

### Changed

- The durable settlement engine (`service.rs`) now speaks a chain-neutral
  `ChainProvider` surface (`verify` / `prepare` / `broadcast` / `reconcile_status`
  / `rebroadcast` / `signer_head`) over neutral value types, instead of threading
  NEAR primitives directly. The concrete NEAR logic — receipt-graph
  interpretation, dual-RPC raw-outcome conflict detection, and exact-byte replay —
  now lives inside the NEAR provider. The engine no longer references a NEAR
  primitive on the settlement path.

### Operational

- Monitoring, backup, and deployment scripts no longer assume exactly two NEAR
  environments: metrics iterate installed instance configs (chain-aware), backups
  discover every `x402_*` instance database, and `promote-release.sh` plus
  deployment verification accept the Base (`base`, `base-sepolia`) instances
  alongside NEAR.

### Notes

- NEAR's public HTTP contract is unchanged: `/supported` advertises the NEAR
  `exact` scheme on NEAR instances and the EVM `exact` scheme on Base instances.
- EVM atomic-unit budget columns reuse the existing `*_yocto_near` names to hold
  wei (documented; a rename is deferred).

## [0.1.3]

Initial hardened NEAR-only release lineage (durable journal, dual-RPC
reconciliation, leadership failover, sponsorship budgets). See git history.

[Unreleased]: https://github.com/fastnear/x402-facilitator/compare/v0.8.0...HEAD
[0.8.0]: https://github.com/fastnear/x402-facilitator/compare/v0.7.3...v0.8.0
[0.7.3]: https://github.com/fastnear/x402-facilitator/compare/v0.7.2...v0.7.3
[0.7.2]: https://github.com/fastnear/x402-facilitator/compare/v0.7.1...v0.7.2
[0.7.1]: https://github.com/fastnear/x402-facilitator/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/fastnear/x402-facilitator/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/fastnear/x402-facilitator/compare/v0.5.6...v0.6.0
[0.5.6]: https://github.com/fastnear/x402-facilitator/compare/v0.5.5...v0.5.6
[0.5.5]: https://github.com/fastnear/x402-facilitator/compare/v0.5.4...v0.5.5
[0.5.4]: https://github.com/fastnear/x402-facilitator/compare/v0.5.3...v0.5.4
[0.5.3]: https://github.com/fastnear/x402-facilitator/compare/v0.5.2...v0.5.3
[0.5.2]: https://github.com/fastnear/x402-facilitator/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/fastnear/x402-facilitator/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/fastnear/x402-facilitator/compare/v0.4.1...v0.5.0
[0.4.1]: https://github.com/fastnear/x402-facilitator/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/fastnear/x402-facilitator/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/fastnear/x402-facilitator/compare/v0.1.3...v0.3.0
[0.1.3]: https://github.com/fastnear/x402-facilitator/releases/tag/v0.1.3
