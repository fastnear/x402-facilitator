//! Client for the NEAR Intents 1Click Swap API (`/v0/quote`, `/v0/status`,
//! `/v0/deposit/submit`).
//!
//! 1Click is the settlement backend of the `near-intents` delivery method: it
//! allocates the single-use deposit address, executes the swap, and delivers
//! to the merchant or refunds the client. This client therefore carries two
//! duties of the method:
//!
//! - **Deposit address authenticity.** Every call is authenticated with the
//!   facilitator's own partner key over TLS, redirects are never followed, and
//!   a quote is served only when 1Click echoes the request this process sent
//!   and, when a signing key is configured, when the quote signature verifies.
//! - **Fail closed.** Anything other than a well-formed, expected answer is a
//!   typed [`OneClickError`]. Callers treat it as indeterminate and never turn
//!   it into a payment result.
//!
//! Requests are never retried here. A quote request allocates a live deposit
//! address, so an automatic retry could allocate two.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use near_crypto::{PublicKey, Signature};
use near_primitives::hash::CryptoHash;
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::{Map, Value, json};
use url::Url;

use super::jcs;
use super::request::{is_usable_evm_address, positive_amount};

/// The largest response body this client reads.
const MAX_RESPONSE_BYTES: usize = 262_144;
const API_KEY_HEADER: HeaderName = HeaderName::from_static("x-api-key");
const USER_AGENT: &str = concat!("x402-facilitator/", env!("CARGO_PKG_VERSION"));

/// One asset this facilitator maps to a 1Click `assetId`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OneClickAsset {
    /// CAIP-2 network.
    pub network: &'static str,
    /// The asset in the network's canonical x402 encoding.
    pub asset: &'static str,
    /// 1Click's identifier for it.
    pub asset_id: &'static str,
}

/// The pinned asset table, taken from `GET /v0/tokens` on 2026-12-28.
///
/// The method requires mapping (`network`, `asset`) to a 1Click identifier via
/// that endpoint. The mapping is pinned rather than resolved at run time for
/// the same reason the service pins one network and one USDC contract: an
/// asset identity must never be inferred from a remote response. Extending the
/// table is a reviewed code change.
pub const ASSETS: &[OneClickAsset] = &[
    OneClickAsset {
        network: "eip155:8453",
        asset: crate::config::BASE_MAINNET_USDC,
        asset_id: "nep141:base-0x833589fcd6edb6e08f4c7c32d4f71b54bda02913.omft.near",
    },
    OneClickAsset {
        network: "near:mainnet",
        asset: crate::config::NEAR_MAINNET_USDC,
        asset_id: "nep141:17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1",
    },
];

/// The 1Click identifier for a canonical (`network`, `asset`) pair.
#[must_use]
pub fn asset_id(network: &str, canonical_asset: &str) -> Option<&'static str> {
    ASSETS
        .iter()
        .find(|entry| entry.network == network && entry.asset == canonical_asset)
        .map(|entry| entry.asset_id)
}

/// Why a 1Click call produced no usable answer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum OneClickError {
    /// The request could not be built or did not complete.
    #[error("1Click request failed in transport")]
    Transport,
    /// 1Click refused the facilitator's partner key.
    #[error("1Click rejected the facilitator credential")]
    Unauthorized,
    /// An HTTP status this client does not interpret.
    #[error("1Click returned HTTP status {0}")]
    Status(u16),
    /// The body is not the documented shape, or contradicts the request.
    #[error("1Click response is malformed: {0}")]
    Malformed(&'static str),
    /// The quote signature does not verify under the configured key.
    #[error("1Click quote signature did not verify")]
    Signature,
    /// The body exceeds the size this client reads.
    #[error("1Click response exceeds the size limit")]
    TooLarge,
}

impl OneClickError {
    /// A bounded label for metrics and structured logs.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Transport => "transport",
            Self::Unauthorized => "unauthorized",
            Self::Status(_) => "http_status",
            Self::Malformed(_) => "malformed",
            Self::Signature => "signature",
            Self::TooLarge => "too_large",
        }
    }
}

/// Everything a quote request is built from. The swap shape is fixed by the
/// method: an exact-output swap deposited on, and refunded to, the origin
/// chain and delivered on the destination chain.
///
/// No `appFees` are ever sent: this facilitator charges no fee, and a fee
/// here would be paid by the client inside the quoted amount.
#[derive(Clone, Debug)]
pub struct QuoteParameters<'a> {
    /// 1Click id of the asset the client pays.
    pub origin_asset: &'a str,
    /// 1Click id of the asset the merchant receives.
    pub destination_asset: &'a str,
    /// Exact amount the merchant receives, in atomic units.
    pub amount: &'a str,
    /// The merchant's address on the destination network.
    pub recipient: &'a str,
    /// The client's refund address on the origin network.
    pub refund_to: &'a str,
    /// Slippage tolerance in basis points.
    pub slippage_tolerance_bps: u32,
    /// The refund deadline.
    pub deadline: DateTime<Utc>,
    /// Optional referral tag from facilitator configuration.
    pub referral: Option<&'a str>,
}

impl QuoteParameters<'_> {
    /// The deadline as sent, to whole seconds: also the `refundDeadline` the
    /// resource server relays to the client.
    #[must_use]
    pub fn deadline_text(&self) -> String {
        self.deadline.to_rfc3339_opts(SecondsFormat::Secs, true)
    }

    fn body(&self) -> Value {
        let mut body = json!({
            "dry": false,
            "swapType": "EXACT_OUTPUT",
            "slippageTolerance": self.slippage_tolerance_bps,
            "originAsset": self.origin_asset,
            "depositType": "ORIGIN_CHAIN",
            "depositMode": "SIMPLE",
            "destinationAsset": self.destination_asset,
            "amount": self.amount,
            "refundTo": self.refund_to,
            "refundType": "ORIGIN_CHAIN",
            "recipient": self.recipient,
            "recipientType": "DESTINATION_CHAIN",
            "deadline": self.deadline_text(),
        });
        if let (Some(object), Some(referral)) = (body.as_object_mut(), self.referral) {
            object.insert("referral".to_owned(), Value::String(referral.to_owned()));
        }
        body
    }
}

/// A live quote: a single-use deposit address and the amount to deposit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Quote {
    /// The single-use deposit address on the origin network.
    pub deposit_address: String,
    /// The amount the client must deposit, in atomic units of the origin asset.
    pub amount_in: String,
}

/// The answer to a quote request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuoteOutcome {
    /// 1Click allocated a deposit address.
    Quoted(Quote),
    /// 1Click answered, and has no quote for the requested terms.
    Unavailable,
}

/// 1Click's swap status for one deposit address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryState {
    KnownDepositTx,
    PendingDeposit,
    IncompleteDeposit,
    Processing,
    Success,
    Refunded,
    Failed,
    /// Named by the x402 method; absent from the 1Click `OpenAPI` enum as of
    /// v0.1.10. Handled as the method prescribes if it is ever returned.
    KytBlocked,
}

/// What a [`DeliveryState`] means for settlement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryClass {
    /// Not final: the merchant is not paid yet and nothing has failed.
    Pending,
    /// The merchant received the destination amount.
    Delivered,
    /// Terminal: nothing was delivered.
    Failed,
}

impl DeliveryState {
    fn parse(status: &str) -> Option<Self> {
        Some(match status {
            "KNOWN_DEPOSIT_TX" => Self::KnownDepositTx,
            "PENDING_DEPOSIT" => Self::PendingDeposit,
            "INCOMPLETE_DEPOSIT" => Self::IncompleteDeposit,
            "PROCESSING" => Self::Processing,
            "SUCCESS" => Self::Success,
            "REFUNDED" => Self::Refunded,
            "FAILED" => Self::Failed,
            "KYT_BLOCKED" => Self::KytBlocked,
            _ => return None,
        })
    }

    /// The status exactly as 1Click spells it.
    #[must_use]
    pub const fn wire(self) -> &'static str {
        match self {
            Self::KnownDepositTx => "KNOWN_DEPOSIT_TX",
            Self::PendingDeposit => "PENDING_DEPOSIT",
            Self::IncompleteDeposit => "INCOMPLETE_DEPOSIT",
            Self::Processing => "PROCESSING",
            Self::Success => "SUCCESS",
            Self::Refunded => "REFUNDED",
            Self::Failed => "FAILED",
            Self::KytBlocked => "KYT_BLOCKED",
        }
    }

    /// How the method classifies this status.
    #[must_use]
    pub const fn class(self) -> DeliveryClass {
        match self {
            Self::KnownDepositTx
            | Self::PendingDeposit
            | Self::IncompleteDeposit
            | Self::Processing => DeliveryClass::Pending,
            Self::Success => DeliveryClass::Delivered,
            Self::Refunded | Self::Failed | Self::KytBlocked => DeliveryClass::Failed,
        }
    }
}

/// The quote 1Click holds for a deposit address, as its status reports it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeliveryTerms {
    pub swap_type: String,
    pub origin_asset: String,
    pub destination_asset: String,
    pub amount: String,
    pub recipient: String,
    pub refund_to: String,
    /// The held quote must identify the very instrument we issued.
    pub deposit_address: String,
    pub amount_in: String,
}

/// 1Click's view of one deposit address.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Delivery {
    pub state: DeliveryState,
    pub terms: DeliveryTerms,
    /// The delivery transaction on the destination network, when reported.
    pub destination_transaction: Option<String>,
}

/// The answer to a status request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StatusOutcome {
    Found(Box<Delivery>),
    /// 1Click does not know the deposit address.
    UnknownDeposit,
}

/// An authenticated 1Click API client.
#[derive(Clone)]
#[allow(missing_debug_implementations)]
pub struct OneClickClient {
    http: reqwest::Client,
    base: Url,
    api_key: HeaderValue,
    quote_signer: Option<PublicKey>,
}

impl OneClickClient {
    /// Build a client for the API at `base`, an origin URL without a path.
    ///
    /// `quote_signer` is the 1Click quote-signing public key. When present,
    /// every quote must carry a valid signature under it.
    ///
    /// # Errors
    ///
    /// Returns [`OneClickError::Transport`] when the key is not a valid header
    /// value or the HTTP client cannot be built.
    pub fn new(
        base: Url,
        api_key: &str,
        timeout: Duration,
        quote_signer: Option<PublicKey>,
    ) -> Result<Self, OneClickError> {
        let mut api_key = HeaderValue::from_str(api_key).map_err(|_| OneClickError::Transport)?;
        api_key.set_sensitive(true);
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(timeout)
            .connect_timeout(timeout)
            // Even protocol-level retries are inappropriate for allocation.
            .retry(reqwest::retry::never())
            // The partner key must never follow a redirect to another host.
            .redirect(reqwest::redirect::Policy::none())
            .https_only(base.scheme() == "https")
            .build()
            .map_err(|_| OneClickError::Transport)?;
        Ok(Self {
            http,
            base,
            api_key,
            quote_signer,
        })
    }

    fn endpoint(&self, path: &str) -> Result<Url, OneClickError> {
        self.base.join(path).map_err(|_| OneClickError::Transport)
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<(u16, Vec<u8>), OneClickError> {
        let mut response = request
            .header(API_KEY_HEADER, self.api_key.clone())
            .send()
            .await
            .map_err(|_| OneClickError::Transport)?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| OneClickError::Transport)?
        {
            if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(OneClickError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok((status, body))
    }

    /// Request a live quote. This allocates a deposit address.
    ///
    /// # Errors
    ///
    /// Returns [`OneClickError`] for anything but a verified quote or a plain
    /// "no quote" answer.
    pub async fn quote(
        &self,
        parameters: &QuoteParameters<'_>,
    ) -> Result<QuoteOutcome, OneClickError> {
        let request = self
            .http
            .post(self.endpoint("v0/quote")?)
            .json(&parameters.body());
        let (status, body) = self.send(request).await?;
        match status {
            200 | 201 => {
                let value = parse_json(&body)?;
                parse_quote_response(&value, parameters, self.quote_signer.as_ref())
                    .map(QuoteOutcome::Quoted)
            }
            // A gateway error page or malformed body is not a no-quote answer.
            400 => {
                let error = parse_json(&body)?;
                if error
                    .get("message")
                    .and_then(Value::as_str)
                    .is_none_or(|message| message.trim().is_empty())
                {
                    return Err(OneClickError::Malformed("quote error"));
                }
                Ok(QuoteOutcome::Unavailable)
            }
            401 | 403 => Err(OneClickError::Unauthorized),
            other => Err(OneClickError::Status(other)),
        }
    }

    /// Read the swap status of one deposit address.
    ///
    /// # Errors
    ///
    /// Returns [`OneClickError`] when the status cannot be read or understood.
    pub async fn status(&self, deposit_address: &str) -> Result<StatusOutcome, OneClickError> {
        let mut url = self.endpoint("v0/status")?;
        url.query_pairs_mut()
            .append_pair("depositAddress", deposit_address);
        let (status, body) = self.send(self.http.get(url)).await?;
        match status {
            200 => parse_status_response(&parse_json(&body)?)
                .map(Box::new)
                .map(StatusOutcome::Found),
            404 => Ok(StatusOutcome::UnknownDeposit),
            401 | 403 => Err(OneClickError::Unauthorized),
            other => Err(OneClickError::Status(other)),
        }
    }

    /// Tell 1Click about a deposit transaction so it is detected sooner. The
    /// call is an optional hint; its failure never affects settlement.
    ///
    /// # Errors
    ///
    /// Returns [`OneClickError`] when 1Click does not acknowledge the hint.
    pub async fn submit_deposit(
        &self,
        transaction: &str,
        deposit_address: &str,
    ) -> Result<(), OneClickError> {
        let request = self
            .http
            .post(self.endpoint("v0/deposit/submit")?)
            .json(&json!({ "txHash": transaction, "depositAddress": deposit_address }));
        let (status, _body) = self.send(request).await?;
        match status {
            200 | 201 => Ok(()),
            401 | 403 => Err(OneClickError::Unauthorized),
            other => Err(OneClickError::Status(other)),
        }
    }
}

fn parse_json(body: &[u8]) -> Result<Value, OneClickError> {
    crate::protocol::parse_json(body)
        .map_err(|_| OneClickError::Malformed("invalid or ambiguous JSON"))
}

fn member<'a>(
    object: &'a Map<String, Value>,
    key: &str,
    field: &'static str,
) -> Result<&'a str, OneClickError> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or(OneClickError::Malformed(field))
}

/// Validate a quote response against the request that produced it.
///
/// The echo check is what ties the deposit address to this process's request:
/// a response describing any other swap is refused, whatever its signature.
fn parse_quote_response(
    response: &Value,
    sent: &QuoteParameters<'_>,
    quote_signer: Option<&PublicKey>,
) -> Result<Quote, OneClickError> {
    let echo = response
        .get("quoteRequest")
        .and_then(Value::as_object)
        .ok_or(OneClickError::Malformed("quoteRequest"))?;
    for (key, expected) in [
        ("swapType", "EXACT_OUTPUT"),
        ("originAsset", sent.origin_asset),
        ("destinationAsset", sent.destination_asset),
        ("amount", sent.amount),
        ("recipient", sent.recipient),
    ] {
        if echo.get(key).and_then(Value::as_str) != Some(expected) {
            return Err(OneClickError::Malformed("quote does not echo the request"));
        }
    }
    // Hexadecimal case carries no meaning in an origin address, and 1Click may
    // normalize it; every other member is compared exactly.
    if !echo
        .get("refundTo")
        .and_then(Value::as_str)
        .is_some_and(|refund_to| refund_to.eq_ignore_ascii_case(sent.refund_to))
    {
        return Err(OneClickError::Malformed("quote does not echo the request"));
    }
    if echo.get("referral").filter(|value| !value.is_null())
        != sent.referral.map(Value::from).as_ref()
        || echo.get("slippageTolerance").and_then(Value::as_u64)
            != Some(u64::from(sent.slippage_tolerance_bps))
    {
        return Err(OneClickError::Malformed("quote does not echo the request"));
    }
    let deadline = refund_deadline(echo)?;
    if deadline.timestamp() != sent.deadline.timestamp() || deadline.timestamp_subsec_nanos() != 0 {
        return Err(OneClickError::Malformed("quote does not echo the request"));
    }
    if let Some(signer) = quote_signer
        && !quote_signature_is_valid(response, signer)
    {
        return Err(OneClickError::Signature);
    }
    live_quote(response, echo, deadline)
}

fn refund_deadline(request: &Map<String, Value>) -> Result<DateTime<Utc>, OneClickError> {
    request
        .get("deadline")
        .and_then(Value::as_str)
        .and_then(|deadline| DateTime::parse_from_rfc3339(deadline).ok())
        .map(|deadline| deadline.to_utc())
        .ok_or(OneClickError::Malformed("quote does not echo the request"))
}

/// Enforce the same route and exact-output guarantees on issuance and on
/// the quote returned by status. In particular, the SDK signature does not
/// bind `appFees`, `insured` or `depositMode`, and an alternative delivery method
/// could send funds into Intents instead of the merchant's on-chain account.
fn live_quote(
    response: &Value,
    request: &Map<String, Value>,
    deadline: DateTime<Utc>,
) -> Result<Quote, OneClickError> {
    let quote = response
        .get("quote")
        .and_then(Value::as_object)
        .ok_or(OneClickError::Malformed("quote"))?;
    if request.get("dry") != Some(&Value::Bool(false)) {
        return Err(OneClickError::Malformed("quote is not live"));
    }
    if request.get("depositType").and_then(Value::as_str) != Some("ORIGIN_CHAIN")
        || request.get("refundType").and_then(Value::as_str) != Some("ORIGIN_CHAIN")
        || request.get("recipientType").and_then(Value::as_str) != Some("DESTINATION_CHAIN")
        || request
            .get("depositMode")
            .is_some_and(|mode| mode != "SIMPLE")
        || request
            .get("confidentiality")
            .is_some_and(|mode| mode != "public")
        || request
            .get("insured")
            .is_some_and(|value| value.as_bool() != Some(false))
        || request
            .get("appFees")
            .is_some_and(|fees| !fees.as_array().is_some_and(Vec::is_empty))
        || [
            "customRecipientMsg",
            "virtualChainRecipient",
            "virtualChainRefundRecipient",
        ]
        .iter()
        .any(|key| {
            [request, quote]
                .iter()
                .any(|object| object.get(*key).is_some_and(|value| !value.is_null()))
        })
    {
        return Err(OneClickError::Malformed("quote does not echo the request"));
    }
    // The SIMPLE deposit mode this client requests has no memo. A memo here
    // would be part of the instrument, and the EVM binding has none.
    if quote
        .get("depositMemo")
        .is_some_and(|memo| !memo.is_null() && memo.as_str() != Some(""))
    {
        return Err(OneClickError::Malformed("unexpected deposit memo"));
    }
    let deposit_address = member(quote, "depositAddress", "quote.depositAddress")?;
    let amount_in = member(quote, "amountIn", "quote.amountIn")?;
    // The operation token binds this string and the client must transfer at
    // least this value, so only a canonical positive integer is served.
    let input = positive_amount(amount_in).ok_or(OneClickError::Malformed("quote.amountIn"))?;
    let minimum = member(quote, "minAmountIn", "quote.minAmountIn")?;
    if positive_amount(minimum).is_none_or(|minimum| minimum > input) {
        return Err(OneClickError::Malformed("quote.minAmountIn"));
    }
    let output = member(request, "amount", "quoteRequest.amount")?;
    if positive_amount(output).is_none()
        || member(quote, "amountOut", "quote.amountOut")? != output
        || member(quote, "minAmountOut", "quote.minAmountOut")? != output
    {
        return Err(OneClickError::Malformed("inconsistent exact output"));
    }
    // 1Click's address inactivity cutoff is distinct from the requested
    // refund deadline. Never direct a payer to an address that expires first.
    if quote.get("deadline").is_some_and(|value| {
        value
            .as_str()
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
            .is_none_or(|cutoff| cutoff <= deadline)
    }) {
        return Err(OneClickError::Malformed("quote.deadline"));
    }
    Ok(Quote {
        deposit_address: deposit_address.to_owned(),
        amount_in: amount_in.to_owned(),
    })
}

fn parse_status_response(response: &Value) -> Result<Delivery, OneClickError> {
    let object = response
        .as_object()
        .ok_or(OneClickError::Malformed("status object"))?;
    let state = object
        .get("status")
        .and_then(Value::as_str)
        .and_then(DeliveryState::parse)
        .ok_or(OneClickError::Malformed("status"))?;
    let quote_response = object
        .get("quoteResponse")
        .filter(|response| response.is_object())
        .ok_or(OneClickError::Malformed("quoteResponse"))?;
    let request = quote_response
        .get("quoteRequest")
        .and_then(Value::as_object)
        .ok_or(OneClickError::Malformed("quoteResponse.quoteRequest"))?;
    // Signature verification happens at issuance. A held quote may predate
    // a 1Click key rotation. The engine compares this instrument and amount
    // against the verified operation token before interpreting the status.
    let held = live_quote(quote_response, request, refund_deadline(request)?)?;
    let refund_to = member(request, "refundTo", "quoteRequest.refundTo")?;
    if !is_usable_evm_address(refund_to) {
        return Err(OneClickError::Malformed("quoteRequest.refundTo"));
    }
    let terms = DeliveryTerms {
        swap_type: member(request, "swapType", "quoteRequest.swapType")?.to_owned(),
        origin_asset: member(request, "originAsset", "quoteRequest.originAsset")?.to_owned(),
        destination_asset: member(request, "destinationAsset", "quoteRequest.destinationAsset")?
            .to_owned(),
        amount: member(request, "amount", "quoteRequest.amount")?.to_owned(),
        recipient: member(request, "recipient", "quoteRequest.recipient")?.to_owned(),
        refund_to: refund_to.to_owned(),
        deposit_address: held.deposit_address,
        amount_in: held.amount_in,
    };
    let details = object
        .get("swapDetails")
        .and_then(Value::as_object)
        .ok_or(OneClickError::Malformed("swapDetails"))?;
    if state == DeliveryState::Success
        && details
            .get("amountOut")
            .is_some_and(|amount| amount.as_str() != Some(terms.amount.as_str()))
    {
        return Err(OneClickError::Malformed("swapDetails.amountOut"));
    }
    let hashes = details
        .get("destinationChainTxHashes")
        .and_then(Value::as_array)
        .ok_or(OneClickError::Malformed(
            "swapDetails.destinationChainTxHashes",
        ))?;
    let destination_transaction = hashes
        .first()
        .map(|entry| {
            entry
                .get("hash")
                .and_then(Value::as_str)
                .filter(|hash| is_transaction_reference(hash))
                .map(ToOwned::to_owned)
                .ok_or(OneClickError::Malformed("destination transaction"))
        })
        .transpose()?;
    Ok(Delivery {
        state,
        terms,
        destination_transaction,
    })
}

/// A transaction hash as any supported network prints one: bounded and
/// alphanumeric. Anything else is refused rather than echoed into a receipt.
fn is_transaction_reference(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// ECMAScript truthiness, which the reference signer uses to drop members.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// The exact message the 1Click quote signer signs: the base58 SHA-256 of the
/// stable JSON of selected request and quote members plus the timestamp.
///
/// This mirrors `quoteHash` in the official `@defuse-protocol/one-click-sdk-typescript`
/// (`src/quote-signature.ts`), including its two quirks: request members that
/// are falsy are dropped, and for a live quote the quote's `deadline` replaces
/// the request's, or removes it when the quote has none.
pub(crate) fn quote_signing_message(response: &Value) -> Option<String> {
    const REQUEST_ALWAYS: &[&str] = &[
        "dry",
        "swapType",
        "slippageTolerance",
        "originAsset",
        "depositType",
        "destinationAsset",
        "amount",
        "refundTo",
        "refundType",
        "recipient",
        "recipientType",
        "deadline",
    ];
    const REQUEST_IF_TRUTHY: &[&str] = &[
        "quoteWaitingTimeMs",
        "referral",
        "virtualChainRecipient",
        "virtualChainRefundRecipient",
        "customRecipientMsg",
    ];
    const QUOTE_ALWAYS: &[&str] = &[
        "amountIn",
        "amountInFormatted",
        "amountInUsd",
        "minAmountIn",
        "amountOut",
        "amountOutFormatted",
        "amountOutUsd",
        "minAmountOut",
    ];
    const LIVE_QUOTE_IF_TRUTHY: &[&str] = &[
        "depositAddress",
        "depositMemo",
        "deadline",
        "timeWhenInactive",
        "timeEstimate",
        "refundFee",
        "withdrawFee",
    ];

    let request = response.get("quoteRequest")?.as_object()?;
    let quote = response.get("quote")?.as_object()?;
    let mut signed = Map::new();
    for key in REQUEST_ALWAYS {
        if let Some(value) = request.get(*key) {
            signed.insert((*key).to_owned(), value.clone());
        }
    }
    for key in REQUEST_IF_TRUTHY {
        if let Some(value) = request.get(*key).filter(|value| is_truthy(value)) {
            signed.insert((*key).to_owned(), value.clone());
        }
    }
    for key in QUOTE_ALWAYS {
        if let Some(value) = quote.get(*key) {
            signed.insert((*key).to_owned(), value.clone());
        }
    }
    if !request.get("dry").is_some_and(is_truthy) {
        for key in LIVE_QUOTE_IF_TRUTHY {
            match quote.get(*key).filter(|value| is_truthy(value)) {
                Some(value) => signed.insert((*key).to_owned(), value.clone()),
                None => signed.remove(*key),
            };
        }
    }
    signed.insert("timestamp".to_owned(), response.get("timestamp")?.clone());
    let canonical = jcs::canonicalize(&Value::Object(signed)).ok()?;
    Some(CryptoHash::hash_bytes(canonical.as_bytes()).to_string())
}

/// Whether `response.signature` is a valid ED25519 signature by `signer` over
/// the quote's signing message. Any malformed input is simply not valid.
#[must_use]
pub fn quote_signature_is_valid(response: &Value, signer: &PublicKey) -> bool {
    let Some(message) = quote_signing_message(response) else {
        return false;
    };
    let Some(signature) = response.get("signature").and_then(Value::as_str) else {
        return false;
    };
    let signature = if signature.starts_with("ed25519:") {
        signature.parse::<Signature>()
    } else {
        format!("ed25519:{signature}").parse::<Signature>()
    };
    signature.is_ok_and(|signature| signature.verify(message.as_bytes(), signer))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};

    use anyhow::{Context, ensure};
    use axum::Router;
    use axum::extract::{Query, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};

    use super::*;

    const FIXTURES: &str = include_str!("fixtures/oneclick.json");
    const BASE_USDC_ID: &str = "nep141:base-0x833589fcd6edb6e08f4c7c32d4f71b54bda02913.omft.near";
    const NEAR_USDC_ID: &str =
        "nep141:17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1";
    const DEPOSIT: &str = "0x76b4c56085ED136a8744D52bE956396624a730E8";
    const REFUND_TO: &str = "0x2527D02599Ba641c19Fea793Cd0f9A6e8457c317";

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn fixtures() -> Result<Value, serde_json::Error> {
        serde_json::from_str(FIXTURES)
    }

    fn deadline() -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339("2026-09-23T10:10:00Z")?.with_timezone(&Utc))
    }

    fn parameters(deadline: DateTime<Utc>) -> QuoteParameters<'static> {
        QuoteParameters {
            origin_asset: BASE_USDC_ID,
            destination_asset: NEAR_USDC_ID,
            amount: "1000000",
            recipient: "merchant.near",
            refund_to: REFUND_TO,
            slippage_tolerance_bps: 50,
            deadline,
            referral: None,
        }
    }

    fn quote_response() -> Value {
        json!({
            "correlationId": "5d5e4c2c-6b1e-4d1e-9a39-3e2b4f1a7c10",
            "timestamp": "2026-09-23T10:05:00.000Z",
            "signature": "ed25519:not-checked-in-this-test",
            "quoteRequest": {
                "dry": false,
                "depositMode": "SIMPLE",
                "swapType": "EXACT_OUTPUT",
                "slippageTolerance": 50,
                "originAsset": BASE_USDC_ID,
                "depositType": "ORIGIN_CHAIN",
                "destinationAsset": NEAR_USDC_ID,
                "amount": "1000000",
                "refundTo": REFUND_TO,
                "refundType": "ORIGIN_CHAIN",
                "recipient": "merchant.near",
                "recipientType": "DESTINATION_CHAIN",
                "deadline": "2026-09-23T10:10:00.000Z",
                "appFees": [],
            },
            "quote": {
                "amountIn": "1005000",
                "minAmountIn": "1000306",
                "amountOut": "1000000",
                "minAmountOut": "1000000",
                "timeEstimate": 37,
                "deadline": "2026-09-24T10:10:00.000Z",
                "depositAddress": DEPOSIT,
            },
        })
    }

    fn status_response(status: &str) -> Value {
        let mut quote = quote_response();
        if let Some(object) = quote.as_object_mut() {
            object.remove("correlationId");
        }
        json!({
            "correlationId": "5d5e4c2c-6b1e-4d1e-9a39-3e2b4f1a7c10",
            "quoteResponse": quote,
            "status": status,
            "updatedAt": "2026-09-23T10:06:00.000Z",
            "swapDetails": {
                "originChainTxHashes": [],
                "destinationChainTxHashes": [
                    { "hash": "8Xk2vQeT7dJ3mYcR1nUo5aBwZs9LhPf6GtKiNxVbCq4D", "explorerUrl": "" }
                ],
            },
        })
    }

    #[test]
    fn asset_table_matches_the_captured_token_list() -> TestResult {
        let fixtures = fixtures()?;
        let entries = fixtures["tokens"]["entries"]
            .as_array()
            .ok_or("token fixture")?;
        assert_eq!(entries.len(), ASSETS.len());
        for asset in ASSETS {
            let entry = entries
                .iter()
                .find(|entry| entry["assetId"] == asset.asset_id)
                .ok_or("asset id is not in the captured token list")?;
            assert_eq!(entry["contractAddress"], asset.asset);
            assert_eq!(entry["symbol"], "USDC");
            assert_eq!(entry["decimals"], 6);
            let blockchain = match asset.network {
                "eip155:8453" => "base",
                "near:mainnet" => "near",
                _ => return Err("unmapped network".into()),
            };
            assert_eq!(entry["blockchain"], blockchain);
            assert_eq!(
                crate::config::canonical_usdc_asset(asset.network),
                Some(asset.asset)
            );
            assert_eq!(asset_id(asset.network, asset.asset), Some(asset.asset_id));
        }
        assert_eq!(
            asset_id("eip155:84532", crate::config::BASE_SEPOLIA_USDC),
            None
        );
        assert_eq!(asset_id("near:mainnet", "usdt.tether-token.near"), None);
        Ok(())
    }

    #[test]
    fn official_sdk_vectors_verify_and_tampering_fails() -> TestResult {
        let fixtures = fixtures()?;
        let vectors = &fixtures["sdkVectors"];
        let signer: PublicKey = vectors["publicKey"].as_str().ok_or("key")?.parse()?;
        for name in ["nonDry", "dry", "statusShaped"] {
            assert!(
                quote_signature_is_valid(&vectors[name], &signer),
                "{name} did not verify"
            );
        }
        let mut tampered = vectors["nonDry"].clone();
        tampered["quote"]["depositAddress"] = json!("bc1q0000000000000000000000000000000000000000");
        assert!(!quote_signature_is_valid(&tampered, &signer));
        let mut other_amount = vectors["nonDry"].clone();
        other_amount["quote"]["amountIn"] = json!("9999");
        assert!(!quote_signature_is_valid(&other_amount, &signer));
        let mut other_recipient = vectors["nonDry"].clone();
        other_recipient["quoteRequest"]["recipient"] =
            json!("0x0000000000000000000000000000000000000001");
        assert!(!quote_signature_is_valid(&other_recipient, &signer));
        for signature in [json!(""), json!("not-a-valid-signature"), Value::Null] {
            let mut unsigned = vectors["nonDry"].clone();
            unsigned["signature"] = signature;
            assert!(!quote_signature_is_valid(&unsigned, &signer));
        }
        // Members outside the signed set do not affect the signature.
        let mut annotated = vectors["nonDry"].clone();
        annotated["correlationId"] = json!("changed");
        annotated["quoteRequest"]["appFees"] = json!([]);
        assert!(quote_signature_is_valid(&annotated, &signer));
        Ok(())
    }

    // The bridge minimum varies independently of our direct /work price.
    // Only the output is fixed. Never reuse a captured Base input amount.
    fn dry_demo_request(deadline: DateTime<Utc>) -> Value {
        let mut body = QuoteParameters {
            amount: "500000",
            recipient: "count.mike.near",
            refund_to: "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf",
            slippage_tolerance_bps: 100,
            ..parameters(deadline)
        }
        .body();
        body["dry"] = json!(true);
        body
    }

    fn check_dry_demo(sent: &Value, response: &Value) -> anyhow::Result<u128> {
        let signer: PublicKey = fixtures()?["liveDryQuote"]["publicKey"]
            .as_str()
            .context("missing public key")?
            .parse()?;
        ensure!(
            quote_signature_is_valid(response, &signer),
            "invalid quote signature"
        );
        let echo = response["quoteRequest"]
            .as_object()
            .context("quote request")?;
        // The signature omits some route settings. Allow only 1Click's
        // observed defaults and millisecond formatting of the same deadline.
        let deadline = refund_deadline(sent.as_object().context("request")?)?;
        ensure!(refund_deadline(echo)? == deadline, "deadline changed");
        let mut expected = sent.clone();
        expected["deadline"] = echo["deadline"].clone();
        expected["appFees"] = json!([]);
        expected["insured"] = json!(false);
        expected["confidentiality"] = json!("public");
        expected["quoteWaitingTimeMs"] = json!(0);
        ensure!(
            response["quoteRequest"] == expected,
            "changed route or amount"
        );
        let quote = &response["quote"];
        ensure!(
            echo.get("dry") == Some(&Value::Bool(true))
                && [
                    "depositAddress",
                    "depositMemo",
                    "customRecipientMsg",
                    "virtualChainRecipient",
                    "virtualChainRefundRecipient"
                ]
                .iter()
                .all(|key| quote.get(*key).is_none()),
            "expected a dry estimate for direct delivery"
        );
        ensure!(
            quote["amountOut"] == sent["amount"] && quote["minAmountOut"] == sent["amount"],
            "wrong destination amount"
        );
        let input = quote["amountIn"]
            .as_str()
            .and_then(positive_amount)
            .context("invalid input amount")?;
        ensure!(
            quote["minAmountIn"]
                .as_str()
                .and_then(positive_amount)
                .is_some_and(|minimum| minimum <= input),
            "invalid minimum input"
        );
        Ok(input)
    }

    #[test]
    fn a_live_production_dry_quote_verifies_under_the_published_key() -> TestResult {
        let fixtures = fixtures()?;
        let live = &fixtures["liveDryQuote"];
        let captured = &live["response"];
        let request = captured["quoteRequest"].as_object().ok_or("request")?;
        let sent = dry_demo_request(refund_deadline(request)?);
        assert_eq!(check_dry_demo(&sent, captured)?, 505_206);
        let mut too_small = sent.clone();
        too_small["amount"] = json!("1000");
        assert!(check_dry_demo(&too_small, captured).is_err());
        let mut unexpected_deposit = captured.clone();
        unexpected_deposit["quote"]["depositAddress"] = json!(DEPOSIT);
        assert!(check_dry_demo(&sent, &unexpected_deposit).is_err());
        let mut changed_route = captured.clone();
        changed_route["quoteRequest"]["insured"] = json!(true);
        assert!(check_dry_demo(&sent, &changed_route).is_err());
        // The staging key of the SDK vectors is a different key.
        let staging: PublicKey = fixtures["sdkVectors"]["publicKey"]
            .as_str()
            .ok_or("key")?
            .parse()?;
        assert!(!quote_signature_is_valid(&live["response"], &staging));
        Ok(())
    }

    #[tokio::test]
    #[ignore = "opt-in public 1Click estimate, never allocates a deposit"]
    async fn oneclick_dry_demo() -> TestResult {
        let sent = dry_demo_request(Utc::now() + chrono::Duration::minutes(10));
        assert_eq!(sent["dry"], true);
        let mut response = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post("https://1click.chaindefuser.com/v0/quote")
            .json(&sent)
            .send()
            .await?;
        let status = response.status().as_u16();
        if !matches!(status, 200 | 201) {
            return Err(OneClickError::Status(status).into());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(OneClickError::TooLarge.into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let input = check_dry_demo(&sent, &parse_json(&bytes)?)?;
        let output = sent["amount"].as_str().context("missing demo amount")?;
        println!(
            "HTTP {status}, verified dry estimate of {input} atomic Base USDC for {output} atomic NEAR USDC"
        );
        Ok(())
    }

    #[test]
    fn the_request_body_is_the_fixed_swap_shape() -> TestResult {
        let parameters = QuoteParameters {
            referral: Some("fastnear"),
            ..parameters(deadline()?)
        };
        assert_eq!(
            parameters.body(),
            json!({
                "dry": false,
                "swapType": "EXACT_OUTPUT",
                "slippageTolerance": 50,
                "originAsset": BASE_USDC_ID,
                "depositType": "ORIGIN_CHAIN",
                "depositMode": "SIMPLE",
                "destinationAsset": NEAR_USDC_ID,
                "amount": "1000000",
                "refundTo": REFUND_TO,
                "refundType": "ORIGIN_CHAIN",
                "recipient": "merchant.near",
                "recipientType": "DESTINATION_CHAIN",
                "deadline": "2026-09-23T10:10:00Z",
                "referral": "fastnear",
            })
        );
        let plain = self::parameters(deadline()?).body();
        assert!(plain.get("referral").is_none());
        // This facilitator charges no fee through the swap.
        assert!(plain.get("appFees").is_none());
        assert!(parameters.body().get("appFees").is_none());
        Ok(())
    }

    #[test]
    fn a_quote_is_served_only_when_it_echoes_the_request() -> TestResult {
        let sent = parameters(deadline()?);
        assert_eq!(
            parse_quote_response(&quote_response(), &sent, None),
            Ok(Quote {
                deposit_address: DEPOSIT.to_owned(),
                amount_in: "1005000".to_owned(),
            })
        );
        for (pointer, value) in [
            ("/quoteRequest/dry", json!(true)),
            ("/quoteRequest/swapType", json!("EXACT_INPUT")),
            ("/quoteRequest/originAsset", json!(NEAR_USDC_ID)),
            ("/quoteRequest/destinationAsset", json!(BASE_USDC_ID)),
            ("/quoteRequest/amount", json!("999999")),
            ("/quoteRequest/recipient", json!("attacker.near")),
            ("/quoteRequest/recipientType", json!("INTENTS")),
            ("/quoteRequest/refundTo", json!(DEPOSIT)),
            ("/quoteRequest/refundType", json!("INTENTS")),
            ("/quoteRequest/depositType", json!("INTENTS")),
            ("/quoteRequest/depositMode", json!("MEMO")),
            ("/quoteRequest/slippageTolerance", json!(51)),
            ("/quoteRequest/deadline", json!("2026-09-23T10:10:00.001Z")),
            ("/quoteRequest/deadline", json!("2026-09-23T10:10:01.000Z")),
            ("/quoteRequest/deadline", json!("soon")),
        ] {
            let mut response = quote_response();
            *response.pointer_mut(pointer).ok_or("pointer")? = value;
            let fault = if pointer == "/quoteRequest/dry" {
                "quote is not live"
            } else {
                "quote does not echo the request"
            };
            assert_eq!(
                parse_quote_response(&response, &sent, None),
                Err(OneClickError::Malformed(fault)),
                "{pointer}"
            );
        }
        Ok(())
    }

    #[test]
    fn both_rounds_require_the_same_unambiguous_live_exact_output_route() -> TestResult {
        let sent = parameters(deadline()?);
        for (section, key, value) in [
            ("quoteRequest", "dry", json!(true)),
            ("quoteRequest", "depositType", json!("INTENTS")),
            ("quoteRequest", "recipientType", json!("INTENTS")),
            ("quoteRequest", "refundType", json!("INTENTS")),
            ("quoteRequest", "depositMode", json!("MEMO")),
            ("quoteRequest", "insured", json!(true)),
            ("quoteRequest", "confidentiality", json!("basic")),
            ("quoteRequest", "appFees", json!([{ "fee": 10 }])),
            ("quoteRequest", "virtualChainRecipient", json!(DEPOSIT)),
            ("quoteRequest", "customRecipientMsg", json!("withdraw")),
            ("quote", "customRecipientMsg", json!("withdraw")),
            ("quote", "depositMemo", json!("12345")),
            ("quote", "depositAddress", Value::Null),
            ("quote", "amountIn", Value::Null),
            ("quote", "minAmountIn", json!("1005001")),
            ("quote", "amountOut", json!("999999")),
            ("quote", "minAmountOut", json!("999999")),
            ("quote", "deadline", json!("2026-09-23T10:09:59Z")),
        ] {
            let mut status = status_response("SUCCESS");
            let held = &mut status["quoteResponse"];
            held[section][key] = value;
            assert!(
                parse_quote_response(held, &sent, None).is_err(),
                "{section}.{key}"
            );
            assert!(parse_status_response(&status).is_err(), "{section}.{key}");
        }
        let mut response = quote_response();
        response["quoteRequest"]["referral"] = json!("fastnear");
        assert!(parse_quote_response(&response, &sent, None).is_err());
        let referred = QuoteParameters {
            referral: Some("fastnear"),
            ..sent
        };
        assert!(parse_quote_response(&response, &referred, None).is_ok());
        Ok(())
    }

    #[test]
    fn a_quote_needs_a_deposit_address_a_positive_amount_and_no_memo() -> TestResult {
        let sent = parameters(deadline()?);
        for (pointer, value, field) in [
            ("/quote/depositAddress", Value::Null, "quote.depositAddress"),
            ("/quote/depositAddress", json!(""), "quote.depositAddress"),
            ("/quote/amountIn", json!("0"), "quote.amountIn"),
            ("/quote/amountIn", json!("1.5"), "quote.amountIn"),
            ("/quote/amountIn", json!(1_005_000), "quote.amountIn"),
            ("/quote/amountIn", json!("-1"), "quote.amountIn"),
            ("/quote/amountIn", json!("01005000"), "quote.amountIn"),
            ("/quote/amountIn", json!("9".repeat(40)), "quote.amountIn"),
        ] {
            let mut response = quote_response();
            *response.pointer_mut(pointer).ok_or("pointer")? = value;
            assert_eq!(
                parse_quote_response(&response, &sent, None),
                Err(OneClickError::Malformed(field)),
                "{pointer}"
            );
        }
        let mut other_case = quote_response();
        other_case["quoteRequest"]["refundTo"] = json!(REFUND_TO.to_ascii_lowercase());
        assert!(parse_quote_response(&other_case, &sent, None).is_ok());
        let mut with_memo = quote_response();
        with_memo["quote"]["depositMemo"] = json!("12345");
        assert_eq!(
            parse_quote_response(&with_memo, &sent, None),
            Err(OneClickError::Malformed("unexpected deposit memo"))
        );
        let mut empty_memo = quote_response();
        empty_memo["quote"]["depositMemo"] = json!("");
        assert!(parse_quote_response(&empty_memo, &sent, None).is_ok());
        Ok(())
    }

    #[test]
    fn a_configured_signing_key_makes_the_signature_mandatory() -> TestResult {
        let fixtures = fixtures()?;
        let signer: PublicKey = fixtures["liveDryQuote"]["publicKey"]
            .as_str()
            .ok_or("key")?
            .parse()?;
        assert_eq!(
            parse_quote_response(&quote_response(), &parameters(deadline()?), Some(&signer)),
            Err(OneClickError::Signature)
        );
        Ok(())
    }

    #[test]
    fn statuses_classify_as_the_method_prescribes() -> TestResult {
        for (status, class) in [
            ("KNOWN_DEPOSIT_TX", DeliveryClass::Pending),
            ("PENDING_DEPOSIT", DeliveryClass::Pending),
            ("INCOMPLETE_DEPOSIT", DeliveryClass::Pending),
            ("PROCESSING", DeliveryClass::Pending),
            ("SUCCESS", DeliveryClass::Delivered),
            ("REFUNDED", DeliveryClass::Failed),
            ("FAILED", DeliveryClass::Failed),
            ("KYT_BLOCKED", DeliveryClass::Failed),
        ] {
            let delivery = parse_status_response(&status_response(status))?;
            assert_eq!(delivery.state.wire(), status);
            assert_eq!(delivery.state.class(), class);
        }
        let delivery = parse_status_response(&status_response("SUCCESS"))?;
        assert_eq!(
            delivery.terms,
            DeliveryTerms {
                swap_type: "EXACT_OUTPUT".to_owned(),
                origin_asset: BASE_USDC_ID.to_owned(),
                destination_asset: NEAR_USDC_ID.to_owned(),
                amount: "1000000".to_owned(),
                recipient: "merchant.near".to_owned(),
                refund_to: REFUND_TO.to_owned(),
                deposit_address: DEPOSIT.to_owned(),
                amount_in: "1005000".to_owned(),
            }
        );
        assert_eq!(
            delivery.destination_transaction.as_deref(),
            Some("8Xk2vQeT7dJ3mYcR1nUo5aBwZs9LhPf6GtKiNxVbCq4D")
        );
        Ok(())
    }

    #[test]
    fn unknown_or_malformed_statuses_fail_closed() {
        for status in ["", "success", "EXPIRED", "SUCCESS "] {
            assert_eq!(
                parse_status_response(&status_response(status)),
                Err(OneClickError::Malformed("status"))
            );
        }
        let mut no_quote = status_response("SUCCESS");
        no_quote["quoteResponse"] = Value::Null;
        assert_eq!(
            parse_status_response(&no_quote),
            Err(OneClickError::Malformed("quoteResponse"))
        );
        let mut no_recipient = status_response("SUCCESS");
        no_recipient["quoteResponse"]["quoteRequest"]["recipient"] = Value::Null;
        assert_eq!(
            parse_status_response(&no_recipient),
            Err(OneClickError::Malformed("quoteRequest.recipient"))
        );
        // A hash that is not a plain transaction reference is never echoed.
        let mut odd_hash = status_response("SUCCESS");
        odd_hash["swapDetails"]["destinationChainTxHashes"][0]["hash"] =
            json!("<script>alert(1)</script>");
        assert!(parse_status_response(&odd_hash).is_err());
        let mut no_details = status_response("SUCCESS");
        no_details["swapDetails"] = json!({});
        assert!(parse_status_response(&no_details).is_err());
        let mut no_quote_body = status_response("SUCCESS");
        no_quote_body["quoteResponse"]["quote"] = Value::Null;
        assert!(parse_status_response(&no_quote_body).is_err());
        let mut invalid_refund = status_response("REFUNDED");
        invalid_refund["quoteResponse"]["quoteRequest"]["refundTo"] = json!("not an address");
        assert!(parse_status_response(&invalid_refund).is_err());
        assert!(parse_json(br#"{"status":"FAILED","status":"SUCCESS"}"#).is_err());
    }

    #[test]
    fn successful_delivery_cannot_contradict_the_exact_amount() -> TestResult {
        let mut response = status_response("SUCCESS");
        for amount in [
            json!("999999"),
            json!("1000001"),
            json!(1_000_000),
            Value::Null,
        ] {
            response["swapDetails"]["amountOut"] = amount;
            assert_eq!(
                parse_status_response(&response),
                Err(OneClickError::Malformed("swapDetails.amountOut"))
            );
        }
        response["swapDetails"]["amountOut"] = json!("1000000");
        response["swapDetails"]["destinationChainTxHashes"] = json!([]);
        assert_eq!(
            parse_status_response(&response)?.destination_transaction,
            None
        );
        response["status"] = json!("PROCESSING");
        response["swapDetails"]["amountOut"] = json!("0");
        assert_eq!(
            parse_status_response(&response)?.state,
            DeliveryState::Processing
        );
        Ok(())
    }

    /// One request the mock received: its route, partner key, and body.
    type Seen = (String, Option<String>, Value);

    #[derive(Clone, Default)]
    struct Mock {
        seen: Arc<Mutex<Vec<Seen>>>,
        quote: Arc<Mutex<Option<(StatusCode, Value)>>>,
    }

    impl Mock {
        fn record(&self, route: &str, headers: &HeaderMap, body: Value) {
            let key = headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok())
                .map(ToOwned::to_owned);
            if let Ok(mut seen) = self.seen.lock() {
                seen.push((route.to_owned(), key, body));
            }
        }

        fn seen(&self) -> Vec<Seen> {
            self.seen.lock().map_or_default(|seen| seen.clone())
        }
    }

    async fn serve(mock: Mock) -> Result<SocketAddr, std::io::Error> {
        async fn quote(
            State(mock): State<Mock>,
            headers: HeaderMap,
            axum::Json(body): axum::Json<Value>,
        ) -> (StatusCode, axum::Json<Value>) {
            mock.record("quote", &headers, body);
            let (status, body) = mock
                .quote
                .lock()
                .ok()
                .and_then(|quote| quote.clone())
                .unwrap_or((StatusCode::CREATED, quote_response()));
            (status, axum::Json(body))
        }
        async fn status(
            State(mock): State<Mock>,
            headers: HeaderMap,
            Query(query): Query<std::collections::HashMap<String, String>>,
        ) -> (StatusCode, axum::Json<Value>) {
            let address = query.get("depositAddress").cloned().unwrap_or_default();
            mock.record("status", &headers, json!(address));
            match address.as_str() {
                DEPOSIT => (StatusCode::OK, axum::Json(status_response("PROCESSING"))),
                "0xunknown" => (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({ "message": "Deposit address not found" })),
                ),
                _ => (StatusCode::BAD_GATEWAY, axum::Json(json!({}))),
            }
        }
        async fn submit(
            State(mock): State<Mock>,
            headers: HeaderMap,
            axum::Json(body): axum::Json<Value>,
        ) -> (StatusCode, axum::Json<Value>) {
            mock.record("submit", &headers, body);
            (
                StatusCode::OK,
                axum::Json(status_response("KNOWN_DEPOSIT_TX")),
            )
        }
        async fn redirect() -> (StatusCode, [(&'static str, &'static str); 1]) {
            (
                StatusCode::FOUND,
                [("location", "http://127.0.0.1:9/elsewhere")],
            )
        }
        let router = Router::new()
            .route("/v0/quote", post(quote))
            .route("/v0/status", get(status))
            .route("/v0/deposit/submit", post(submit))
            .route("/redirect/v0/status", get(redirect))
            .with_state(mock);
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let _served = axum::serve(listener, router).await;
        });
        Ok(address)
    }

    fn client(
        address: SocketAddr,
        prefix: &str,
    ) -> Result<OneClickClient, Box<dyn std::error::Error>> {
        Ok(OneClickClient::new(
            Url::parse(&format!("http://{address}/{prefix}"))?,
            "partner-key-for-tests",
            Duration::from_secs(5),
            None,
        )?)
    }

    #[tokio::test]
    async fn quote_sends_the_partner_key_and_returns_the_deposit_address() -> TestResult {
        let mock = Mock::default();
        let address = serve(mock.clone()).await?;
        let outcome = client(address, "")?.quote(&parameters(deadline()?)).await?;
        assert_eq!(
            outcome,
            QuoteOutcome::Quoted(Quote {
                deposit_address: DEPOSIT.to_owned(),
                amount_in: "1005000".to_owned(),
            })
        );
        let seen = mock.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, "quote");
        assert_eq!(seen[0].1.as_deref(), Some("partner-key-for-tests"));
        assert_eq!(seen[0].2, parameters(deadline()?).body());
        Ok(())
    }

    #[tokio::test]
    async fn quote_outcomes_follow_the_http_status() -> TestResult {
        let mock = Mock::default();
        let address = serve(mock.clone()).await?;
        let client = client(address, "")?;
        let sent = parameters(deadline()?);
        for (status, expected) in [
            (StatusCode::BAD_REQUEST, Ok(QuoteOutcome::Unavailable)),
            (StatusCode::UNAUTHORIZED, Err(OneClickError::Unauthorized)),
            (StatusCode::FORBIDDEN, Err(OneClickError::Unauthorized)),
            (
                StatusCode::TOO_MANY_REQUESTS,
                Err(OneClickError::Status(429)),
            ),
            (StatusCode::BAD_GATEWAY, Err(OneClickError::Status(502))),
        ] {
            if let Ok(mut quote) = mock.quote.lock() {
                *quote = Some((status, json!({ "message": "no" })));
            }
            assert_eq!(client.quote(&sent).await, expected, "{status}");
        }
        if let Ok(mut quote) = mock.quote.lock() {
            *quote = Some((StatusCode::BAD_REQUEST, json!({})));
        }
        assert_eq!(
            client.quote(&sent).await,
            Err(OneClickError::Malformed("quote error"))
        );
        // A success status with a body for another swap is not a quote.
        let mut other = quote_response();
        other["quoteRequest"]["recipient"] = json!("attacker.near");
        if let Ok(mut quote) = mock.quote.lock() {
            *quote = Some((StatusCode::CREATED, other));
        }
        assert_eq!(
            client.quote(&sent).await,
            Err(OneClickError::Malformed("quote does not echo the request"))
        );
        // One request per call: a failed quote is never retried here.
        assert_eq!(mock.seen().len(), 7);
        Ok(())
    }

    #[tokio::test]
    async fn status_and_deposit_hint_use_the_documented_routes() -> TestResult {
        let mock = Mock::default();
        let address = serve(mock.clone()).await?;
        let client = client(address, "")?;
        match client.status(DEPOSIT).await? {
            StatusOutcome::Found(delivery) => {
                assert_eq!(delivery.state, DeliveryState::Processing);
            }
            StatusOutcome::UnknownDeposit => return Err("deposit should be known".into()),
        }
        assert_eq!(
            client.status("0xunknown").await?,
            StatusOutcome::UnknownDeposit
        );
        assert_eq!(
            client.status("0xelse").await,
            Err(OneClickError::Status(502))
        );
        client.submit_deposit("0xabc", DEPOSIT).await?;
        let seen = mock.seen();
        assert_eq!(seen[0].2, json!(DEPOSIT));
        assert_eq!(
            seen[3],
            (
                "submit".to_owned(),
                Some("partner-key-for-tests".to_owned()),
                json!({ "txHash": "0xabc", "depositAddress": DEPOSIT }),
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn redirects_and_unreachable_hosts_are_errors_not_answers() -> TestResult {
        let address = serve(Mock::default()).await?;
        assert_eq!(
            client(address, "redirect/")?.status(DEPOSIT).await,
            Err(OneClickError::Status(302))
        );
        let closed = {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
            listener.local_addr()?
        };
        assert_eq!(
            client(closed, "")?.status(DEPOSIT).await,
            Err(OneClickError::Transport)
        );
        Ok(())
    }
}
