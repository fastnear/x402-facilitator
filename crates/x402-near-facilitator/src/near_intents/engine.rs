//! The `/settle` flow of the `near-intents` delivery method.
//!
//! One entry point, [`NearIntents::settle`], serves both payloads of the
//! method. It decides everything it can from the request and the facilitator's
//! own keys before it reads anything external, and it records nothing until
//! the final atomic claim:
//!
//! | Step | Quote payload | Transfer payload |
//! |---|---|---|
//! | 1 | structure | structure |
//! | 2 | | payment-identifier replay |
//! | 3 | instance readiness | instance readiness |
//! | 4 | destination policy | destination policy |
//! | 5 | per-client quote limit | operation token (credential) |
//! | 6 | 1Click quote | origin transfer at confirmation depth |
//! | 7 | mint operation token | 1Click delivery status |
//! | 8 | | atomic claim, then receipt |
//!
//! Every external answer is either determinate or it is not. A determinate
//! answer becomes an x402 result. Anything else (an RPC error or disagreement,
//! a 1Click failure, an unexpected shape) is [`Outcome::Unavailable`]: the
//! caller answers a retryable `503` and no state has changed.
//!
//! An instance that is not ready to settle still replays a stored receipt,
//! exactly as the settlement journal does, and serves nothing else.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Utc};
use near_primitives::types::AccountId;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::oneclick::{
    Delivery, DeliveryClass, DeliveryState, OneClickClient, QuoteOutcome, QuoteParameters,
    StatusOutcome, asset_id,
};
use super::request::{
    self, BINDING_MODE, DELIVERY_METHOD, QuoteRound, Rejection, Round, TRANSFER_METHOD, Terms,
    TransferRound, positive_amount, reason,
};
use super::token::{TokenBinding, TokenKeys};
use crate::config::is_evm_address;
use crate::protocol::{SettleResponse, request_fingerprint};

/// Clock skew allowance added to a credential's expiry for retention.
pub const RETENTION_SKEW_SECONDS: u64 = 60;

const CONSUMPTION_HASH_DOMAIN: &[u8] = b"x402/near-intents/consumption/v1\0";

/// A destination asset this facilitator offers to deliver.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DestinationAsset {
    /// CAIP-2 destination network.
    pub network: String,
    /// The asset in the destination network's canonical encoding.
    pub asset: String,
}

/// The slippage tolerance range advertised to clients, in basis points.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SlippageBounds {
    pub min: u32,
    pub max: u32,
    pub default: u32,
}

/// Validated runtime settings of the method.
#[derive(Clone, Debug)]
pub struct Settings {
    /// The pinned origin network.
    pub network: String,
    /// The configured origin asset in canonical encoding.
    pub asset: String,
    /// Destination assets offered.
    pub destinations: Vec<DestinationAsset>,
    pub slippage: SlippageBounds,
    /// Accepted range of `paymentRequirements.maxTimeoutSeconds`, the deposit
    /// window a resource server may ask for.
    pub min_deposit_window_seconds: u64,
    pub max_deposit_window_seconds: u64,
    /// How long an operation token stays redeemable after the refund deadline.
    pub token_grace_seconds: u64,
    /// The least destination amount served, in atomic units.
    pub minimum_amount: u128,
    /// Quotes one API client may mint per minute.
    pub quotes_per_minute: u32,
    /// Optional 1Click referral tag.
    pub referral: Option<String>,
}

/// The exact destination policy row a request must match.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DestinationRoute<'a> {
    pub origin_network: &'a str,
    pub origin_asset: &'a str,
    pub destination_network: &'a str,
    pub destination_asset: &'a str,
    pub recipient: &'a str,
}

/// A stored receipt found by its payment identifier.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredReceipt {
    pub fingerprint: [u8; 32],
    pub response: Vec<u8>,
}

/// Everything the atomic claim records.
#[derive(Clone, Copy, Debug)]
pub struct Claim<'a> {
    /// `<network>:<payTo>`, the instrument's single-use key.
    pub consumption_key: &'a str,
    pub client: Uuid,
    pub payment_identifier: Option<&'a str>,
    pub fingerprint: &'a [u8; 32],
    pub network: &'a str,
    /// The origin transaction in canonical encoding.
    pub transaction: &'a str,
    /// The receipt to return, and to replay for the same payment identifier.
    pub response: &'a [u8],
    /// Unix seconds. The claim fails once the store's clock is past it.
    pub credential_expiry: u64,
    /// Unix seconds. The row must be kept at least this long.
    pub retain_until: u64,
}

/// The result of an atomic claim.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClaimOutcome {
    /// This request now owns the instrument.
    Claimed,
    /// The credential's window had passed on the store's clock.
    Expired,
    /// The instrument was redeemed before.
    Duplicate,
    /// The instrument was redeemed before by this same request.
    Replay(Vec<u8>),
    /// The payment identifier belongs to a different request.
    IdentifierConflict,
}

/// The durable store could not answer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("the near-intents ledger is unavailable")]
pub struct LedgerUnavailable;

/// The durable policy and consumption store.
pub trait Ledger: Sync {
    /// Whether `client` may sell to exactly this destination.
    fn destination_allowed(
        &self,
        client: Uuid,
        route: &DestinationRoute<'_>,
    ) -> impl Future<Output = Result<bool, LedgerUnavailable>> + Send;

    /// The receipt stored under `client`'s payment identifier, if any.
    fn find_receipt(
        &self,
        client: Uuid,
        payment_identifier: &str,
    ) -> impl Future<Output = Result<Option<StoredReceipt>, LedgerUnavailable>> + Send;

    /// Insert the consumption key if it is new and the credential window is
    /// still open on the store's clock, as one atomic step.
    fn claim(
        &self,
        claim: &Claim<'_>,
    ) -> impl Future<Output = Result<ClaimOutcome, LedgerUnavailable>> + Send;
}

/// What the origin network says about a presented transaction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OriginTransfer {
    /// No reader has the transaction.
    NotFound,
    /// Known, but not yet agreed at the required confirmation depth.
    Pending,
    /// The transaction reverted.
    Reverted,
    /// It succeeded without a transfer of the asset to the deposit address.
    NoMatchingTransfer,
    /// Its transfer to the deposit address is below the quoted amount.
    InsufficientValue,
    /// A covering transfer is final under the confirmation policy.
    Confirmed {
        /// The account the transfer debited.
        payer: String,
    },
}

/// The origin network could not be read conclusively.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("origin network evidence is unavailable")]
pub struct OriginUnavailable;

/// Read access to the origin network.
pub trait OriginReader: Sync {
    /// Find a transfer of the configured asset to `pay_to` of at least
    /// `minimum_value` in `transaction`, at the required depth.
    fn observe_transfer(
        &self,
        transaction: &str,
        pay_to: &str,
        minimum_value: u128,
    ) -> impl Future<Output = Result<OriginTransfer, OriginUnavailable>> + Send;
}

/// Who is asking, when, and whether this instance may settle right now.
#[derive(Clone, Copy, Debug)]
pub struct Caller<'a> {
    /// The authenticated API client.
    pub client: Uuid,
    /// The payment identifier the HTTP boundary extracted, if any.
    pub payment_identifier: Option<&'a str>,
    /// The facilitator's clock.
    pub now: DateTime<Utc>,
    /// Whether the instance is ready to settle. When it is not, a stored
    /// receipt is still replayed and every other request is unavailable.
    pub accepting: bool,
}

/// How the HTTP boundary must answer.
#[derive(Clone, Debug)]
pub enum Outcome {
    /// An x402 result: `200` with this body.
    Protocol(SettleResponse),
    /// The stored receipt of a repeated payment identifier: `200`.
    Replay(Vec<u8>),
    /// The payment identifier was used for a different request: `409`.
    IdentifierConflict,
    /// The client minted too many quotes this minute: `429`.
    RateLimited,
    /// Evidence is indeterminate or a dependency is down: retryable `503`.
    Unavailable {
        code: &'static str,
        message: &'static str,
    },
}

/// One `/settle` answer with bounded labels for metrics.
#[derive(Clone, Debug)]
pub struct Settlement {
    pub outcome: Outcome,
    /// `quote`, `transfer`, or `request` when the structure check failed.
    pub round: &'static str,
    /// An x402 reason code or a fixed word. Never request data.
    pub result: &'static str,
}

impl Settlement {
    const fn unavailable(round: &'static str, code: &'static str, message: &'static str) -> Self {
        Self {
            outcome: Outcome::Unavailable { code, message },
            round,
            result: code,
        }
    }
}

const DATABASE_UNAVAILABLE: (&str, &str) = (
    "database_unavailable",
    "the settlement journal is temporarily unavailable",
);
const ORIGIN_UNAVAILABLE: (&str, &str) = (
    "rpc_unavailable",
    "origin network evidence is temporarily unavailable",
);
const ONECLICK_UNAVAILABLE: (&str, &str) = (
    "near_intents_unavailable",
    "the NEAR Intents service is temporarily unavailable",
);
const INTERNAL_UNAVAILABLE: (&str, &str) = (
    "settlement_unavailable",
    "settlement is temporarily unavailable",
);

#[derive(Debug)]
struct QuoteLimiter {
    per_minute: u32,
    windows: Mutex<HashMap<Uuid, (u64, u32)>>,
}

impl QuoteLimiter {
    /// Entries kept before stale windows are swept.
    const SWEEP_AT: usize = 4096;

    fn allow(&self, client: Uuid, now_unix: u64) -> bool {
        let minute = now_unix / 60;
        let mut windows = self.windows.lock().unwrap_or_else(PoisonError::into_inner);
        if windows.len() >= Self::SWEEP_AT {
            windows.retain(|_, (window, _)| *window == minute);
        }
        let entry = windows.entry(client).or_insert((minute, 0));
        if entry.0 != minute {
            *entry = (minute, 0);
        }
        if entry.1 >= self.per_minute {
            return false;
        }
        entry.1 += 1;
        true
    }
}

struct Route<'a> {
    origin_asset_id: &'static str,
    destination_asset_id: &'static str,
    policy: DestinationRoute<'a>,
}

/// The `near-intents` delivery method.
#[allow(missing_debug_implementations)]
pub struct NearIntents {
    settings: Settings,
    keys: TokenKeys,
    oneclick: OneClickClient,
    quotes: QuoteLimiter,
}

impl NearIntents {
    #[must_use]
    pub fn new(settings: Settings, keys: TokenKeys, oneclick: OneClickClient) -> Self {
        let quotes = QuoteLimiter {
            per_minute: settings.quotes_per_minute,
            windows: Mutex::new(HashMap::new()),
        };
        Self {
            settings,
            keys,
            oneclick,
            quotes,
        }
    }

    /// The method's settings.
    #[must_use]
    pub const fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The `extra` of this facilitator's `/supported` kind for the origin
    /// network: the binding modes of `transaction-proof` it serves and the
    /// slippage range of `near-intents`.
    #[must_use]
    pub fn supported_extra(&self) -> Value {
        json!({
            TRANSFER_METHOD: { "bindingModes": [BINDING_MODE] },
            DELIVERY_METHOD: {
                "slippageTolerance": {
                    "min": self.settings.slippage.min,
                    "max": self.settings.slippage.max,
                    "default": self.settings.slippage.default,
                },
            },
        })
    }

    fn rejected(&self, round: &'static str, rejection: Rejection) -> Settlement {
        Settlement {
            outcome: Outcome::Protocol(SettleResponse::failure(
                rejection.reason,
                Some(rejection.message.to_owned()),
                None,
                String::new(),
                self.settings.network.clone(),
            )),
            round,
            result: rejection.reason,
        }
    }

    /// Check the terms against this facilitator's configuration and resolve
    /// the 1Click asset identifiers.
    fn route<'a>(&'a self, terms: &'a Terms<'a>) -> Result<Route<'a>, Rejection> {
        let invalid = |message| Rejection::new(reason::INVALID_PAYMENT_REQUIREMENTS, message);
        if terms.network != self.settings.network || terms.asset != self.settings.asset {
            return Err(invalid(
                "the origin network or asset is not the one this facilitator serves",
            ));
        }
        if terms.max_timeout_seconds < self.settings.min_deposit_window_seconds
            || terms.max_timeout_seconds > self.settings.max_deposit_window_seconds
        {
            return Err(invalid(
                "maxTimeoutSeconds is outside the deposit window this facilitator quotes",
            ));
        }
        let destination = &terms.destination;
        let offered = self.settings.destinations.iter().any(|offered| {
            offered.network == destination.network && offered.asset == destination.asset
        });
        if !offered {
            return Err(invalid(
                "the destination network or asset is not offered by this facilitator",
            ));
        }
        let recipient_is_valid = if destination.network.starts_with("near:") {
            destination.recipient.parse::<AccountId>().is_ok()
        } else if destination.network.starts_with("eip155:") {
            is_evm_address(destination.recipient)
        } else {
            false
        };
        if !recipient_is_valid {
            return Err(invalid(
                "destination.recipient is not a valid account on the destination network",
            ));
        }
        if positive_amount(destination.amount)
            .is_none_or(|amount| amount < self.settings.minimum_amount)
        {
            return Err(Rejection::new(
                reason::AMOUNT_BELOW_MINIMUM,
                "destination.amount is below this facilitator's minimum",
            ));
        }
        let (Some(origin_asset_id), Some(destination_asset_id)) = (
            asset_id(&self.settings.network, &self.settings.asset),
            asset_id(destination.network, destination.asset),
        ) else {
            return Err(invalid(
                "the asset pair has no NEAR Intents mapping on this facilitator",
            ));
        };
        Ok(Route {
            origin_asset_id,
            destination_asset_id,
            policy: DestinationRoute {
                origin_network: &self.settings.network,
                origin_asset: &self.settings.asset,
                destination_network: destination.network,
                destination_asset: destination.asset,
                recipient: destination.recipient,
            },
        })
    }

    /// Serve one `/settle` request of this method for an authenticated client.
    ///
    /// `request` is the canonical v2 request the HTTP boundary accepted.
    pub async fn settle<L: Ledger, R: OriginReader>(
        &self,
        ledger: &L,
        reader: &R,
        caller: &Caller<'_>,
        request: &Value,
    ) -> Settlement {
        let round = match request::parse(request) {
            Ok(round) => round,
            Err(rejection) => return self.rejected("request", rejection),
        };
        let Ok(now_unix) = u64::try_from(caller.now.timestamp()) else {
            let (code, message) = INTERNAL_UNAVAILABLE;
            return Settlement::unavailable("request", code, message);
        };
        match round {
            Round::Quote(quote) => self.quote(ledger, caller, &quote, now_unix).await,
            Round::Transfer(transfer) => {
                self.transfer(ledger, reader, caller, request, &transfer, now_unix)
                    .await
            }
        }
    }

    // One ordered pass over the quote steps: a request is admitted in full
    // before the one call that allocates a deposit address.
    #[allow(clippy::too_many_lines)]
    async fn quote<L: Ledger>(
        &self,
        ledger: &L,
        caller: &Caller<'_>,
        round: &QuoteRound<'_>,
        now_unix: u64,
    ) -> Settlement {
        const ROUND: &str = "quote";
        let client = caller.client;
        let terms = &round.terms;
        let route = match self.route(terms) {
            Ok(route) => route,
            Err(rejection) => return self.rejected(ROUND, rejection),
        };
        if !caller.accepting {
            let (code, message) = INTERNAL_UNAVAILABLE;
            return Settlement::unavailable(ROUND, code, message);
        }
        match ledger.destination_allowed(client, &route.policy).await {
            Ok(true) => {}
            Ok(false) => {
                return self.rejected(
                    ROUND,
                    Rejection::new(
                        reason::PAYEE_NOT_ALLOWED,
                        "this API client is not permitted to sell to that destination",
                    ),
                );
            }
            Err(LedgerUnavailable) => {
                let (code, message) = DATABASE_UNAVAILABLE;
                return Settlement::unavailable(ROUND, code, message);
            }
        }
        // Every quote allocates a live deposit address, so the limit is taken
        // only once a request is known to be one this facilitator would quote.
        if !self.quotes.allow(client, now_unix) {
            return Settlement {
                outcome: Outcome::RateLimited,
                round: ROUND,
                result: "rate_limited",
            };
        }
        let deadline_unix = now_unix.saturating_add(terms.max_timeout_seconds);
        let expiry = deadline_unix.saturating_add(self.settings.token_grace_seconds);
        let Some(deadline) = i64::try_from(deadline_unix)
            .ok()
            .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
        else {
            let (code, message) = INTERNAL_UNAVAILABLE;
            return Settlement::unavailable(ROUND, code, message);
        };
        let slippage = &self.settings.slippage;
        let parameters = QuoteParameters {
            origin_asset: route.origin_asset_id,
            destination_asset: route.destination_asset_id,
            amount: terms.destination.amount,
            recipient: terms.destination.recipient,
            refund_to: round.refund_to,
            slippage_tolerance_bps: round.slippage_tolerance.map_or(slippage.default, |chosen| {
                chosen.clamp(slippage.min, slippage.max)
            }),
            deadline,
            referral: self.settings.referral.as_deref(),
        };
        let quote = match self.oneclick.quote(&parameters).await {
            Ok(QuoteOutcome::Quoted(quote)) => quote,
            Ok(QuoteOutcome::Unavailable) => {
                return self.rejected(
                    ROUND,
                    Rejection::new(
                        reason::QUOTE_UNAVAILABLE,
                        "NEAR Intents has no quote for these terms",
                    ),
                );
            }
            Err(error) => {
                tracing::warn!(reason = error.label(), "1Click quote request failed");
                let (code, message) = ONECLICK_UNAVAILABLE;
                return Settlement::unavailable(ROUND, code, message);
            }
        };
        // A deposit address that is not an address on the origin network can
        // never be paid or redeemed. It is never served.
        if !request::is_usable_evm_address(&quote.deposit_address) {
            tracing::warn!(reason = "deposit_address", "1Click quote was not usable");
            let (code, message) = ONECLICK_UNAVAILABLE;
            return Settlement::unavailable(ROUND, code, message);
        }
        let binding = TokenBinding {
            network: &self.settings.network,
            pay_to: &quote.deposit_address.to_ascii_lowercase(),
            deposit_memo: "",
            asset: &self.settings.asset,
            amount: &quote.amount_in,
            request_hash: terms.request_hash,
            resource: terms.resource,
            destination: terms.destination.raw,
        };
        let Ok(operation_token) = self.keys.mint(&binding, expiry) else {
            let (code, message) = INTERNAL_UNAVAILABLE;
            return Settlement::unavailable(ROUND, code, message);
        };
        let response = SettleResponse::failure(
            reason::REQUIREMENTS_UNRESOLVED,
            None,
            None,
            String::new(),
            self.settings.network.clone(),
        )
        .with_extra(json!({
            "depositAddress": quote.deposit_address,
            "amountIn": quote.amount_in,
            "refundDeadline": parameters.deadline_text(),
            "operationToken": operation_token,
        }));
        Settlement {
            outcome: Outcome::Protocol(response),
            round: ROUND,
            result: "quoted",
        }
    }

    // One ordered pass over the method's settlement steps; splitting it would
    // hide the order the steps must keep.
    #[allow(clippy::too_many_lines)]
    async fn transfer<L: Ledger, R: OriginReader>(
        &self,
        ledger: &L,
        reader: &R,
        caller: &Caller<'_>,
        request: &Value,
        round: &TransferRound<'_>,
        now_unix: u64,
    ) -> Settlement {
        const ROUND: &str = "transfer";
        let client = caller.client;
        let payment_identifier = caller.payment_identifier;
        let terms = &round.terms;
        let consumption_key = round.consumption_key();
        let mut hasher = Sha256::new();
        hasher.update(CONSUMPTION_HASH_DOMAIN);
        hasher.update(consumption_key.as_bytes());
        let consumption_hash: [u8; 32] = hasher.finalize().into();
        let Ok(fingerprint) = request_fingerprint(request, &consumption_hash) else {
            return self.rejected(
                ROUND,
                Rejection::new(reason::PAYLOAD, "the request cannot be canonicalized"),
            );
        };

        // Lost-response recovery: the same identifier with the same request
        // gets the stored receipt, whatever has expired since.
        if let Some(identifier) = payment_identifier {
            match ledger.find_receipt(client, identifier).await {
                Ok(Some(stored)) if stored.fingerprint == fingerprint => {
                    return Settlement {
                        outcome: Outcome::Replay(stored.response),
                        round: ROUND,
                        result: "replayed",
                    };
                }
                Ok(Some(_)) => {
                    return Settlement {
                        outcome: Outcome::IdentifierConflict,
                        round: ROUND,
                        result: "payment_identifier_conflict",
                    };
                }
                Ok(None) => {}
                Err(LedgerUnavailable) => {
                    let (code, message) = DATABASE_UNAVAILABLE;
                    return Settlement::unavailable(ROUND, code, message);
                }
            }
        }
        // Current limits govern new settlements, never retrieval of an
        // already committed receipt after a configuration change.
        let route = match self.route(terms) {
            Ok(route) => route,
            Err(rejection) => return self.rejected(ROUND, rejection),
        };
        if !caller.accepting {
            let (code, message) = INTERNAL_UNAVAILABLE;
            return Settlement::unavailable(ROUND, code, message);
        }
        match ledger.destination_allowed(client, &route.policy).await {
            Ok(true) => {}
            Ok(false) => {
                return self.rejected(
                    ROUND,
                    Rejection::new(
                        reason::PAYEE_NOT_ALLOWED,
                        "this API client is not permitted to sell to that destination",
                    ),
                );
            }
            Err(LedgerUnavailable) => {
                let (code, message) = DATABASE_UNAVAILABLE;
                return Settlement::unavailable(ROUND, code, message);
            }
        }

        // Credential: the token must have been minted by this facilitator for
        // exactly this instrument, amount, resource and destination. The
        // instrument and amount come from the client; everything else from
        // the resource server's own entry.
        let binding = TokenBinding {
            network: &self.settings.network,
            pay_to: &round.pay_to,
            deposit_memo: "",
            asset: &self.settings.asset,
            amount: round.amount,
            request_hash: terms.request_hash,
            resource: terms.resource,
            destination: terms.destination.raw,
        };
        let Ok(expiry) = self.keys.verify(round.operation_token, &binding, now_unix) else {
            return self.rejected(
                ROUND,
                Rejection::new(
                    reason::CREDENTIAL,
                    "the operation token is missing, expired, or does not bind this instrument and terms",
                ),
            );
        };

        // Transaction and finality on the origin network.
        let payer = match reader
            .observe_transfer(&round.transaction, &round.pay_to, round.minimum_value)
            .await
        {
            Ok(OriginTransfer::Confirmed { payer }) => payer,
            Ok(OriginTransfer::Pending) => return self.pending(round, None),
            Ok(OriginTransfer::NotFound) => {
                return self.rejected(
                    ROUND,
                    Rejection::new(
                        reason::TRANSACTION_NOT_FOUND,
                        "the transaction is not known on the origin network",
                    ),
                );
            }
            Ok(OriginTransfer::Reverted) => {
                return self.rejected(
                    ROUND,
                    Rejection::new(
                        reason::TRANSACTION_FAILED,
                        "the transaction did not succeed on the origin network",
                    ),
                );
            }
            Ok(OriginTransfer::NoMatchingTransfer) => {
                return self.rejected(
                    ROUND,
                    Rejection::new(
                        reason::TRANSFER_MISMATCH,
                        "the transaction has no transfer of the asset to the deposit address",
                    ),
                );
            }
            Ok(OriginTransfer::InsufficientValue) => {
                return self.rejected(
                    ROUND,
                    Rejection::new(
                        reason::INSUFFICIENT_AMOUNT,
                        "the transfer to the deposit address is below the quoted amount",
                    ),
                );
            }
            Err(OriginUnavailable) => {
                let (code, message) = ORIGIN_UNAVAILABLE;
                return Settlement::unavailable(ROUND, code, message);
            }
        };

        // Delivery: the merchant is paid only when 1Click says so.
        let delivery = match self.oneclick.status(round.pay_to_wire).await {
            Ok(StatusOutcome::Found(delivery)) => delivery,
            Ok(StatusOutcome::UnknownDeposit) => {
                // The token proves this facilitator quoted the address, so
                // "unknown" is not a determinate answer about the payment.
                tracing::warn!(reason = "unknown_deposit", "1Click status was not usable");
                let (code, message) = ONECLICK_UNAVAILABLE;
                return Settlement::unavailable(ROUND, code, message);
            }
            Err(error) => {
                tracing::warn!(reason = error.label(), "1Click status request failed");
                let (code, message) = ONECLICK_UNAVAILABLE;
                return Settlement::unavailable(ROUND, code, message);
            }
        };
        if !delivery
            .terms
            .deposit_address
            .eq_ignore_ascii_case(&round.pay_to)
            || delivery.terms.amount_in != round.amount
        {
            tracing::warn!(reason = "other_deposit", "1Click status was not usable");
            let (code, message) = ONECLICK_UNAVAILABLE;
            return Settlement::unavailable(ROUND, code, message);
        }
        if !delivery_matches(&delivery, &route, terms) {
            return self.rejected(
                ROUND,
                Rejection::new(
                    reason::QUOTE_MISMATCH,
                    "the quote NEAR Intents holds for this deposit address does not match the destination terms",
                ),
            );
        }
        match delivery.state.class() {
            DeliveryClass::Delivered => {}
            DeliveryClass::Pending => {
                if delivery.state == DeliveryState::PendingDeposit {
                    // The deposit is final here and 1Click has not seen it
                    // yet. Point it at the transaction; the hint is optional.
                    if let Err(error) = self
                        .oneclick
                        .submit_deposit(round.transaction_id, round.pay_to_wire)
                        .await
                    {
                        tracing::debug!(reason = error.label(), "1Click deposit hint failed");
                    }
                }
                return self.pending(round, Some(delivery.state));
            }
            DeliveryClass::Failed => {
                let response = SettleResponse::failure(
                    reason::PAYMENT_FAILED,
                    Some("NEAR Intents did not deliver; extra.status tells whether the deposit was returned".to_owned()),
                    None,
                    String::new(),
                    self.settings.network.clone(),
                )
                .with_extra(json!({
                    "status": delivery.state.wire(),
                    "refundTo": delivery.terms.refund_to,
                }));
                return Settlement {
                    outcome: Outcome::Protocol(response),
                    round: ROUND,
                    result: reason::PAYMENT_FAILED,
                };
            }
        }

        // Claim: the only write. It re-checks the window against the store's
        // clock and inserts the consumption key in one atomic step.
        let mut extra = Map::new();
        extra.insert(
            "destinationNetwork".to_owned(),
            Value::String(terms.destination.network.to_owned()),
        );
        if let Some(hash) = &delivery.destination_transaction {
            extra.insert("destinationTxHash".to_owned(), Value::String(hash.clone()));
        }
        extra.insert(
            "destinationAmount".to_owned(),
            Value::String(terms.destination.amount.to_owned()),
        );
        let receipt = SettleResponse::success(
            payer,
            round.transaction_id.to_owned(),
            self.settings.network.clone(),
        )
        .with_amount(round.amount)
        .with_extra(Value::Object(extra));
        let Ok(receipt_bytes) = serde_json::to_vec(&receipt) else {
            let (code, message) = INTERNAL_UNAVAILABLE;
            return Settlement::unavailable(ROUND, code, message);
        };
        let claim = Claim {
            consumption_key: &consumption_key,
            client,
            payment_identifier,
            fingerprint: &fingerprint,
            network: &self.settings.network,
            transaction: &round.transaction,
            response: &receipt_bytes,
            credential_expiry: expiry,
            retain_until: expiry.saturating_add(RETENTION_SKEW_SECONDS),
        };
        match ledger.claim(&claim).await {
            Ok(ClaimOutcome::Claimed) => Settlement {
                outcome: Outcome::Protocol(receipt),
                round: ROUND,
                result: "settled",
            },
            Ok(ClaimOutcome::Replay(response)) => Settlement {
                outcome: Outcome::Replay(response),
                round: ROUND,
                result: "replayed",
            },
            Ok(ClaimOutcome::Duplicate) => self.rejected(
                ROUND,
                Rejection::new(
                    reason::DUPLICATE_SETTLEMENT,
                    "this deposit address was already redeemed for a request",
                ),
            ),
            Ok(ClaimOutcome::Expired) => self.rejected(
                ROUND,
                Rejection::new(
                    reason::CREDENTIAL,
                    "the operation token expired before the settlement could be claimed",
                ),
            ),
            Ok(ClaimOutcome::IdentifierConflict) => Settlement {
                outcome: Outcome::IdentifierConflict,
                round: ROUND,
                result: "payment_identifier_conflict",
            },
            Err(LedgerUnavailable) => {
                let (code, message) = DATABASE_UNAVAILABLE;
                Settlement::unavailable(ROUND, code, message)
            }
        }
    }

    /// `settlement_pending`: nothing has failed, and nothing is recorded. The
    /// client retries with the same quoted entry.
    fn pending(&self, round: &TransferRound<'_>, status: Option<DeliveryState>) -> Settlement {
        let response = SettleResponse::failure(
            reason::SETTLEMENT_PENDING,
            None,
            None,
            round.transaction_id.to_owned(),
            self.settings.network.clone(),
        );
        let response = match status {
            Some(status) => response.with_extra(json!({ "status": status.wire() })),
            None => response,
        };
        Settlement {
            outcome: Outcome::Protocol(response),
            round: "transfer",
            result: reason::SETTLEMENT_PENDING,
        }
    }
}

/// Whether the quote 1Click holds for the deposit address is the swap the
/// resource server's destination terms describe.
fn delivery_matches(delivery: &Delivery, route: &Route<'_>, terms: &Terms<'_>) -> bool {
    let held = &delivery.terms;
    held.swap_type == "EXACT_OUTPUT"
        && held.origin_asset == route.origin_asset_id
        && held.destination_asset == route.destination_asset_id
        && held.recipient == terms.destination.recipient
        && positive_amount(&held.amount)
            .is_some_and(|amount| Some(amount) == positive_amount(terms.destination.amount))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::super::request::tests::{
        DEPOSIT, DESTINATION_ASSET, REFUND_TO, RESOURCE, TRANSACTION, quote_request,
        transfer_request,
    };
    use super::super::testkit::{
        Call, MemoryLedger, MockOneClick, QuoteScript, ScriptedReader, StatusScript, engine, now,
        settings,
    };
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PAYER: &str = "0x2527D02599Ba641c19Fea793Cd0f9A6e8457c317";

    fn client() -> Uuid {
        Uuid::from_u128(1)
    }

    fn caller(client: Uuid, payment_identifier: Option<&str>, now: DateTime<Utc>) -> Caller<'_> {
        Caller {
            client,
            payment_identifier,
            now,
            accepting: true,
        }
    }

    fn protocol(settlement: &Settlement) -> Result<Value, Box<dyn std::error::Error>> {
        match &settlement.outcome {
            Outcome::Protocol(response) => Ok(serde_json::to_value(response)?),
            other => Err(format!("expected a protocol response, got {other:?}").into()),
        }
    }

    fn reason_of(settlement: &Settlement) -> Option<String> {
        protocol(settlement)
            .ok()
            .and_then(|value| value["errorReason"].as_str().map(ToOwned::to_owned))
    }

    fn is_unavailable(settlement: &Settlement, expected: &str) -> bool {
        matches!(settlement.outcome, Outcome::Unavailable { code, .. } if code == expected)
    }

    struct Fixture {
        engine: NearIntents,
        mock: MockOneClick,
        ledger: MemoryLedger,
        reader: ScriptedReader,
    }

    impl Fixture {
        async fn start() -> Result<Self, Box<dyn std::error::Error>> {
            Self::with_settings(settings()).await
        }

        async fn with_settings(settings: Settings) -> Result<Self, Box<dyn std::error::Error>> {
            let mock = MockOneClick::default();
            let engine = engine(settings, &mock).await?;
            let ledger = MemoryLedger::default();
            ledger.allow(client(), "near:mainnet", DESTINATION_ASSET, "merchant.near");
            ledger.clock.store(now_unix(), Ordering::SeqCst);
            Ok(Self {
                engine,
                mock,
                ledger,
                reader: ScriptedReader::confirmed(PAYER),
            })
        }

        async fn settle(&self, request: &Value) -> Settlement {
            self.settle_at(request, None, now()).await
        }

        async fn settle_at(
            &self,
            request: &Value,
            identifier: Option<&str>,
            at: DateTime<Utc>,
        ) -> Settlement {
            self.settle_as(&caller(client(), identifier, at), request)
                .await
        }

        async fn settle_as(&self, caller: &Caller<'_>, request: &Value) -> Settlement {
            self.engine
                .settle(&self.ledger, &self.reader, caller, request)
                .await
        }

        /// Mint a quote and build the transfer request that redeems it.
        async fn quoted_transfer(&self) -> Result<Value, Box<dyn std::error::Error>> {
            let quoted = protocol(&self.settle(&quote_request()).await)?;
            let mut request = transfer_request(
                quoted["extra"]["operationToken"]
                    .as_str()
                    .ok_or("no operation token")?,
            );
            let accepted = &mut request["paymentPayload"]["accepted"];
            accepted["payTo"] = quoted["extra"]["depositAddress"].clone();
            accepted["amount"] = quoted["extra"]["amountIn"].clone();
            accepted["extra"]["refundDeadline"] = quoted["extra"]["refundDeadline"].clone();
            Ok(request)
        }
    }

    fn now_unix() -> u64 {
        u64::try_from(now().timestamp()).unwrap_or_default()
    }

    #[tokio::test]
    async fn a_quote_resolves_the_requirements_and_binds_a_token() -> TestResult {
        let fixture = Fixture::start().await?;
        let settlement = fixture.settle(&quote_request()).await;
        assert_eq!((settlement.round, settlement.result), ("quote", "quoted"));
        let response = protocol(&settlement)?;
        assert_eq!(response["success"], false);
        assert_eq!(response["errorReason"], "requirements_unresolved");
        assert_eq!(response["network"], "eip155:8453");
        assert_eq!(response["transaction"], "");
        assert_eq!(response["extra"]["depositAddress"], DEPOSIT);
        assert_eq!(response["extra"]["amountIn"], "1005333");
        // now + maxTimeoutSeconds, to whole seconds.
        assert_eq!(response["extra"]["refundDeadline"], "2026-09-23T10:10:00Z");
        assert!(response["extra"].get("depositMemo").is_none());
        assert_eq!(
            response["extra"].as_object().map(serde_json::Map::len),
            Some(4)
        );

        // The token is `<keyId>.<refund deadline + grace>.<mac>`.
        let token = response["extra"]["operationToken"]
            .as_str()
            .ok_or("token")?;
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "k1");
        assert_eq!(parts[1], (now_unix() + 300 + 86_400).to_string());

        // 1Click was asked for exactly the server's destination terms.
        let calls = fixture.mock.calls();
        let [Call::Quote(body)] = calls.as_slice() else {
            return Err("expected exactly one quote call".into());
        };
        assert_eq!(body["dry"], false);
        assert_eq!(body["swapType"], "EXACT_OUTPUT");
        assert_eq!(body["depositType"], "ORIGIN_CHAIN");
        assert_eq!(body["depositMode"], "SIMPLE");
        assert_eq!(body["refundType"], "ORIGIN_CHAIN");
        assert_eq!(body["recipientType"], "DESTINATION_CHAIN");
        assert_eq!(
            body["originAsset"],
            "nep141:base-0x833589fcd6edb6e08f4c7c32d4f71b54bda02913.omft.near"
        );
        assert_eq!(
            body["destinationAsset"],
            "nep141:17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1"
        );
        assert_eq!(body["amount"], "1000000");
        assert_eq!(body["recipient"], "merchant.near");
        assert_eq!(body["refundTo"], REFUND_TO);
        assert_eq!(body["slippageTolerance"], 50);
        assert_eq!(body["deadline"], "2026-09-23T10:10:00Z");
        assert!(fixture.ledger.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn slippage_is_clamped_into_the_advertised_range() -> TestResult {
        let fixture = Fixture::start().await?;
        for (chosen, sent) in [
            (Some(json!(1)), 10),
            (Some(json!(5000)), 300),
            (Some(json!(125)), 125),
            (None, 100),
        ] {
            let mut request = quote_request();
            let payload = request["paymentPayload"]["payload"]
                .as_object_mut()
                .ok_or("payload")?;
            match chosen {
                Some(value) => payload.insert("slippageTolerance".to_owned(), value),
                None => payload.remove("slippageTolerance"),
            };
            fixture.mock.clear_calls();
            assert_eq!(fixture.settle(&request).await.result, "quoted");
            let calls = fixture.mock.calls();
            let [Call::Quote(body)] = calls.as_slice() else {
                return Err("expected exactly one quote call".into());
            };
            assert_eq!(body["slippageTolerance"], sent);
        }
        Ok(())
    }

    #[tokio::test]
    async fn quotes_are_refused_before_one_click_is_asked() -> TestResult {
        let fixture = Fixture::start().await?;
        let set = |pointer: &str, value: Value| {
            let mut request = quote_request();
            if let Some(target) = request.pointer_mut(pointer) {
                *target = value;
            }
            request
        };
        let destination = "/paymentRequirements/extra/destination";
        for (request, expected) in [
            (
                set(&format!("{destination}/recipient"), json!("other.near")),
                "payee_not_allowed",
            ),
            (
                set(
                    &format!("{destination}/recipient"),
                    json!("Not A Near Account"),
                ),
                "invalid_payment_requirements",
            ),
            (
                set(&format!("{destination}/network"), json!("near:testnet")),
                "invalid_payment_requirements",
            ),
            (
                set(
                    &format!("{destination}/asset"),
                    json!("usdt.tether-token.near"),
                ),
                "invalid_payment_requirements",
            ),
            (
                set(&format!("{destination}/amount"), json!("999")),
                "amount_below_minimum",
            ),
            (
                set("/paymentRequirements/maxTimeoutSeconds", json!(59)),
                "invalid_payment_requirements",
            ),
            (
                set("/paymentRequirements/maxTimeoutSeconds", json!(3601)),
                "invalid_payment_requirements",
            ),
            (
                set("/paymentPayload/payload/refundTo", json!("merchant.near")),
                "invalid_exact_near_intents_quote_request",
            ),
        ] {
            let settlement = fixture.settle(&request).await;
            assert_eq!(reason_of(&settlement).as_deref(), Some(expected));
            assert_eq!(settlement.result, expected);
        }
        // Another client has no destination policy at all.
        let stranger = fixture
            .settle_as(&caller(Uuid::from_u128(2), None, now()), &quote_request())
            .await;
        assert_eq!(reason_of(&stranger).as_deref(), Some("payee_not_allowed"));
        assert_eq!(fixture.mock.calls(), []);
        Ok(())
    }

    #[tokio::test]
    async fn quote_minting_is_limited_per_client_per_minute() -> TestResult {
        let mut settings = settings();
        settings.quotes_per_minute = 2;
        let fixture = Fixture::with_settings(settings).await?;
        fixture.ledger.allow(
            Uuid::from_u128(2),
            "near:mainnet",
            DESTINATION_ASSET,
            "merchant.near",
        );
        assert_eq!(fixture.settle(&quote_request()).await.result, "quoted");
        assert_eq!(fixture.settle(&quote_request()).await.result, "quoted");
        let limited = fixture.settle(&quote_request()).await;
        assert!(matches!(limited.outcome, Outcome::RateLimited));
        assert_eq!(fixture.mock.calls().len(), 2);

        // The limit is per client, and a refused request spends none of it.
        let other = fixture
            .settle_as(&caller(Uuid::from_u128(2), None, now()), &quote_request())
            .await;
        assert_eq!(other.result, "quoted");

        // And it is per minute.
        let later = now() + chrono::Duration::seconds(60);
        assert_eq!(
            fixture
                .settle_at(&quote_request(), None, later)
                .await
                .result,
            "quoted"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_quote_one_click_cannot_give_is_a_protocol_answer() -> TestResult {
        let fixture = Fixture::start().await?;
        fixture.mock.set_quote(QuoteScript::Status(400));
        let response = protocol(&fixture.settle(&quote_request()).await)?;
        assert_eq!(
            response["errorReason"],
            "invalid_exact_near_intents_quote_unavailable"
        );
        assert_eq!(response["transaction"], "");
        assert_eq!(response["success"], false);
        assert!(response.get("extra").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn an_unusable_quote_answer_is_unavailable_and_mints_nothing() -> TestResult {
        let fixture = Fixture::start().await?;
        for script in [
            QuoteScript::Status(500),
            QuoteScript::Status(401),
            QuoteScript::Status(429),
            QuoteScript::OtherRecipient,
            QuoteScript::Quote {
                deposit_address: "0x0000000000000000000000000000000000000000",
                amount_in: "1005333",
            },
            QuoteScript::Quote {
                deposit_address: "bc1q873cxltdc560dth6tpwqpehq9uvhxxcdgwnmnw",
                amount_in: "1005333",
            },
            QuoteScript::Quote {
                deposit_address: DEPOSIT,
                amount_in: "0",
            },
            QuoteScript::WithMemo,
        ] {
            fixture.mock.set_quote(script);
            let settlement = fixture.settle(&quote_request()).await;
            assert!(is_unavailable(&settlement, "near_intents_unavailable"));
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_required_quote_signature_is_enforced() -> TestResult {
        let mock = MockOneClick::signing();
        let ledger = MemoryLedger::default();
        ledger.allow(client(), "near:mainnet", DESTINATION_ASSET, "merchant.near");
        let reader = ScriptedReader::confirmed(PAYER);
        let engine = engine(settings(), &mock).await?;
        let asking = caller(client(), None, now());
        let signed = engine
            .settle(&ledger, &reader, &asking, &quote_request())
            .await;
        assert_eq!(signed.result, "quoted");

        mock.corrupt_signatures();
        let forged = engine
            .settle(&ledger, &reader, &asking, &quote_request())
            .await;
        assert!(is_unavailable(&forged, "near_intents_unavailable"));
        Ok(())
    }

    #[tokio::test]
    async fn a_deposit_settles_once_delivery_is_confirmed() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;

        // The transfer is not at depth yet: pending, and nothing else is asked.
        fixture.mock.clear_calls();
        fixture.reader.set(Ok(OriginTransfer::Pending));
        let pending = protocol(&fixture.settle(&request).await)?;
        assert_eq!(pending["errorReason"], "settlement_pending");
        assert_eq!(pending["transaction"], TRANSACTION);
        assert_eq!(pending["network"], "eip155:8453");
        assert!(pending.get("extra").is_none());
        assert_eq!(fixture.mock.calls(), []);

        // Final on the origin network, still in flight at 1Click.
        fixture.reader.set(Ok(OriginTransfer::Confirmed {
            payer: PAYER.to_owned(),
        }));
        fixture.mock.set_status(StatusScript::State("PROCESSING"));
        let processing = protocol(&fixture.settle(&request).await)?;
        assert_eq!(processing["errorReason"], "settlement_pending");
        assert_eq!(processing["transaction"], TRANSACTION);
        assert_eq!(processing["extra"], json!({ "status": "PROCESSING" }));
        assert!(fixture.ledger.is_empty());

        // Delivered.
        fixture.mock.set_status(StatusScript::State("SUCCESS"));
        let settlement = fixture.settle(&request).await;
        assert_eq!(
            (settlement.round, settlement.result),
            ("transfer", "settled")
        );
        assert_eq!(
            protocol(&settlement)?,
            json!({
                "success": true,
                "payer": PAYER,
                "transaction": TRANSACTION,
                "network": "eip155:8453",
                "amount": "1005333",
                "extra": {
                    "destinationNetwork": "near:mainnet",
                    "destinationTxHash": "8Xk2vQeT7dJ3mYcR1nUo5aBwZs9LhPf6GtKiNxVbCq4D",
                    "destinationAmount": "1000000",
                },
            })
        );
        assert_eq!(
            fixture.ledger.keys(),
            vec!["eip155:8453:0x76b4c56085ed136a8744d52be956396624a730e8".to_owned()]
        );
        // The chain was asked about the canonical instrument and quoted amount.
        assert_eq!(
            fixture.reader.calls().last(),
            Some(&(
                TRANSACTION.to_owned(),
                "0x76b4c56085ed136a8744d52be956396624a730e8".to_owned(),
                1_005_333,
            ))
        );

        // One deposit buys one request.
        let again = fixture.settle(&request).await;
        assert_eq!(reason_of(&again).as_deref(), Some("duplicate_settlement"));
        assert_eq!(protocol(&again)?["transaction"], "");
        Ok(())
    }

    #[tokio::test]
    async fn the_receipt_never_carries_the_operation_token() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        let token = request["paymentPayload"]["accepted"]["extra"]["operationToken"]
            .as_str()
            .ok_or("token")?
            .to_owned();
        for status in ["PROCESSING", "REFUNDED", "SUCCESS"] {
            fixture.mock.set_status(StatusScript::State(status));
            let body = serde_json::to_string(&protocol(&fixture.settle(&request).await)?)?;
            assert!(!body.contains(&token), "{status}");
        }
        assert!(!String::from_utf8(fixture.ledger.stored_responses().concat())?.contains(&token));
        Ok(())
    }

    #[tokio::test]
    async fn another_case_of_the_same_address_is_the_same_instrument() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        assert_eq!(fixture.settle(&request).await.result, "settled");
        let mut lower = request.clone();
        lower["paymentPayload"]["accepted"]["payTo"] = json!(DEPOSIT.to_ascii_lowercase());
        lower["paymentPayload"]["payload"]["transactionId"] =
            json!(TRANSACTION.to_ascii_uppercase().replacen("0X", "0x", 1));
        assert_eq!(
            reason_of(&fixture.settle(&lower).await).as_deref(),
            Some("duplicate_settlement")
        );
        assert_eq!(fixture.ledger.keys().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_token_redeems_only_what_it_was_minted_for() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        let accepted = "/paymentPayload/accepted";
        let requirements = "/paymentRequirements";
        fixture
            .ledger
            .allow(client(), "near:mainnet", DESTINATION_ASSET, "other.near");
        let hash = "0728d95cc572f28747725dbbb951cb49139051c4599e6e7dd3ddcd5d98488fa1";
        let mut tampered = Vec::new();
        for (pointer, value) in [
            // A cheaper deposit than the one quoted.
            (format!("{accepted}/amount"), json!("1")),
            // Another deposit address.
            (
                format!("{accepted}/payTo"),
                json!("0x2527D02599Ba641c19Fea793Cd0f9A6e8457c317"),
            ),
            // Another resource.
            (
                "/paymentPayload/resource/url".to_owned(),
                json!("https://api.example.com/other"),
            ),
            // Another merchant, even one this client may sell to.
            (
                format!("{requirements}/extra/destination/recipient"),
                json!("other.near"),
            ),
            // A different price.
            (
                format!("{requirements}/extra/destination/amount"),
                json!("2000000"),
            ),
            (
                format!("{accepted}/extra/operationToken"),
                json!("k1.9999999999.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
            ),
            (
                format!("{accepted}/extra/operationToken"),
                json!("k9.1790244600.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
            ),
        ] {
            let mut changed = request.clone();
            *changed.pointer_mut(&pointer).ok_or("pointer")? = value;
            tampered.push(changed);
        }
        // A request binding the token was not minted with.
        let mut bound = request.clone();
        for entry in [requirements, accepted] {
            let extra = bound
                .pointer_mut(&format!("{entry}/extra"))
                .and_then(Value::as_object_mut)
                .ok_or("extra")?;
            extra.insert("requestBindingProfile".to_owned(), json!("http:1"));
            extra.insert("requestBindingParams".to_owned(), json!({ "headers": [] }));
            extra.insert("requestHash".to_owned(), json!(hash));
        }
        tampered.push(bound);

        for changed in &tampered {
            let settlement = fixture.settle(changed).await;
            assert_eq!(
                reason_of(&settlement).as_deref(),
                Some("invalid_exact_transaction_proof_credential")
            );
        }
        // The credential is checked before anything is read from a network.
        assert_eq!(fixture.reader.calls(), []);
        assert!(
            fixture
                .mock
                .calls()
                .iter()
                .all(|call| matches!(call, Call::Quote(_)))
        );
        assert!(fixture.ledger.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_token_expires_at_the_refund_deadline_plus_grace() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        let expiry = now() + chrono::Duration::seconds(300 + 86_400);
        fixture.ledger.clock.store(u64::MAX, Ordering::SeqCst);

        // Past the expiry the credential check itself refuses.
        let late = fixture
            .settle_at(&request, None, expiry + chrono::Duration::seconds(1))
            .await;
        assert_eq!(
            reason_of(&late).as_deref(),
            Some("invalid_exact_transaction_proof_credential")
        );
        assert_eq!(fixture.reader.calls(), []);

        // At the expiry it passes here, and the claim re-checks against the
        // store's clock, which has moved past it.
        let racing = fixture.settle_at(&request, None, expiry).await;
        assert_eq!(
            reason_of(&racing).as_deref(),
            Some("invalid_exact_transaction_proof_credential")
        );
        assert_eq!(fixture.reader.calls().len(), 1);
        assert!(fixture.ledger.is_empty());

        // With the store's clock at the expiry the same request settles.
        fixture
            .ledger
            .clock
            .store(u64::try_from(expiry.timestamp())?, Ordering::SeqCst);
        assert_eq!(
            fixture.settle_at(&request, None, expiry).await.result,
            "settled"
        );
        Ok(())
    }

    #[tokio::test]
    async fn origin_evidence_maps_to_the_method_codes() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        fixture.mock.clear_calls();
        for (observed, expected) in [
            (
                OriginTransfer::NotFound,
                "invalid_exact_transaction_proof_transaction_not_found",
            ),
            (
                OriginTransfer::Reverted,
                "invalid_exact_transaction_proof_transaction_failed",
            ),
            (
                OriginTransfer::NoMatchingTransfer,
                "invalid_exact_transaction_proof_transfer_mismatch",
            ),
            (
                OriginTransfer::InsufficientValue,
                "invalid_exact_transaction_proof_insufficient_amount",
            ),
        ] {
            fixture.reader.set(Ok(observed));
            let response = protocol(&fixture.settle(&request).await)?;
            assert_eq!(response["errorReason"], expected);
            assert_eq!(response["transaction"], "");
            assert_eq!(response["success"], false);
        }
        // An inconclusive read is never a payment result.
        fixture.reader.set(Err(OriginUnavailable));
        assert!(is_unavailable(
            &fixture.settle(&request).await,
            "rpc_unavailable"
        ));
        // 1Click is asked about delivery only after the origin is final.
        assert_eq!(fixture.mock.calls(), []);
        assert!(fixture.ledger.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_swap_reports_the_status_and_refund_address() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        for status in ["REFUNDED", "FAILED", "KYT_BLOCKED"] {
            fixture.mock.set_status(StatusScript::State(status));
            let settlement = fixture.settle(&request).await;
            assert_eq!(
                settlement.result,
                "invalid_exact_near_intents_payment_failed"
            );
            let response = protocol(&settlement)?;
            assert_eq!(response["success"], false);
            assert_eq!(
                response["errorReason"],
                "invalid_exact_near_intents_payment_failed"
            );
            assert_eq!(response["transaction"], "");
            assert_eq!(
                response["extra"],
                json!({ "status": status, "refundTo": REFUND_TO })
            );
        }
        // A failed attempt consumes nothing.
        assert!(fixture.ledger.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn every_non_final_status_is_pending_and_records_nothing() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        for status in [
            "KNOWN_DEPOSIT_TX",
            "PENDING_DEPOSIT",
            "INCOMPLETE_DEPOSIT",
            "PROCESSING",
        ] {
            fixture.mock.clear_calls();
            fixture.mock.set_status(StatusScript::State(status));
            let response = protocol(&fixture.settle(&request).await)?;
            assert_eq!(response["errorReason"], "settlement_pending");
            assert_eq!(response["transaction"], TRANSACTION);
            assert_eq!(response["extra"], json!({ "status": status }));
            // Only an undetected deposit is worth a hint.
            let hinted = fixture
                .mock
                .calls()
                .iter()
                .any(|call| matches!(call, Call::Submit(_)));
            assert_eq!(hinted, status == "PENDING_DEPOSIT", "{status}");
        }
        let calls = fixture.mock.calls();
        assert!(calls.contains(&Call::Status(DEPOSIT.to_owned())));
        assert!(fixture.ledger.is_empty());

        // The hint names the transaction and address as the client gave them.
        fixture.mock.clear_calls();
        fixture
            .mock
            .set_status(StatusScript::State("PENDING_DEPOSIT"));
        fixture.settle(&request).await;
        assert!(fixture.mock.calls().contains(&Call::Submit(
            json!({ "txHash": TRANSACTION, "depositAddress": DEPOSIT })
        )));
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_deposit_hint_does_not_change_the_answer() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        fixture
            .mock
            .set_status(StatusScript::State("PENDING_DEPOSIT"));
        fixture.mock.fail_submit();
        let response = protocol(&fixture.settle(&request).await)?;
        assert_eq!(response["errorReason"], "settlement_pending");
        assert_eq!(response["extra"], json!({ "status": "PENDING_DEPOSIT" }));
        Ok(())
    }

    #[tokio::test]
    async fn delivery_must_be_the_swap_the_server_asked_for() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        for field in [
            "recipient",
            "amount",
            "destinationAsset",
            "originAsset",
            "swapType",
        ] {
            fixture.mock.set_status(StatusScript::Held {
                state: "SUCCESS",
                field,
                value: if field == "amount" {
                    "1000001"
                } else {
                    "something-else"
                },
            });
            let settlement = fixture.settle(&request).await;
            assert_eq!(
                reason_of(&settlement).as_deref(),
                Some("invalid_exact_near_intents_quote_mismatch"),
                "{field}"
            );
        }
        assert!(fixture.ledger.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn an_unusable_status_answer_is_unavailable() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        for script in [
            StatusScript::Error(500),
            StatusScript::Error(401),
            StatusScript::NotFound,
            StatusScript::State("EXPIRED"),
            StatusScript::OtherDeposit,
            StatusScript::OtherAmountIn,
        ] {
            fixture.mock.set_status(script);
            let settlement = fixture.settle(&request).await;
            assert!(is_unavailable(&settlement, "near_intents_unavailable"));
        }
        assert!(fixture.ledger.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_delivery_without_a_reported_hash_still_settles() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        fixture.mock.set_status(StatusScript::NoHash("SUCCESS"));
        let response = protocol(&fixture.settle(&request).await)?;
        assert_eq!(response["success"], true);
        assert_eq!(
            response["extra"],
            json!({ "destinationNetwork": "near:mainnet", "destinationAmount": "1000000" })
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_payment_identifier_recovers_a_lost_receipt() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        let identifier = Some("payment_1234567890123456");
        let first = fixture.settle_at(&request, identifier, now()).await;
        let receipt = serde_json::to_vec(&protocol(&first)?)?;

        // The same identifier and request: the stored receipt, with no
        // network read, even long after the token expired.
        fixture.mock.clear_calls();
        let reads = fixture.reader.calls().len();
        let much_later = now() + chrono::Duration::days(30);
        let replay = fixture.settle_at(&request, identifier, much_later).await;
        let Outcome::Replay(stored) = &replay.outcome else {
            return Err("expected a replay".into());
        };
        assert_eq!(
            serde_json::from_slice::<Value>(stored)?,
            serde_json::from_slice::<Value>(&receipt)?
        );
        assert_eq!(replay.result, "replayed");
        assert_eq!(fixture.reader.calls().len(), reads);
        assert_eq!(fixture.mock.calls(), []);

        // The same identifier on a different request is a conflict.
        let mut other = request.clone();
        other["paymentPayload"]["resource"]["description"] = json!("changed");
        let conflict = fixture.settle_at(&other, identifier, now()).await;
        assert!(matches!(conflict.outcome, Outcome::IdentifierConflict));

        // Without the identifier the deposit is simply already redeemed.
        let bare = fixture.settle(&request).await;
        assert_eq!(reason_of(&bare).as_deref(), Some("duplicate_settlement"));

        // Another client cannot read the receipt through the identifier.
        fixture.ledger.allow(
            Uuid::from_u128(2),
            "near:mainnet",
            DESTINATION_ASSET,
            "merchant.near",
        );
        let stranger = fixture
            .settle_as(&caller(Uuid::from_u128(2), identifier, now()), &request)
            .await;
        assert_eq!(
            reason_of(&stranger).as_deref(),
            Some("duplicate_settlement")
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_http_boundary_s_payment_identifier_extension_reaches_the_engine() -> TestResult {
        let fixture = Fixture::start().await?;
        let mut request = fixture.quoted_transfer().await?;
        request["paymentPayload"]["extensions"] = json!({
            "payment-identifier": {
                "info": { "required": true, "id": "near-intents-engine-0001" },
                "schema": {},
            },
        });
        // The strict parser accepts the request and extracts the identifier;
        // the engine reads the same canonical value and ignores the extension.
        let Ok(parsed) = crate::protocol::parse_request(
            &serde_json::to_vec(&request)?,
            &crate::config::PaymentIdentifierConfig::default(),
            false,
        ) else {
            return Err("the request did not pass the HTTP parse boundary".into());
        };
        assert_eq!(
            parsed.meta.evm_route,
            Some(crate::protocol::EvmRoute::TransactionProof)
        );
        let identifier = parsed.meta.payment_identifier.as_deref();
        assert_eq!(identifier, Some("near-intents-engine-0001"));

        let settled = fixture
            .settle_as(&caller(client(), identifier, now()), &parsed.value)
            .await;
        assert_eq!((settled.round, settled.result), ("transfer", "settled"));
        let replayed = fixture
            .settle_as(&caller(client(), identifier, now()), &parsed.value)
            .await;
        assert_eq!((replayed.round, replayed.result), ("transfer", "replayed"));
        let Outcome::Replay(bytes) = replayed.outcome else {
            return Err("expected the stored receipt".into());
        };
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes)?,
            protocol(&settled)?
        );
        Ok(())
    }

    #[tokio::test]
    async fn replay_survives_changes_to_the_minimum_and_deposit_window() -> TestResult {
        let mut fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        let identifier = Some("payment_intents_000000000001");
        let first = fixture.settle_at(&request, identifier, now()).await;
        let Outcome::Protocol(receipt) = first.outcome else {
            return Err("expected a receipt".into());
        };
        assert!(receipt.success);
        fixture.engine.settings.minimum_amount = 2_000_000;
        fixture.engine.settings.max_deposit_window_seconds = 100;
        fixture.mock.clear_calls();
        let reads = fixture.reader.calls();
        let replay = fixture.settle_at(&request, identifier, now()).await;
        let Outcome::Replay(bytes) = replay.outcome else {
            return Err("expected a replay after the change of limits".into());
        };
        assert_eq!(bytes, serde_json::to_vec(&receipt)?);
        assert_eq!(fixture.reader.calls(), reads);
        assert_eq!(fixture.mock.calls(), []);
        assert_eq!(
            fixture.settle(&request).await.result,
            "invalid_payment_requirements"
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_unready_instance_replays_receipts_and_serves_nothing_else() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        let identifier = Some("payment_intents_000000000001");
        let settled = fixture.settle_at(&request, identifier, now()).await;
        assert_eq!(settled.result, "settled");
        let receipt = serde_json::to_vec(&protocol(&settled)?)?;
        fixture.mock.clear_calls();
        let reads_before = fixture.reader.calls();

        let unready = |payment_identifier| Caller {
            accepting: false,
            ..caller(client(), payment_identifier, now())
        };
        // The receipt of a settlement that already happened is still served:
        // a lost response must stay recoverable through an outage.
        let replayed = fixture.settle_as(&unready(identifier), &request).await;
        let Outcome::Replay(bytes) = &replayed.outcome else {
            return Err(format!("expected a replay, got {:?}", replayed.outcome).into());
        };
        assert_eq!(
            serde_json::from_slice::<Value>(bytes)?,
            serde_json::from_slice::<Value>(&receipt)?
        );

        // Nothing else is: no quote is minted and no evidence is read.
        let quote = fixture.settle_as(&unready(None), &quote_request()).await;
        assert!(is_unavailable(&quote, "settlement_unavailable"));
        assert_eq!(quote.round, "quote");
        let other = fixture.quoted_transfer().await?;
        fixture.mock.clear_calls();
        let transfer = fixture.settle_as(&unready(None), &other).await;
        assert!(is_unavailable(&transfer, "settlement_unavailable"));
        assert_eq!(transfer.round, "transfer");
        assert_eq!(fixture.mock.calls(), []);
        assert_eq!(fixture.reader.calls(), reads_before);
        assert_eq!(fixture.ledger.keys().len(), 1);

        // A request that is wrong in itself is still told so.
        let mut malformed = quote_request();
        malformed["paymentPayload"]["payload"]["refundTo"] = Value::String("nope".to_owned());
        let rejected = fixture.settle_as(&unready(None), &malformed).await;
        assert_eq!(
            reason_of(&rejected).as_deref(),
            Some("invalid_exact_near_intents_quote_request")
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_identifier_already_used_for_another_deposit_is_a_conflict() -> TestResult {
        let fixture = Fixture::start().await?;
        let identifier = Some("payment_1234567890123456");
        let first = fixture.quoted_transfer().await?;
        assert_eq!(
            fixture.settle_at(&first, identifier, now()).await.result,
            "settled"
        );

        // A second quote, a second deposit address, the same identifier.
        fixture.mock.set_quote(QuoteScript::Quote {
            deposit_address: "0x2527D02599Ba641c19Fea793Cd0f9A6e8457c317",
            amount_in: "1005333",
        });
        let second = fixture.quoted_transfer().await?;
        let reads = fixture.reader.calls().len();
        let conflict = fixture.settle_at(&second, identifier, now()).await;
        assert!(matches!(conflict.outcome, Outcome::IdentifierConflict));
        // Found by the lookup, before any network read.
        assert_eq!(fixture.reader.calls().len(), reads);

        // If the first settlement lands between this request's lookup and its
        // claim, the claim itself reports the conflict.
        fixture.ledger.hide_receipts.store(true, Ordering::SeqCst);
        let racing = fixture.settle_at(&second, identifier, now()).await;
        assert!(matches!(racing.outcome, Outcome::IdentifierConflict));
        assert_eq!(racing.result, "payment_identifier_conflict");
        assert_eq!(fixture.reader.calls().len(), reads + 1);
        assert_eq!(fixture.ledger.keys().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn of_two_concurrent_presentations_exactly_one_succeeds() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        let (left, right) = tokio::join!(fixture.settle(&request), fixture.settle(&request));
        let mut results = [left.result, right.result];
        results.sort_unstable();
        assert_eq!(results, ["duplicate_settlement", "settled"]);
        assert_eq!(fixture.ledger.keys().len(), 1);

        // With one payment identifier the loser gets the winner's receipt.
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        let identifier = Some("payment_1234567890123456");
        let (left, right) = tokio::join!(
            fixture.settle_at(&request, identifier, now()),
            fixture.settle_at(&request, identifier, now())
        );
        let mut results = [left.result, right.result];
        results.sort_unstable();
        assert_eq!(results, ["replayed", "settled"]);
        assert_eq!(fixture.ledger.keys().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_ledger_outage_is_unavailable_at_every_step() -> TestResult {
        let fixture = Fixture::start().await?;
        let request = fixture.quoted_transfer().await?;
        fixture.ledger.unavailable.store(true, Ordering::SeqCst);
        for (request, identifier) in [
            (quote_request(), None),
            (request.clone(), None),
            (request.clone(), Some("payment_1234567890123456")),
        ] {
            let settlement = fixture.settle_at(&request, identifier, now()).await;
            assert!(is_unavailable(&settlement, "database_unavailable"));
        }
        // An outage at the claim itself, after every check passed.
        fixture.ledger.unavailable.store(false, Ordering::SeqCst);
        fixture.ledger.fail_claims.store(true, Ordering::SeqCst);
        let settlement = fixture.settle(&request).await;
        assert!(is_unavailable(&settlement, "database_unavailable"));
        assert!(fixture.ledger.is_empty());
        // Nothing was lost: the same request settles once the store is back.
        fixture.ledger.fail_claims.store(false, Ordering::SeqCst);
        assert_eq!(fixture.settle(&request).await.result, "settled");
        Ok(())
    }

    #[tokio::test]
    async fn structure_faults_are_answered_without_any_lookup() -> TestResult {
        let fixture = Fixture::start().await?;
        fixture.ledger.unavailable.store(true, Ordering::SeqCst);
        let mut request = transfer_request("k1.1790244600.mac");
        request["paymentPayload"]["payload"] = json!({ "transactionId": "0x1234" });
        let settlement = fixture.settle(&request).await;
        assert_eq!(settlement.round, "request");
        assert_eq!(
            reason_of(&settlement).as_deref(),
            Some("invalid_exact_transaction_proof_payload")
        );
        assert_eq!(protocol(&settlement)?["network"], "eip155:8453");
        Ok(())
    }

    #[tokio::test]
    async fn supported_extra_advertises_the_mode_and_slippage_range() -> TestResult {
        let fixture = Fixture::start().await?;
        assert_eq!(
            fixture.engine.supported_extra(),
            json!({
                "transaction-proof": { "bindingModes": ["instrument"] },
                "near-intents": {
                    "slippageTolerance": { "min": 10, "max": 300, "default": 100 },
                },
            })
        );
        assert_eq!(fixture.engine.settings().network, "eip155:8453");
        assert_eq!(RESOURCE, "https://api.example.com/premium-data");
        Ok(())
    }

    #[test]
    fn the_quote_limiter_forgets_old_windows() {
        let limiter = QuoteLimiter {
            per_minute: 1,
            windows: Mutex::new(HashMap::new()),
        };
        for client in 0..QuoteLimiter::SWEEP_AT {
            assert!(limiter.allow(Uuid::from_u128(client as u128), 0));
        }
        assert!(!limiter.allow(Uuid::from_u128(0), 59));
        // A new minute sweeps every stale entry and starts the count again.
        assert!(limiter.allow(Uuid::from_u128(0), 60));
        let remaining = limiter
            .windows
            .lock()
            .map_or_default(|windows| windows.len());
        assert_eq!(remaining, 1);
    }
}
