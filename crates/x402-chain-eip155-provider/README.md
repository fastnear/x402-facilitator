# x402-chain-eip155-provider

Durable EVM provider support for x402 v2 `exact` Circle USDC payments on Base.

The crate reuses the pinned upstream `x402-chain-eip155` verification
implementation and adds the durable submit path required by the shared
facilitator engine:

- ERC-3009 `transferWithAuthorization` verification over the token's real
  EIP-712 domain;
- deterministic EIP-1559 preparation at a pinned signer nonce and configured
  maximum fee per gas;
- exact signed RLP and transaction-hash validation;
- raw broadcast without blind replacement;
- independent primary/backup durable reads;
- Base execution plus L1 data-fee accounting; and
- confirmation-depth terminality and mined-then-missing reorg handling.

The ERC-3009 authorization nonce is the chain-enforced single-use anchor.
Broadcast is never assumed terminal; reconciliation evaluates the stored
transaction identity against the configured confirmation depth.

For client-submitted `transaction-proof` payments, `observe_transfer` reads
both endpoints and checks each log against its transaction and block. One
USDC `Transfer` must credit the requested address for at least the required
amount. A transaction visible before its receipt is pending. A matching log
must persist across the head read at the configured depth. The log sender
identifies the debited account and does not authenticate the presenter.
The caller handles instrument authentication, delivery and single use.

## Public API

The crate exposes typed preparation, provider, and settlement modules plus the
upstream `V2Eip155Exact` and `Eip155ChainProvider` building blocks. The durable
provider is designed for an audited in-tree integration and is not a runtime
plugin ABI.

EOA and deployed EIP-1271 smart-wallet signatures can be prepared for
settlement. Counterfactual EIP-6492 signatures may be understood by upstream
verification but are rejected by this submit path because settlement would
require deployment and authorization in one transaction.

Payment authorizations, payer signatures, signer keys, and signed RLP are
sensitive bearer or key material. They must never appear in logs, snapshots,
or public fixtures.

## Compatibility

The workspace publishes provider crates on one lockstep version. Before 1.0, a
minor release may intentionally change the public Rust API; such changes are
listed in the workspace
[changelog](https://github.com/fastnear/x402-facilitator/blob/main/CHANGELOG.md).
Patch releases remain backward compatible.

Version 0.7 uses k256 0.14 / elliptic-curve 0.14 through temporary, reviewed
Alloy patches in the source workspace. Cargo does not propagate a dependency's
`[patch.crates-io]` entries: external Rust consumers must carry the same patches
until the upstream Alloy migration is published. The source workspace is the
supported production build; independently resolving the registry package does
not inherit this security fix. See
[vendor provenance](https://github.com/fastnear/x402-facilitator/blob/main/vendor/README.md).
Optional mnemonic, keystore, HSM, and alternate signer backends are not supported
by this temporary patch.

The minimum supported Rust version is declared in the workspace manifest and
pinned by `rust-toolchain.toml`.

## Development

From the workspace root:

```sh
cargo test --package x402-chain-eip155-provider --all-features --locked
```

Provider tests use mocks and deterministic unfunded keys; they do not broadcast
a transaction.

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
