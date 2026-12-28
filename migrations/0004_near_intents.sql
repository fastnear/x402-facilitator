-- Migration 0004: NEAR Intents delivery (`near-intents` over the
-- client-submitted `transaction-proof` asset transfer method).
--
-- Additive. No existing table, column, or constraint changes, so every 0.7.x
-- binary keeps working against a migrated database and there is no rollback
-- boundary: an older binary simply ignores the two new tables. Like 0002, the
-- one superset schema is applied to every instance database so the migration
-- checksum is identical across the fleet; on an instance that does not enable
-- the method both tables stay empty.
--
-- The service role needs SELECT and INSERT on `near_intents_consumptions` and
-- SELECT on `near_intents_destinations`. Privileges are provisioned outside
-- migrations (see docs/runbook.md); grant them before enabling the method.

-- Destination policy: the exact (origin asset, destination asset, recipient)
-- an API client may sell to. The counterpart of `api_client_payees` for this
-- method, whose `payTo` is a per-quote deposit address and so cannot carry
-- policy. Exact rows only; there is no wildcard value.
--
-- EVM values are stored lowercase (the canonical encoding of the method), and
-- the store looks rows up in the same form, so a row inserted by hand in
-- checksum casing fails here instead of silently never matching.
CREATE TABLE near_intents_destinations (
    client_id UUID NOT NULL REFERENCES api_clients(id) ON DELETE CASCADE,
    network TEXT NOT NULL,
    asset TEXT NOT NULL,
    destination_network TEXT NOT NULL,
    destination_asset TEXT NOT NULL,
    recipient TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (
        client_id,
        network,
        asset,
        destination_network,
        destination_asset,
        recipient
    ),
    CHECK (network <> destination_network),
    CHECK (network NOT LIKE 'eip155:%' OR asset = lower(asset)),
    CHECK (
        destination_network NOT LIKE 'eip155:%'
        OR (
            destination_asset = lower(destination_asset)
            AND recipient = lower(recipient)
        )
    )
);

-- Consumption store: one row per redeemed instrument (deposit address),
-- inserted by the single atomic claim that ends a successful settlement.
-- Nothing is written before that claim, so there is no nonterminal state to
-- reconcile and a crashed request leaves nothing behind.
--
-- `consumption_key` is `<network>:<payTo>` in canonical encoding, exactly as
-- the upstream `transaction-proof` specification defines it for `instrument`
-- mode. Its primary key is what makes an instrument single-use: of two
-- concurrent claims exactly one inserts.
--
-- `response_bytes` is the receipt returned for the claim. It is replayed only
-- to the same API client presenting the same payment identifier and request
-- (lost-response recovery). It never contains the operation token, which is
-- a bearer credential and is not stored anywhere.
--
-- `retain_until` is the earliest time a row may be removed: the credential's
-- expiry plus clock skew. Nothing removes rows automatically. Removing one
-- before `retain_until` would make its instrument redeemable again.
CREATE TABLE near_intents_consumptions (
    consumption_key TEXT PRIMARY KEY,
    api_client_id UUID NOT NULL REFERENCES api_clients(id),
    payment_identifier TEXT CHECK (
        payment_identifier IS NULL
        OR payment_identifier ~ '^[A-Za-z0-9_-]{16,128}$'
    ),
    request_fingerprint BYTEA NOT NULL CHECK (octet_length(request_fingerprint) = 32),
    network TEXT NOT NULL,
    origin_transaction TEXT NOT NULL,
    response_bytes BYTEA NOT NULL,
    credential_expires_at TIMESTAMPTZ NOT NULL,
    retain_until TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (left(consumption_key, length(network) + 1) = network || ':'),
    CHECK (length(consumption_key) > length(network) + 1),
    CHECK (retain_until >= credential_expires_at)
);

-- One payment identifier names one settlement per API client. The identifier
-- namespace of this method is independent of the `settlements` journal.
CREATE UNIQUE INDEX near_intents_consumptions_client_payment_identifier_idx
    ON near_intents_consumptions (api_client_id, payment_identifier)
    WHERE payment_identifier IS NOT NULL;

-- Supports an operator's retention review ("which rows are past retention").
CREATE INDEX near_intents_consumptions_retain_until_idx
    ON near_intents_consumptions (retain_until);
