//! Test doubles for the `near-intents` method: a loopback 1Click server, an
//! in-memory ledger with the claim semantics of the SQL one, and a scripted
//! origin reader.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use near_crypto::{KeyType, PublicKey, SecretKey};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

use super::engine::{
    Claim, ClaimOutcome, DestinationAsset, DestinationRoute, Ledger, LedgerUnavailable,
    NearIntents, OriginReader, OriginTransfer, OriginUnavailable, Settings, SlippageBounds,
    StoredReceipt,
};
use super::oneclick::{OneClickClient, quote_signing_message};
use super::token::{TokenKey, TokenKeys};

pub(crate) const ORIGIN_NETWORK: &str = "eip155:8453";
pub(crate) const ORIGIN_ASSET: &str = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";
pub(crate) const NEAR_USDC: &str =
    "17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1";
pub(crate) const DEFAULT_DEPOSIT: &str = "0x76b4c56085ED136a8744D52bE956396624a730E8";
pub(crate) const DESTINATION_TRANSACTION: &str = "8Xk2vQeT7dJ3mYcR1nUo5aBwZs9LhPf6GtKiNxVbCq4D";
/// Token key material for tests only. It protects nothing.
pub(crate) const TOKEN_KEY: &str =
    "k1:000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

type Failure = Box<dyn std::error::Error>;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The instant every engine test runs at: five minutes before the refund
/// deadline of the upstream examples.
pub(crate) fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_790_157_900, 0).unwrap_or_default()
}

pub(crate) fn settings() -> Settings {
    Settings {
        network: ORIGIN_NETWORK.to_owned(),
        asset: ORIGIN_ASSET.to_owned(),
        destinations: vec![DestinationAsset {
            network: "near:mainnet".to_owned(),
            asset: NEAR_USDC.to_owned(),
        }],
        slippage: SlippageBounds {
            min: 10,
            max: 300,
            default: 100,
        },
        min_deposit_window_seconds: 60,
        max_deposit_window_seconds: 3600,
        token_grace_seconds: 86_400,
        minimum_amount: 1000,
        quotes_per_minute: 60,
        referral: None,
    }
}

/// Build an engine whose 1Click client talks to `mock`.
pub(crate) async fn engine(
    settings: Settings,
    mock: &MockOneClick,
) -> Result<NearIntents, Failure> {
    let address = mock.serve().await?;
    let client = OneClickClient::new(
        Url::parse(&format!("http://{address}/"))?,
        "partner-key-for-tests",
        Duration::from_secs(5),
        mock.public_key(),
    )?;
    let keys = TokenKeys::new(TokenKey::parse(TOKEN_KEY)?, None)?;
    Ok(NearIntents::new(settings, keys, client))
}

/// How the mock answers `POST /v0/quote`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum QuoteScript {
    Quote {
        deposit_address: &'static str,
        amount_in: &'static str,
    },
    /// Answer with this HTTP status and an error body.
    Status(u16),
    /// A quote for somebody else's recipient.
    OtherRecipient,
    /// A quote that carries a deposit memo.
    WithMemo,
}

/// How the mock answers `GET /v0/status`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum StatusScript {
    State(&'static str),
    /// A status without a destination transaction hash.
    NoHash(&'static str),
    /// A status whose held quote differs in one member.
    Held {
        state: &'static str,
        field: &'static str,
        value: &'static str,
    },
    /// A status that describes another deposit address.
    OtherDeposit,
    /// A different origin amount for the same address and destination.
    OtherAmountIn,
    NotFound,
    Error(u16),
}

/// One request the mock received.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Call {
    Quote(Value),
    Status(String),
    Submit(Value),
}

struct MockState {
    quote: QuoteScript,
    status: StatusScript,
    /// Complete quote responses by lowercase deposit address.
    quotes: HashMap<String, Value>,
    calls: Vec<Call>,
    signer: Option<SecretKey>,
    corrupt_signatures: bool,
    fail_submit: bool,
    address: Option<SocketAddr>,
}

/// A loopback stand-in for the 1Click API.
#[derive(Clone)]
pub(crate) struct MockOneClick {
    state: Arc<Mutex<MockState>>,
}

impl Default for MockOneClick {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(MockState {
                quote: QuoteScript::Quote {
                    deposit_address: DEFAULT_DEPOSIT,
                    amount_in: "1005333",
                },
                status: StatusScript::State("SUCCESS"),
                quotes: HashMap::new(),
                calls: Vec::new(),
                signer: None,
                corrupt_signatures: false,
                fail_submit: false,
                address: None,
            })),
        }
    }
}

impl MockOneClick {
    /// A mock that signs its quotes the way 1Click does.
    pub(crate) fn signing() -> Self {
        let mock = Self::default();
        lock(&mock.state).signer = Some(SecretKey::from_random(KeyType::ED25519));
        mock
    }

    pub(crate) fn public_key(&self) -> Option<PublicKey> {
        lock(&self.state).signer.as_ref().map(SecretKey::public_key)
    }

    pub(crate) fn set_quote(&self, script: QuoteScript) {
        lock(&self.state).quote = script;
    }

    pub(crate) fn set_status(&self, script: StatusScript) {
        lock(&self.state).status = script;
    }

    pub(crate) fn corrupt_signatures(&self) {
        lock(&self.state).corrupt_signatures = true;
    }

    pub(crate) fn fail_submit(&self) {
        lock(&self.state).fail_submit = true;
    }

    pub(crate) fn calls(&self) -> Vec<Call> {
        lock(&self.state).calls.clone()
    }

    pub(crate) fn clear_calls(&self) {
        lock(&self.state).calls.clear();
    }

    /// Start serving, once, and return the listening address.
    pub(crate) async fn serve(&self) -> Result<SocketAddr, std::io::Error> {
        if let Some(address) = lock(&self.state).address {
            return Ok(address);
        }
        let router = Router::new()
            .route("/v0/quote", post(quote))
            .route("/v0/status", get(status))
            .route("/v0/deposit/submit", post(submit))
            .with_state(self.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        lock(&self.state).address = Some(address);
        tokio::spawn(async move {
            let _served = axum::serve(listener, router).await;
        });
        Ok(address)
    }
}

fn held_quote(deposit_address: &str, amount_in: &str, request: &Value) -> Value {
    let cutoff = request["deadline"]
        .as_str()
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        .map(|time| time + chrono::Duration::days(1));
    json!({
        "amountIn": amount_in,
        "amountInFormatted": "1.005333",
        "amountInUsd": "1.005019336104",
        "minAmountIn": "1000306",
        "amountOut": request["amount"],
        "amountOutFormatted": "1.0",
        "amountOutUsd": "0.999688000000",
        "minAmountOut": request["amount"],
        "timeEstimate": 37,
        "deadline": cutoff,
        "timeWhenInactive": cutoff,
        "depositAddress": deposit_address,
        "refundFee": "2400",
        "withdrawFee": "0",
    })
}

async fn quote(
    State(mock): State<MockOneClick>,
    axum::Json(body): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    let mut state = lock(&mock.state);
    state.calls.push(Call::Quote(body.clone()));
    let (deposit_address, amount_in) = match state.quote {
        QuoteScript::Status(code) => {
            return (
                StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                axum::Json(json!({ "message": "no quote" })),
            );
        }
        QuoteScript::Quote {
            deposit_address,
            amount_in,
        } => (deposit_address, amount_in),
        QuoteScript::OtherRecipient | QuoteScript::WithMemo => (DEFAULT_DEPOSIT, "1005333"),
    };
    // 1Click echoes the request with its defaults filled in and the deadline
    // at millisecond precision.
    let mut echo = body;
    if let Some(deadline) = echo
        .get("deadline")
        .and_then(Value::as_str)
        .map(|deadline| deadline.replace('Z', ".000Z"))
    {
        echo["deadline"] = json!(deadline);
    }
    echo["confidentiality"] = json!("public");
    echo["quoteWaitingTimeMs"] = json!(0);
    echo["insured"] = json!(false);
    if echo.get("appFees").is_none() {
        echo["appFees"] = json!([]);
    }
    if matches!(state.quote, QuoteScript::OtherRecipient) {
        echo["recipient"] = json!("attacker.near");
    }
    let mut held = held_quote(deposit_address, amount_in, &echo);
    if matches!(state.quote, QuoteScript::WithMemo) {
        held["depositMemo"] = json!("12345");
    }
    let mut response = json!({
        "correlationId": "5d5e4c2c-6b1e-4d1e-9a39-3e2b4f1a7c10",
        "timestamp": "2026-09-23T10:05:00.123Z",
        "signature": "ed25519:unsigned",
        "quoteRequest": echo,
        "quote": held,
    });
    if let Some(signer) = &state.signer {
        let message = if state.corrupt_signatures {
            Some("a message 1Click did not sign".to_owned())
        } else {
            quote_signing_message(&response)
        };
        if let Some(message) = message {
            response["signature"] = json!(signer.sign(message.as_bytes()).to_string());
        }
    }
    state
        .quotes
        .insert(deposit_address.to_ascii_lowercase(), response.clone());
    (StatusCode::CREATED, axum::Json(response))
}

async fn status(
    State(mock): State<MockOneClick>,
    Query(query): Query<HashMap<String, String>>,
) -> (StatusCode, axum::Json<Value>) {
    let deposit_address = query.get("depositAddress").cloned().unwrap_or_default();
    let mut state = lock(&mock.state);
    state.calls.push(Call::Status(deposit_address.clone()));
    let not_found = (
        StatusCode::NOT_FOUND,
        axum::Json(json!({ "message": "Deposit address not found" })),
    );
    let Some(mut held) = state
        .quotes
        .get(&deposit_address.to_ascii_lowercase())
        .cloned()
    else {
        return not_found;
    };
    let mut hashes = json!([{ "hash": DESTINATION_TRANSACTION, "explorerUrl": "" }]);
    let state_word = match state.status {
        StatusScript::NotFound => return not_found,
        StatusScript::Error(code) => {
            return (
                StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                axum::Json(json!({ "message": "unavailable" })),
            );
        }
        StatusScript::State(word) => word,
        StatusScript::NoHash(word) => {
            hashes = json!([]);
            word
        }
        StatusScript::Held {
            state,
            field,
            value,
        } => {
            held["quoteRequest"][field] = json!(value);
            if field == "amount" {
                held["quote"]["amountOut"] = json!(value);
                held["quote"]["minAmountOut"] = json!(value);
            }
            state
        }
        StatusScript::OtherDeposit => {
            held["quote"]["depositAddress"] = json!("0x00000000000000000000000000000000000000aa");
            "SUCCESS"
        }
        StatusScript::OtherAmountIn => {
            held["quote"]["amountIn"] = json!("1005334");
            "SUCCESS"
        }
    };
    let body = json!({
        "correlationId": "5d5e4c2c-6b1e-4d1e-9a39-3e2b4f1a7c10",
        "quoteResponse": held,
        "status": state_word,
        "updatedAt": "2026-09-23T10:06:00.000Z",
        "swapDetails": {
            "intentHashes": [],
            "nearTxHashes": [],
            "originChainTxHashes": [],
            "destinationChainTxHashes": hashes,
        },
    });
    (StatusCode::OK, axum::Json(body))
}

async fn submit(
    State(mock): State<MockOneClick>,
    axum::Json(body): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    let mut state = lock(&mock.state);
    state.calls.push(Call::Submit(body));
    if state.fail_submit {
        return (
            StatusCode::BAD_GATEWAY,
            axum::Json(json!({ "message": "unavailable" })),
        );
    }
    (
        StatusCode::OK,
        axum::Json(json!({ "status": "KNOWN_DEPOSIT_TX" })),
    )
}

struct Row {
    key: String,
    client: Uuid,
    identifier: Option<String>,
    fingerprint: [u8; 32],
    response: Vec<u8>,
}

/// An in-memory [`Ledger`] that decides a claim the way the SQL one does.
#[derive(Default)]
pub(crate) struct MemoryLedger {
    allowed: Mutex<Vec<(Uuid, String, String, String)>>,
    rows: Mutex<Vec<Row>>,
    /// The store's clock, in Unix seconds.
    pub(crate) clock: AtomicU64,
    /// Every call fails.
    pub(crate) unavailable: AtomicBool,
    /// Claims fail; lookups work.
    pub(crate) fail_claims: AtomicBool,
    /// Receipt lookups find nothing, as when a concurrent claim lands
    /// between the lookup and this request's own claim.
    pub(crate) hide_receipts: AtomicBool,
}

impl MemoryLedger {
    pub(crate) fn allow(&self, client: Uuid, network: &str, asset: &str, recipient: &str) {
        lock(&self.allowed).push((
            client,
            network.to_owned(),
            asset.to_owned(),
            recipient.to_owned(),
        ));
    }

    pub(crate) fn is_empty(&self) -> bool {
        lock(&self.rows).is_empty()
    }

    pub(crate) fn keys(&self) -> Vec<String> {
        lock(&self.rows).iter().map(|row| row.key.clone()).collect()
    }

    pub(crate) fn stored_responses(&self) -> Vec<Vec<u8>> {
        lock(&self.rows)
            .iter()
            .map(|row| row.response.clone())
            .collect()
    }

    fn check(&self) -> Result<(), LedgerUnavailable> {
        if self.unavailable.load(Ordering::SeqCst) {
            Err(LedgerUnavailable)
        } else {
            Ok(())
        }
    }

    fn allows(
        &self,
        client: Uuid,
        route: &DestinationRoute<'_>,
    ) -> Result<bool, LedgerUnavailable> {
        self.check()?;
        Ok(route.origin_network == ORIGIN_NETWORK
            && route.origin_asset == ORIGIN_ASSET
            && lock(&self.allowed)
                .iter()
                .any(|(allowed, network, asset, recipient)| {
                    *allowed == client
                        && network == route.destination_network
                        && asset == route.destination_asset
                        && recipient == route.recipient
                }))
    }

    fn receipt_for(
        &self,
        client: Uuid,
        payment_identifier: &str,
    ) -> Result<Option<StoredReceipt>, LedgerUnavailable> {
        self.check()?;
        if self.hide_receipts.load(Ordering::SeqCst) {
            return Ok(None);
        }
        Ok(lock(&self.rows)
            .iter()
            .find(|row| {
                row.client == client && row.identifier.as_deref() == Some(payment_identifier)
            })
            .map(|row| StoredReceipt {
                fingerprint: row.fingerprint,
                response: row.response.clone(),
            }))
    }

    fn claim_now(&self, claim: &Claim<'_>) -> Result<ClaimOutcome, LedgerUnavailable> {
        self.check()?;
        if self.fail_claims.load(Ordering::SeqCst) {
            return Err(LedgerUnavailable);
        }
        let mut rows = lock(&self.rows);
        if let Some(identifier) = claim.payment_identifier
            && let Some(existing) = rows.iter().find(|row| {
                row.client == claim.client && row.identifier.as_deref() == Some(identifier)
            })
        {
            return Ok(if existing.fingerprint == *claim.fingerprint {
                ClaimOutcome::Replay(existing.response.clone())
            } else {
                ClaimOutcome::IdentifierConflict
            });
        }
        if rows.iter().any(|row| row.key == claim.consumption_key) {
            return Ok(ClaimOutcome::Duplicate);
        }
        if self.clock.load(Ordering::SeqCst) > claim.credential_expiry {
            return Ok(ClaimOutcome::Expired);
        }
        rows.push(Row {
            key: claim.consumption_key.to_owned(),
            client: claim.client,
            identifier: claim.payment_identifier.map(ToOwned::to_owned),
            fingerprint: *claim.fingerprint,
            response: claim.response.to_vec(),
        });
        Ok(ClaimOutcome::Claimed)
    }
}

// The rows live in memory, so every answer is ready when it is asked for.
impl Ledger for MemoryLedger {
    fn destination_allowed(
        &self,
        client: Uuid,
        route: &DestinationRoute<'_>,
    ) -> impl Future<Output = Result<bool, LedgerUnavailable>> + Send {
        std::future::ready(self.allows(client, route))
    }

    fn find_receipt(
        &self,
        client: Uuid,
        payment_identifier: &str,
    ) -> impl Future<Output = Result<Option<StoredReceipt>, LedgerUnavailable>> + Send {
        std::future::ready(self.receipt_for(client, payment_identifier))
    }

    fn claim(
        &self,
        claim: &Claim<'_>,
    ) -> impl Future<Output = Result<ClaimOutcome, LedgerUnavailable>> + Send {
        std::future::ready(self.claim_now(claim))
    }
}

/// An [`OriginReader`] that returns what the test last set.
pub(crate) struct ScriptedReader {
    result: Mutex<Result<OriginTransfer, OriginUnavailable>>,
    calls: Mutex<Vec<(String, String, u128)>>,
}

impl ScriptedReader {
    pub(crate) fn confirmed(payer: &str) -> Self {
        Self {
            result: Mutex::new(Ok(OriginTransfer::Confirmed {
                payer: payer.to_owned(),
            })),
            calls: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn set(&self, result: Result<OriginTransfer, OriginUnavailable>) {
        *lock(&self.result) = result;
    }

    pub(crate) fn calls(&self) -> Vec<(String, String, u128)> {
        lock(&self.calls).clone()
    }
}

impl OriginReader for ScriptedReader {
    fn observe_transfer(
        &self,
        transaction: &str,
        pay_to: &str,
        minimum_value: u128,
    ) -> impl Future<Output = Result<OriginTransfer, OriginUnavailable>> + Send {
        lock(&self.calls).push((transaction.to_owned(), pay_to.to_owned(), minimum_value));
        std::future::ready(lock(&self.result).clone())
    }
}
