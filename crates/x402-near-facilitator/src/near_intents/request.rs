//! Structure checks for `transaction-proof` requests that use `near-intents`
//! delivery (step 1 of the method's `/settle` ordering).
//!
//! The HTTP boundary has already rejected a body that is not a canonical x402
//! envelope. What remains here is the method's own contract, and the method
//! names the error code for each way it can be violated, so these checks
//! answer with protocol rejections rather than `400`.
//!
//! `paymentRequirements` is the resource server's own unquoted entry and is
//! the trusted side. `accepted` and the payload come from the client and are
//! not: every term that decides where value goes is read from
//! `paymentRequirements`, and the client's side is only compared against it or
//! authenticated by the operation token.
//!
//! Only the EVM binding exists upstream, so origin values use its canonical
//! encodings: lowercase `0x` hexadecimal addresses and transaction hashes.
//! Values stay in the engine's neutral string and integer forms; the chain
//! provider converts them when it reads the network.

use std::fmt;

use serde_json::{Map, Value};
use x402_chain_eip155_provider::transfer_proof::checksum_is_consistent;

/// `extra.assetTransferMethod` of the client-submitted proof family.
pub const TRANSFER_METHOD: &str = "transaction-proof";
/// `extra.assetDeliveryMethod` of this delivery method.
pub const DELIVERY_METHOD: &str = "near-intents";
/// The only binding mode this delivery method uses.
pub const BINDING_MODE: &str = "instrument";
/// The only payment flow a client-submitted method may use.
pub const PAYMENT_FLOW: &str = "upfront";
/// The reserved `payTo` of an entry whose address a quote resolves.
pub const UNRESOLVED_PAY_TO: &str = "x402:unresolved";

/// `errorReason` values, exactly as the upstream specifications spell them.
pub mod reason {
    pub const QUOTE_REQUEST: &str = "invalid_exact_near_intents_quote_request";
    pub const QUOTE_UNAVAILABLE: &str = "invalid_exact_near_intents_quote_unavailable";
    pub const QUOTE_MISMATCH: &str = "invalid_exact_near_intents_quote_mismatch";
    pub const PAYMENT_FAILED: &str = "invalid_exact_near_intents_payment_failed";
    pub const REQUIREMENTS_UNRESOLVED: &str = "requirements_unresolved";
    pub const SETTLEMENT_PENDING: &str = "settlement_pending";
    pub const DUPLICATE_SETTLEMENT: &str = "duplicate_settlement";
    pub const PAYLOAD: &str = "invalid_exact_transaction_proof_payload";
    pub const PAYMENT_FLOW: &str = "invalid_exact_transaction_proof_payment_flow";
    pub const BINDING_MODE: &str = "invalid_exact_transaction_proof_binding_mode";
    pub const REQUIREMENTS_MISMATCH: &str = "invalid_exact_transaction_proof_requirements_mismatch";
    pub const REQUEST_BINDING: &str = "invalid_exact_transaction_proof_request_binding";
    pub const REQUEST_MISMATCH: &str = "invalid_exact_transaction_proof_request_mismatch";
    pub const CREDENTIAL: &str = "invalid_exact_transaction_proof_credential";
    pub const TRANSACTION_NOT_FOUND: &str = "invalid_exact_transaction_proof_transaction_not_found";
    pub const TRANSACTION_FAILED: &str = "invalid_exact_transaction_proof_transaction_failed";
    pub const TRANSFER_MISMATCH: &str = "invalid_exact_transaction_proof_transfer_mismatch";
    pub const INSUFFICIENT_AMOUNT: &str = "invalid_exact_transaction_proof_insufficient_amount";
    /// Core specification, section 9.
    pub const INVALID_PAYMENT_REQUIREMENTS: &str = "invalid_payment_requirements";
    /// This facilitator's existing exact-policy rejection.
    pub const PAYEE_NOT_ALLOWED: &str = "payee_not_allowed";
    /// This facilitator's existing answer for a method it does not serve.
    pub const UNSUPPORTED_METHOD: &str = "unsupported_asset_transfer_method";
    pub const AMOUNT_BELOW_MINIMUM: &str = "amount_below_minimum";
}

/// A protocol rejection: an x402 `errorReason` plus a fixed explanation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rejection {
    pub reason: &'static str,
    pub message: &'static str,
}

impl Rejection {
    pub(crate) const fn new(reason: &'static str, message: &'static str) -> Self {
        Self { reason, message }
    }
}

/// The merchant's destination terms, from `paymentRequirements.extra.destination`.
#[derive(Clone, Copy, Debug)]
pub struct Destination<'a> {
    pub network: &'a str,
    pub asset: &'a str,
    pub amount: &'a str,
    pub recipient: &'a str,
    /// The object exactly as the resource server sent it: the operation token
    /// binds this value, not a re-encoding of it.
    pub raw: &'a Value,
}

/// The terms both rounds share. Every member comes from `paymentRequirements`
/// or from `paymentPayload.resource`.
#[derive(Clone, Debug)]
pub struct Terms<'a> {
    /// CAIP-2 origin network.
    pub network: &'a str,
    /// The origin asset in canonical encoding.
    pub asset: String,
    pub destination: Destination<'a>,
    /// `extra.requestHash`, or `""` when the requirements bind no request.
    pub request_hash: &'a str,
    /// `resource.url`.
    pub resource: &'a str,
    /// The deposit window the resource server asks for.
    pub max_timeout_seconds: u64,
}

/// A `quote` payload: mint a quote, move no funds.
#[derive(Clone, Debug)]
pub struct QuoteRound<'a> {
    pub terms: Terms<'a>,
    /// The client's refund address on the origin network, as it wrote it.
    pub refund_to: &'a str,
    /// The client's slippage tolerance in basis points, when it chose one.
    pub slippage_tolerance: Option<u32>,
}

/// A transfer payload: redeem a quoted deposit.
#[derive(Clone)]
pub struct TransferRound<'a> {
    pub terms: Terms<'a>,
    /// `accepted.payTo` in canonical encoding: the deposit address.
    pub pay_to: String,
    /// `accepted.payTo` exactly as presented, which is how 1Click issued it.
    pub pay_to_wire: &'a str,
    /// `accepted.amount`: the quoted amount the client had to deposit.
    pub amount: &'a str,
    /// `amount` as an integer: the least value the transfer must carry.
    pub minimum_value: u128,
    /// `accepted.extra.operationToken`.
    pub operation_token: &'a str,
    /// `payload.transactionId` exactly as presented. Receipts echo this.
    pub transaction_id: &'a str,
    /// `transactionId` in canonical encoding.
    pub transaction: String,
}

impl fmt::Debug for TransferRound<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TransferRound")
            .finish_non_exhaustive()
    }
}

impl TransferRound<'_> {
    /// The instrument's consumption key: `<network>:<payTo>`. The EVM binding
    /// has no deposit memo, so the key never carries one.
    #[must_use]
    pub fn consumption_key(&self) -> String {
        format!("{}:{}", self.terms.network, self.pay_to)
    }
}

/// Which of the method's two payloads a request carries.
#[derive(Clone, Debug)]
pub enum Round<'a> {
    Quote(QuoteRound<'a>),
    Transfer(TransferRound<'a>),
}

struct Entry<'a> {
    scheme: &'a str,
    network: &'a str,
    asset: &'a str,
    amount: &'a str,
    pay_to: &'a str,
    max_timeout_seconds: u64,
    extra: Option<&'a Map<String, Value>>,
}

impl<'a> Entry<'a> {
    fn parse(value: Option<&'a Value>) -> Option<Self> {
        let object = value?.as_object()?;
        let text = |key: &str| object.get(key).and_then(Value::as_str);
        Some(Self {
            scheme: text("scheme")?,
            network: text("network")?,
            asset: text("asset")?,
            amount: text("amount")?,
            pay_to: text("payTo")?,
            max_timeout_seconds: object.get("maxTimeoutSeconds").and_then(Value::as_u64)?,
            extra: match object.get("extra") {
                None => None,
                Some(extra) => Some(extra.as_object()?),
            },
        })
    }

    fn extra(&self, key: &str) -> Option<&'a Value> {
        self.extra.and_then(|extra| extra.get(key))
    }

    fn extra_text(&self, key: &str) -> Option<&'a str> {
        self.extra(key).and_then(Value::as_str)
    }

    fn is_unquoted(&self) -> bool {
        self.pay_to == UNRESOLVED_PAY_TO
            && self.extra("operationToken").is_none()
            && self.extra("refundDeadline").is_none()
            && self.extra("depositMemo").is_none()
    }

    /// The resolved binding mode: `signature` when omitted, `None` when the
    /// member is present but not a string.
    fn binding_mode(&self) -> Option<&'a str> {
        match self.extra("bindingMode") {
            None => Some("signature"),
            Some(mode) => mode.as_str(),
        }
    }
}

/// The ways the shared structure can be violated. The two rounds map these to
/// different error codes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fault {
    Scheme,
    TransferMethod,
    PaymentFlow,
    BindingMode,
    DeliveryMethod,
    AcceptedDeliveryMethod,
    NetworkOrAsset,
    RequestBinding,
    RequestMismatch,
    Resource,
}

/// A `0x`-prefixed 32-byte transaction hash in either hexadecimal case.
fn is_transaction_hash(value: &str) -> bool {
    value
        .strip_prefix("0x")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// Base USDC cannot be sent or refunded to the zero address. A mixed-case
/// destination must also pass EIP-55 before it is used for either purpose.
pub(crate) fn is_usable_evm_address(address: &str) -> bool {
    address != "0x0000000000000000000000000000000000000000" && checksum_is_consistent(address)
}

/// A canonical positive atomic amount: decimal digits without a leading zero,
/// within the range the settlement engine carries amounts in.
pub(crate) fn positive_amount(value: &str) -> Option<u128> {
    if value.starts_with('0') || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<u128>().ok().filter(|amount| *amount > 0)
}

fn is_lower_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// RFC 9110 `token` characters, lowercase only.
fn is_lowercase_field_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"!#$%&'*+-.^_`|~".contains(&byte)
        })
}

/// A list of strings in strictly ascending byte order: sorted, no duplicates.
fn ascending_names(value: Option<&Value>) -> Option<Vec<&str>> {
    let names = value?
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<&str>>>()?;
    names
        .windows(2)
        .all(|pair| pair[0].as_bytes() < pair[1].as_bytes())
        .then_some(names)
}

fn exact_keys(object: &Map<String, Value>, keys: &[&str]) -> bool {
    object.len() == keys.len() && keys.iter().all(|key| object.contains_key(*key))
}

/// Validate the optional request binding of `paymentRequirements`: all three
/// members or none, a supported profile, and well-formed parameters.
/// Returns the request hash, or `""` when no request is bound.
fn request_hash<'a>(entry: &Entry<'a>) -> Option<&'a str> {
    let profile = entry.extra("requestBindingProfile");
    let parameters = entry.extra("requestBindingParams");
    let hash = entry.extra("requestHash");
    if profile.is_none() && parameters.is_none() && hash.is_none() {
        return Some("");
    }
    let parameters = parameters?.as_object()?;
    let hash = hash?.as_str().filter(|hash| is_lower_hex_64(hash))?;
    match profile?.as_str()? {
        "http:1" => {
            if !exact_keys(parameters, &["headers"]) {
                return None;
            }
            let headers = ascending_names(parameters.get("headers"))?;
            headers
                .iter()
                .all(|name| is_lowercase_field_name(name) && *name != "payment-signature")
                .then_some(hash)
        }
        "mcp:1" => {
            if !exact_keys(parameters, &["server", "metadata"]) {
                return None;
            }
            let server = url::Url::parse(parameters.get("server")?.as_str()?).ok()?;
            if !server.username().is_empty()
                || server.password().is_some()
                || server.fragment().is_some()
            {
                return None;
            }
            let metadata = ascending_names(parameters.get("metadata"))?;
            metadata
                .iter()
                .all(|name| !name.is_empty() && *name != "x402/payment" && *name != "progressToken")
                .then_some(hash)
        }
        _ => None,
    }
}

fn request_binding_matches(requirements: &Entry<'_>, accepted: &Entry<'_>) -> bool {
    [
        "requestBindingProfile",
        "requestBindingParams",
        "requestHash",
    ]
    .iter()
    .all(|key| requirements.extra(key) == accepted.extra(key))
}

fn destination<'a>(entry: &Entry<'a>) -> Option<Destination<'a>> {
    let raw = entry.extra("destination")?;
    let object = raw.as_object()?;
    if !exact_keys(object, &["network", "asset", "amount", "recipient"]) {
        return None;
    }
    let text = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let amount = text("amount")?;
    positive_amount(amount)?;
    Some(Destination {
        network: text("network")?,
        asset: text("asset")?,
        amount,
        recipient: text("recipient")?,
        raw,
    })
}

/// The structure both rounds require, in the order the method lists it.
fn shared_structure<'a>(
    requirements: &Entry<'a>,
    accepted: &Entry<'a>,
    resource: Option<&'a str>,
) -> Result<(&'a str, &'a str), Fault> {
    if requirements.scheme != "exact" || accepted.scheme != "exact" {
        return Err(Fault::Scheme);
    }
    if requirements.extra_text("assetTransferMethod") != Some(TRANSFER_METHOD)
        || accepted.extra_text("assetTransferMethod") != Some(TRANSFER_METHOD)
    {
        return Err(Fault::TransferMethod);
    }
    if requirements.extra_text("paymentFlow") != Some(PAYMENT_FLOW)
        || accepted.extra_text("paymentFlow") != Some(PAYMENT_FLOW)
    {
        return Err(Fault::PaymentFlow);
    }
    if requirements.binding_mode() != Some(BINDING_MODE)
        || accepted.binding_mode() != Some(BINDING_MODE)
    {
        return Err(Fault::BindingMode);
    }
    if requirements.extra_text("assetDeliveryMethod") != Some(DELIVERY_METHOD) {
        return Err(Fault::DeliveryMethod);
    }
    if accepted.extra_text("assetDeliveryMethod") != Some(DELIVERY_METHOD) {
        return Err(Fault::AcceptedDeliveryMethod);
    }
    if accepted.network != requirements.network
        || !accepted.asset.eq_ignore_ascii_case(requirements.asset)
    {
        return Err(Fault::NetworkOrAsset);
    }
    let hash = request_hash(requirements).ok_or(Fault::RequestBinding)?;
    if !request_binding_matches(requirements, accepted) {
        return Err(Fault::RequestMismatch);
    }
    let resource = resource
        .filter(|url| !url.is_empty())
        .ok_or(Fault::Resource)?;
    Ok((hash, resource))
}

const fn transfer_rejection(fault: Fault) -> Rejection {
    match fault {
        Fault::Scheme => Rejection::new(
            reason::REQUIREMENTS_MISMATCH,
            "paymentRequirements and accepted must both use the exact scheme",
        ),
        Fault::TransferMethod => Rejection::new(
            reason::REQUIREMENTS_MISMATCH,
            "accepted does not select the transaction-proof method the requirements use",
        ),
        Fault::PaymentFlow => Rejection::new(
            reason::PAYMENT_FLOW,
            "transaction-proof requires extra.paymentFlow upfront on both entries",
        ),
        Fault::BindingMode => Rejection::new(
            reason::BINDING_MODE,
            "this facilitator supports transaction-proof in instrument mode only",
        ),
        Fault::DeliveryMethod => Rejection::new(
            reason::INVALID_PAYMENT_REQUIREMENTS,
            "instrument mode is served only with extra.assetDeliveryMethod near-intents",
        ),
        Fault::AcceptedDeliveryMethod => Rejection::new(
            reason::REQUIREMENTS_MISMATCH,
            "accepted does not select the near-intents delivery the requirements use",
        ),
        Fault::NetworkOrAsset => Rejection::new(
            reason::REQUIREMENTS_MISMATCH,
            "accepted network or asset differs from paymentRequirements",
        ),
        Fault::RequestBinding => Rejection::new(
            reason::REQUEST_BINDING,
            "the request binding fields of paymentRequirements are incomplete or malformed",
        ),
        Fault::RequestMismatch => Rejection::new(
            reason::REQUEST_MISMATCH,
            "accepted request binding fields differ from paymentRequirements",
        ),
        Fault::Resource => {
            Rejection::new(reason::PAYLOAD, "paymentPayload.resource.url is required")
        }
    }
}

const QUOTE_REJECTION: Rejection = Rejection::new(
    reason::QUOTE_REQUEST,
    "the quote payload, its method fields, network, asset, request binding, resource.url or refundTo is invalid",
);

/// Parse one request of this method, running the structure check for its
/// payload kind.
///
/// `value` is the canonical v2 request the HTTP boundary accepted.
///
/// # Errors
///
/// Returns the [`Rejection`] the method prescribes for the first check that
/// fails.
pub fn parse(value: &Value) -> Result<Round<'_>, Rejection> {
    const MALFORMED: Rejection = Rejection::new(
        reason::PAYLOAD,
        "the request is not a canonical transaction-proof request",
    );
    let payment_payload = value.get("paymentPayload").ok_or(MALFORMED)?;
    let requirements = Entry::parse(value.get("paymentRequirements")).ok_or(MALFORMED)?;
    let accepted = Entry::parse(payment_payload.get("accepted")).ok_or(MALFORMED)?;
    let payload = payment_payload
        .get("payload")
        .and_then(Value::as_object)
        .ok_or(MALFORMED)?;
    let resource = payment_payload
        .get("resource")
        .and_then(|resource| resource.get("url"))
        .and_then(Value::as_str);
    let is_quote = payload.get("type").and_then(Value::as_str) == Some("quote");

    let (request_hash, resource) =
        shared_structure(&requirements, &accepted, resource).map_err(|fault| {
            if is_quote {
                QUOTE_REJECTION
            } else {
                transfer_rejection(fault)
            }
        })?;

    // The rest of `paymentRequirements` is the resource server's own entry. A
    // fault in it is the server's, whichever payload the client sent.
    if !requirements.is_unquoted() {
        return Err(Rejection::new(
            reason::INVALID_PAYMENT_REQUIREMENTS,
            "paymentRequirements must be the unquoted entry, with payTo x402:unresolved",
        ));
    }
    if !matches!(
        requirements.extra("internalNativeTransfers"),
        None | Some(Value::Bool(false))
    ) {
        return Err(Rejection::new(
            reason::INVALID_PAYMENT_REQUIREMENTS,
            "internal native transfers are not supported",
        ));
    }
    let server_destination = destination(&requirements).ok_or(Rejection::new(
        reason::INVALID_PAYMENT_REQUIREMENTS,
        "extra.destination must carry exactly network, asset, a positive amount and recipient",
    ))?;
    // The echo must have the defined shape, but only the server's object
    // supplies the terms for the quote, policy and credential checks.
    if destination(&accepted).is_none() {
        return Err(if is_quote {
            QUOTE_REJECTION
        } else {
            Rejection::new(
                reason::REQUIREMENTS_MISMATCH,
                "accepted must carry a well-formed extra.destination",
            )
        });
    }
    let terms = Terms {
        network: requirements.network,
        asset: requirements.asset.to_ascii_lowercase(),
        destination: server_destination,
        request_hash,
        resource,
        max_timeout_seconds: requirements.max_timeout_seconds,
    };

    if is_quote {
        if !accepted.is_unquoted() {
            return Err(QUOTE_REJECTION);
        }
        return quote_round(terms, payload).ok_or(QUOTE_REJECTION);
    }
    transfer_round(terms, &accepted, payload)
}

fn quote_round<'a>(terms: Terms<'a>, payload: &'a Map<String, Value>) -> Option<Round<'a>> {
    if payload
        .keys()
        .any(|key| !matches!(key.as_str(), "type" | "refundTo" | "slippageTolerance"))
    {
        return None;
    }
    // A refund address is where the client's funds go if the swap fails, and
    // nothing downstream can correct it. A mixed-case address must therefore
    // carry a valid EIP-55 checksum; a typo is refused here, not refunded to.
    let refund_to = payload
        .get("refundTo")
        .and_then(Value::as_str)
        .filter(|address| is_usable_evm_address(address))?;
    let slippage_tolerance = match payload.get("slippageTolerance") {
        None => None,
        // Basis points are whole numbers; a fractional or negative value is
        // refused rather than rounded.
        Some(value) => Some(u32::try_from(value.as_u64()?).ok()?),
    };
    Some(Round::Quote(QuoteRound {
        terms,
        refund_to,
        slippage_tolerance,
    }))
}

fn transfer_round<'a>(
    terms: Terms<'a>,
    accepted: &Entry<'a>,
    payload: &'a Map<String, Value>,
) -> Result<Round<'a>, Rejection> {
    const PAYLOAD: Rejection = Rejection::new(
        reason::PAYLOAD,
        "an instrument-mode payload carries exactly transactionId, a 0x-prefixed 32-byte hash",
    );
    const CREDENTIAL: Rejection = Rejection::new(
        reason::CREDENTIAL,
        "the operation token is missing, expired, or does not bind this instrument and terms",
    );
    if !exact_keys(payload, &["transactionId"]) {
        return Err(PAYLOAD);
    }
    let transaction_id = payload
        .get("transactionId")
        .and_then(Value::as_str)
        .filter(|id| is_transaction_hash(id))
        .ok_or(PAYLOAD)?;

    // The quoted entry carries a deposit cutoff. It is not the redemption
    // deadline: presentation remains possible through the token's expiry.
    if accepted
        .extra_text("refundDeadline")
        .is_none_or(|deadline| chrono::DateTime::parse_from_rfc3339(deadline).is_err())
    {
        return Err(Rejection::new(
            reason::REQUIREMENTS_MISMATCH,
            "the quoted entry must carry a valid refundDeadline",
        ));
    }

    // What follows is the instrument and its credential. A value that cannot
    // be one this facilitator quoted fails the credential check, before any
    // read of the network.
    if accepted.extra("depositMemo").is_some() || !is_usable_evm_address(accepted.pay_to) {
        return Err(CREDENTIAL);
    }
    let minimum_value = positive_amount(accepted.amount).ok_or(CREDENTIAL)?;
    let operation_token = accepted
        .extra_text("operationToken")
        .filter(|token| !token.is_empty())
        .ok_or(CREDENTIAL)?;
    Ok(Round::Transfer(TransferRound {
        terms,
        pay_to: accepted.pay_to.to_ascii_lowercase(),
        pay_to_wire: accepted.pay_to,
        amount: accepted.amount,
        minimum_value,
        operation_token,
        transaction_id,
        transaction: transaction_id.to_ascii_lowercase(),
    }))
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::json;

    use super::*;

    pub(crate) const ORIGIN_ASSET: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
    pub(crate) const DESTINATION_ASSET: &str =
        "17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1";
    pub(crate) const DEPOSIT: &str = "0x76b4c56085ED136a8744D52bE956396624a730E8";
    pub(crate) const REFUND_TO: &str = "0x2527D02599Ba641c19Fea793Cd0f9A6e8457c317";
    pub(crate) const TRANSACTION: &str =
        "0x9bcff372aee89b648c922b850573b22387c31d693079f5e37cd255814e2d615a";
    pub(crate) const RESOURCE: &str = "https://api.example.com/premium-data";

    pub(crate) fn unquoted_entry() -> Value {
        json!({
            "scheme": "exact",
            "network": "eip155:8453",
            "amount": "1005000",
            "asset": ORIGIN_ASSET,
            "payTo": "x402:unresolved",
            "maxTimeoutSeconds": 300,
            "extra": {
                "assetTransferMethod": "transaction-proof",
                "bindingMode": "instrument",
                "assetDeliveryMethod": "near-intents",
                "paymentFlow": "upfront",
                "destination": {
                    "network": "near:mainnet",
                    "asset": DESTINATION_ASSET,
                    "amount": "1000000",
                    "recipient": "merchant.near",
                },
            },
        })
    }

    pub(crate) fn quoted_entry(token: &str) -> Value {
        let mut entry = unquoted_entry();
        entry["payTo"] = json!(DEPOSIT);
        entry["amount"] = json!("1005333");
        entry["extra"]["refundDeadline"] = json!("2026-09-23T10:10:00Z");
        entry["extra"]["operationToken"] = json!(token);
        entry
    }

    pub(crate) fn quote_request() -> Value {
        json!({
            "x402Version": 2,
            "paymentPayload": {
                "x402Version": 2,
                "resource": { "url": RESOURCE },
                "accepted": unquoted_entry(),
                "payload": { "type": "quote", "refundTo": REFUND_TO, "slippageTolerance": 50 },
            },
            "paymentRequirements": unquoted_entry(),
        })
    }

    pub(crate) fn transfer_request(token: &str) -> Value {
        json!({
            "x402Version": 2,
            "paymentPayload": {
                "x402Version": 2,
                "resource": { "url": RESOURCE },
                "accepted": quoted_entry(token),
                "payload": { "transactionId": TRANSACTION },
            },
            "paymentRequirements": unquoted_entry(),
        })
    }

    fn set(mut value: Value, pointer: &str, replacement: Value) -> Value {
        if let Some(target) = value.pointer_mut(pointer) {
            *target = replacement;
        } else if let Some((parent, key)) = pointer.rsplit_once('/')
            && let Some(Value::Object(object)) = value.pointer_mut(parent)
        {
            object.insert(key.to_owned(), replacement);
        }
        value
    }

    fn unset(mut value: Value, pointer: &str) -> Value {
        if let Some((parent, key)) = pointer.rsplit_once('/')
            && let Some(Value::Object(object)) = value.pointer_mut(parent)
        {
            object.remove(key);
        }
        value
    }

    fn reason_of(value: &Value) -> Option<&'static str> {
        parse(value).err().map(|rejection| rejection.reason)
    }

    /// The checked-in fuzz seeds are this method's two requests. A seed that
    /// no longer parsed would leave the fuzzer starting from input the
    /// boundary refuses before this module ever sees it.
    #[test]
    fn the_fuzz_corpus_seeds_are_the_two_requests_of_this_method()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::config::PaymentIdentifierConfig;
        use crate::protocol::{EvmRoute, parse_request};

        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fuzz/corpus/parse_http_request");
        for (seed, is_quote) in [
            ("near_intents_quote_request.json", true),
            ("near_intents_transfer_request.json", false),
        ] {
            let body = std::fs::read(corpus.join(seed))?;
            let parsed = parse_request(&body, &PaymentIdentifierConfig::default(), false)
                .map_err(|error| std::io::Error::other(format!("{seed}: {error}")))?;
            assert_eq!(parsed.meta.evm_route, Some(EvmRoute::TransactionProof));
            let round = parse(&parsed.value)
                .map_err(|rejection| std::io::Error::other(rejection.reason))?;
            assert_eq!(matches!(round, Round::Quote(_)), is_quote, "{seed}");
        }
        Ok(())
    }

    #[test]
    fn a_quote_payload_parses_from_the_server_terms() -> Result<(), Box<dyn std::error::Error>> {
        let request = quote_request();
        let Round::Quote(round) = parse(&request).map_err(|rejection| rejection.reason)? else {
            return Err("expected a quote round".into());
        };
        assert_eq!(round.terms.network, "eip155:8453");
        assert_eq!(
            round.terms.asset,
            "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"
        );
        assert_eq!(round.terms.destination.recipient, "merchant.near");
        assert_eq!(round.terms.destination.amount, "1000000");
        assert_eq!(round.terms.request_hash, "");
        assert_eq!(round.terms.resource, RESOURCE);
        assert_eq!(round.terms.max_timeout_seconds, 300);
        assert_eq!(round.refund_to, REFUND_TO);
        assert_eq!(round.slippage_tolerance, Some(50));
        Ok(())
    }

    #[test]
    fn destination_terms_never_come_from_the_client() -> Result<(), Box<dyn std::error::Error>> {
        let request = set(
            quote_request(),
            "/paymentPayload/accepted/extra/destination/recipient",
            json!("attacker.near"),
        );
        let Round::Quote(round) = parse(&request).map_err(|rejection| rejection.reason)? else {
            return Err("expected a quote round".into());
        };
        assert_eq!(round.terms.destination.recipient, "merchant.near");
        Ok(())
    }

    #[test]
    fn the_echoed_destination_is_a_required_closed_object() {
        let path = "/paymentPayload/accepted/extra/destination";
        for (request, expected) in [
            (quote_request(), reason::QUOTE_REQUEST),
            (transfer_request("example"), reason::REQUIREMENTS_MISMATCH),
        ] {
            assert_eq!(reason_of(&unset(request.clone(), path)), Some(expected));
            let extended = set(request, &format!("{path}/memo"), json!("ignored"));
            assert_eq!(reason_of(&extended), Some(expected));
        }
    }

    #[test]
    fn every_quote_structure_fault_is_the_quote_request_code() {
        let accepted = "/paymentPayload/accepted";
        let requirements = "/paymentRequirements";
        let faults = [
            set(
                quote_request(),
                &format!("{accepted}/scheme"),
                json!("upto"),
            ),
            unset(
                quote_request(),
                &format!("{accepted}/extra/assetTransferMethod"),
            ),
            set(
                quote_request(),
                &format!("{accepted}/extra/bindingMode"),
                json!("signature"),
            ),
            unset(
                quote_request(),
                &format!("{requirements}/extra/bindingMode"),
            ),
            set(
                quote_request(),
                &format!("{requirements}/extra/paymentFlow"),
                json!("authorization"),
            ),
            unset(quote_request(), &format!("{accepted}/extra/paymentFlow")),
            unset(
                quote_request(),
                &format!("{requirements}/extra/assetDeliveryMethod"),
            ),
            set(
                quote_request(),
                &format!("{accepted}/extra/assetDeliveryMethod"),
                json!("other"),
            ),
            set(
                quote_request(),
                &format!("{accepted}/network"),
                json!("eip155:84532"),
            ),
            set(
                quote_request(),
                &format!("{accepted}/asset"),
                json!(DEPOSIT),
            ),
            set(
                quote_request(),
                &format!("{accepted}/extra/requestHash"),
                json!("0728d95cc572f28747725dbbb951cb49139051c4599e6e7dd3ddcd5d98488fa1"),
            ),
            unset(quote_request(), "/paymentPayload/resource"),
            set(quote_request(), "/paymentPayload/resource/url", json!("")),
            unset(quote_request(), "/paymentPayload/payload/refundTo"),
            set(
                quote_request(),
                "/paymentPayload/payload/refundTo",
                json!("merchant.near"),
            ),
            set(
                quote_request(),
                "/paymentPayload/payload/refundTo",
                json!("0x1234"),
            ),
            // One character of the checksummed address changed case.
            set(
                quote_request(),
                "/paymentPayload/payload/refundTo",
                json!("0x2527d02599Ba641c19Fea793Cd0f9A6e8457c317"),
            ),
            set(
                quote_request(),
                "/paymentPayload/payload/slippageTolerance",
                json!(50.5),
            ),
            set(
                quote_request(),
                "/paymentPayload/payload/slippageTolerance",
                json!(-1),
            ),
            set(
                quote_request(),
                "/paymentPayload/payload/slippageTolerance",
                json!("50"),
            ),
            set(
                quote_request(),
                "/paymentPayload/payload/extra",
                json!(true),
            ),
        ];
        for (index, request) in faults.iter().enumerate() {
            assert_eq!(
                reason_of(request),
                Some(reason::QUOTE_REQUEST),
                "fault {index}"
            );
        }
    }

    #[test]
    fn slippage_is_optional_in_a_quote_payload() -> Result<(), Box<dyn std::error::Error>> {
        let request = unset(quote_request(), "/paymentPayload/payload/slippageTolerance");
        let Round::Quote(round) = parse(&request).map_err(|rejection| rejection.reason)? else {
            return Err("expected a quote round".into());
        };
        assert_eq!(round.slippage_tolerance, None);
        Ok(())
    }

    #[test]
    fn unquoted_entries_cannot_carry_a_resolved_instrument() {
        for (field, value) in [
            ("payTo", json!(DEPOSIT)),
            ("extra/operationToken", json!("stale")),
            ("extra/depositMemo", json!("")),
            ("extra/refundDeadline", json!("2026-09-23T10:10:00Z")),
        ] {
            let accepted = set(
                quote_request(),
                &format!("/paymentPayload/accepted/{field}"),
                value.clone(),
            );
            assert_eq!(reason_of(&accepted), Some(reason::QUOTE_REQUEST));
            for request in [quote_request(), transfer_request("example")] {
                let server = set(
                    request,
                    &format!("/paymentRequirements/{field}"),
                    value.clone(),
                );
                assert_eq!(
                    reason_of(&server),
                    Some(reason::INVALID_PAYMENT_REQUIREMENTS)
                );
            }
        }
    }

    #[test]
    fn unusable_usdc_deposit_and_refund_addresses_are_rejected() {
        for address in [
            "0x0000000000000000000000000000000000000000",
            "0x2527d02599Ba641c19Fea793Cd0f9A6e8457c317",
        ] {
            let quote = set(
                quote_request(),
                "/paymentPayload/payload/refundTo",
                json!(address),
            );
            assert_eq!(reason_of(&quote), Some(reason::QUOTE_REQUEST));
            let transfer = set(
                transfer_request("example"),
                "/paymentPayload/accepted/payTo",
                json!(address),
            );
            assert_eq!(reason_of(&transfer), Some(reason::CREDENTIAL));
        }
    }

    #[test]
    fn quoted_entries_need_a_deposit_cutoff() {
        let path = "/paymentPayload/accepted/extra/refundDeadline";
        for request in [
            unset(transfer_request("example"), path),
            set(transfer_request("example"), path, json!("invalid")),
            set(transfer_request("example"), path, json!(42)),
        ] {
            assert_eq!(reason_of(&request), Some(reason::REQUIREMENTS_MISMATCH));
        }
    }

    #[test]
    fn debug_output_never_includes_the_bearer_credential() -> Result<(), &'static str> {
        let marker = "private-credential-placeholder";
        let request = transfer_request(marker);
        let round = parse(&request).map_err(|rejection| rejection.reason)?;
        assert!(!format!("{round:?}").contains(marker));
        Ok(())
    }

    #[test]
    fn the_server_entry_must_be_the_unquoted_one_with_usable_terms() {
        let requirements = "/paymentRequirements";
        for request in [
            set(
                quote_request(),
                &format!("{requirements}/payTo"),
                json!(DEPOSIT),
            ),
            set(
                transfer_request("k1.1.x"),
                &format!("{requirements}/payTo"),
                json!(DEPOSIT),
            ),
            unset(
                quote_request(),
                &format!("{requirements}/extra/destination"),
            ),
            unset(
                quote_request(),
                &format!("{requirements}/extra/destination/recipient"),
            ),
            set(
                quote_request(),
                &format!("{requirements}/extra/destination/amount"),
                json!("0"),
            ),
            set(
                quote_request(),
                &format!("{requirements}/extra/destination/amount"),
                json!("1.5"),
            ),
            set(
                quote_request(),
                &format!("{requirements}/extra/destination/amount"),
                json!("01000000"),
            ),
            set(
                quote_request(),
                &format!("{requirements}/extra/destination/amount"),
                json!(1000),
            ),
            set(
                quote_request(),
                &format!("{requirements}/extra/destination/memo"),
                json!("x"),
            ),
            set(
                quote_request(),
                &format!("{requirements}/extra/internalNativeTransfers"),
                json!(true),
            ),
            set(
                quote_request(),
                &format!("{requirements}/extra/internalNativeTransfers"),
                json!("false"),
            ),
        ] {
            assert_eq!(
                reason_of(&request),
                Some(reason::INVALID_PAYMENT_REQUIREMENTS)
            );
        }
    }

    #[test]
    fn a_transfer_payload_parses_with_canonical_instrument_values()
    -> Result<(), Box<dyn std::error::Error>> {
        let request = transfer_request("k1.1790244600.mac");
        let Round::Transfer(round) = parse(&request).map_err(|rejection| rejection.reason)? else {
            return Err("expected a transfer round".into());
        };
        assert_eq!(round.pay_to, "0x76b4c56085ed136a8744d52be956396624a730e8");
        assert_eq!(round.pay_to_wire, DEPOSIT);
        assert_eq!(round.amount, "1005333");
        assert_eq!(round.minimum_value, 1_005_333);
        assert_eq!(round.transaction, TRANSACTION);
        assert_eq!(round.operation_token, "k1.1790244600.mac");
        assert_eq!(round.transaction_id, TRANSACTION);
        assert_eq!(
            round.consumption_key(),
            "eip155:8453:0x76b4c56085ed136a8744d52be956396624a730e8"
        );
        // The payer may write the hash and address in any hexadecimal case;
        // the instrument key is always the canonical lowercase form.
        let shouting = set(
            transfer_request("k1.1790244600.mac"),
            "/paymentPayload/accepted/payTo",
            json!(DEPOSIT.to_ascii_uppercase().replacen("0X", "0x", 1)),
        );
        let Round::Transfer(upper) = parse(&shouting).map_err(|rejection| rejection.reason)? else {
            return Err("expected a transfer round".into());
        };
        assert_eq!(upper.consumption_key(), round.consumption_key());
        Ok(())
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn transfer_structure_faults_use_the_method_codes() {
        let accepted = "/paymentPayload/accepted";
        let requirements = "/paymentRequirements";
        let token = "k1.1790244600.mac";
        let hash = json!("0728d95cc572f28747725dbbb951cb49139051c4599e6e7dd3ddcd5d98488fa1");
        for (request, expected) in [
            (
                set(
                    transfer_request(token),
                    &format!("{accepted}/extra/paymentFlow"),
                    json!("authorization"),
                ),
                reason::PAYMENT_FLOW,
            ),
            (
                unset(
                    transfer_request(token),
                    &format!("{requirements}/extra/paymentFlow"),
                ),
                reason::PAYMENT_FLOW,
            ),
            (
                set(
                    transfer_request(token),
                    &format!("{accepted}/extra/bindingMode"),
                    json!("signature"),
                ),
                reason::BINDING_MODE,
            ),
            (
                set(
                    transfer_request(token),
                    &format!("{requirements}/extra/bindingMode"),
                    json!("commitment"),
                ),
                reason::BINDING_MODE,
            ),
            (
                unset(
                    transfer_request(token),
                    &format!("{accepted}/extra/bindingMode"),
                ),
                reason::BINDING_MODE,
            ),
            (
                set(
                    transfer_request(token),
                    &format!("{accepted}/extra/bindingMode"),
                    json!(7),
                ),
                reason::BINDING_MODE,
            ),
            (
                unset(
                    transfer_request(token),
                    &format!("{requirements}/extra/assetDeliveryMethod"),
                ),
                reason::INVALID_PAYMENT_REQUIREMENTS,
            ),
            (
                unset(
                    transfer_request(token),
                    &format!("{accepted}/extra/assetDeliveryMethod"),
                ),
                reason::REQUIREMENTS_MISMATCH,
            ),
            (
                unset(
                    transfer_request(token),
                    &format!("{accepted}/extra/assetTransferMethod"),
                ),
                reason::REQUIREMENTS_MISMATCH,
            ),
            (
                set(
                    transfer_request(token),
                    &format!("{accepted}/network"),
                    json!("eip155:84532"),
                ),
                reason::REQUIREMENTS_MISMATCH,
            ),
            (
                set(
                    transfer_request(token),
                    &format!("{accepted}/asset"),
                    json!(DEPOSIT),
                ),
                reason::REQUIREMENTS_MISMATCH,
            ),
            (
                set(
                    transfer_request(token),
                    &format!("{requirements}/extra/requestHash"),
                    hash.clone(),
                ),
                reason::REQUEST_BINDING,
            ),
            (
                set(
                    transfer_request(token),
                    &format!("{accepted}/extra/requestHash"),
                    hash,
                ),
                reason::REQUEST_MISMATCH,
            ),
            (
                unset(transfer_request(token), "/paymentPayload/resource"),
                reason::PAYLOAD,
            ),
        ] {
            assert_eq!(reason_of(&request), Some(expected));
        }
    }

    #[test]
    fn transfer_payloads_carry_exactly_one_well_formed_transaction_id() {
        let token = "k1.1790244600.mac";
        let payload = "/paymentPayload/payload";
        for request in [
            set(transfer_request(token), payload, json!({})),
            set(
                transfer_request(token),
                payload,
                json!({ "transactionId": TRANSACTION, "payer": REFUND_TO }),
            ),
            set(
                transfer_request(token),
                payload,
                json!({ "transactionId": TRANSACTION, "type": "transfer" }),
            ),
            set(
                transfer_request(token),
                payload,
                json!({ "transactionId": &TRANSACTION[2..] }),
            ),
            set(
                transfer_request(token),
                payload,
                json!({ "transactionId": "0x1234" }),
            ),
            set(
                transfer_request(token),
                payload,
                json!({ "transactionId": format!("0x{}", "zz".repeat(32)) }),
            ),
            set(
                transfer_request(token),
                payload,
                json!({ "transactionId": 7 }),
            ),
        ] {
            assert_eq!(reason_of(&request), Some(reason::PAYLOAD));
        }
    }

    #[test]
    fn an_instrument_this_facilitator_cannot_have_quoted_fails_the_credential_check() {
        let accepted = "/paymentPayload/accepted";
        for request in [
            unset(
                transfer_request("k1.1.x"),
                &format!("{accepted}/extra/operationToken"),
            ),
            set(
                transfer_request("k1.1.x"),
                &format!("{accepted}/extra/operationToken"),
                json!(""),
            ),
            set(
                transfer_request("k1.1.x"),
                &format!("{accepted}/extra/operationToken"),
                json!(7),
            ),
            // The EVM binding has no memo. Accepting even an empty one would
            // give a single deposit address a second consumption key.
            set(
                transfer_request("k1.1.x"),
                &format!("{accepted}/extra/depositMemo"),
                json!(""),
            ),
            set(
                transfer_request("k1.1.x"),
                &format!("{accepted}/extra/depositMemo"),
                json!("7"),
            ),
            set(
                transfer_request("k1.1.x"),
                &format!("{accepted}/payTo"),
                json!("x402:unresolved"),
            ),
            set(
                transfer_request("k1.1.x"),
                &format!("{accepted}/payTo"),
                json!("merchant.near"),
            ),
            set(
                transfer_request("k1.1.x"),
                &format!("{accepted}/amount"),
                json!("9".repeat(80)),
            ),
            set(
                transfer_request("k1.1.x"),
                &format!("{accepted}/amount"),
                json!("01005333"),
            ),
            set(
                transfer_request("k1.1.x"),
                &format!("{accepted}/amount"),
                json!("0"),
            ),
        ] {
            assert_eq!(reason_of(&request), Some(reason::CREDENTIAL));
        }
    }

    fn bound(profile: &str, parameters: &Value) -> Value {
        let hash = json!("0728d95cc572f28747725dbbb951cb49139051c4599e6e7dd3ddcd5d98488fa1");
        let mut request = transfer_request("k1.1790244600.mac");
        for entry in ["/paymentRequirements", "/paymentPayload/accepted"] {
            request = set(
                request,
                &format!("{entry}/extra/requestBindingProfile"),
                json!(profile),
            );
            request = set(
                request,
                &format!("{entry}/extra/requestBindingParams"),
                parameters.clone(),
            );
            request = set(request, &format!("{entry}/extra/requestHash"), hash.clone());
        }
        request
    }

    #[test]
    fn a_well_formed_request_binding_is_carried_into_the_terms()
    -> Result<(), Box<dyn std::error::Error>> {
        for request in [
            bound("http:1", &json!({ "headers": [] })),
            bound(
                "http:1",
                &json!({ "headers": ["content-type", "x-account"] }),
            ),
            bound(
                "mcp:1",
                &json!({ "server": "https://mcp.example.com/v1", "metadata": [] }),
            ),
            bound(
                "mcp:1",
                &json!({ "server": "https://mcp.example.com", "metadata": ["a", "b"] }),
            ),
        ] {
            let Round::Transfer(round) = parse(&request).map_err(|rejection| rejection.reason)?
            else {
                return Err("expected a transfer round".into());
            };
            assert_eq!(
                round.terms.request_hash,
                "0728d95cc572f28747725dbbb951cb49139051c4599e6e7dd3ddcd5d98488fa1"
            );
        }
        Ok(())
    }

    #[test]
    fn malformed_request_bindings_are_rejected() {
        for request in [
            bound("http:2", &json!({ "headers": [] })),
            bound("http:1", &json!({})),
            bound("http:1", &json!({ "headers": [], "extra": 1 })),
            bound("http:1", &json!({ "headers": ["x-b", "x-a"] })),
            bound("http:1", &json!({ "headers": ["x-a", "x-a"] })),
            bound("http:1", &json!({ "headers": ["X-Account"] })),
            bound("http:1", &json!({ "headers": ["payment-signature"] })),
            bound("http:1", &json!({ "headers": [""] })),
            bound("http:1", &json!({ "headers": [7] })),
            bound("mcp:1", &json!({ "server": "not a uri", "metadata": [] })),
            bound(
                "mcp:1",
                &json!({ "server": "https://user@mcp.example.com", "metadata": [] }),
            ),
            bound(
                "mcp:1",
                &json!({ "server": "https://mcp.example.com/#frag", "metadata": [] }),
            ),
            bound(
                "mcp:1",
                &json!({ "server": "https://mcp.example.com", "metadata": ["progressToken"] }),
            ),
            bound(
                "mcp:1",
                &json!({ "server": "https://mcp.example.com", "metadata": ["x402/payment"] }),
            ),
            bound("mcp:1", &json!({ "server": "https://mcp.example.com" })),
            set(
                bound("http:1", &json!({ "headers": [] })),
                "/paymentRequirements/extra/requestHash",
                json!("0728D95CC572F28747725DBBB951CB49139051C4599E6E7DD3DDCD5D98488FA1"),
            ),
        ] {
            assert_eq!(reason_of(&request), Some(reason::REQUEST_BINDING));
        }
        let only_some = unset(
            bound("http:1", &json!({ "headers": [] })),
            "/paymentRequirements/extra/requestBindingParams",
        );
        assert_eq!(reason_of(&only_some), Some(reason::REQUEST_BINDING));
        let differing = set(
            bound("http:1", &json!({ "headers": [] })),
            "/paymentPayload/accepted/extra/requestBindingParams",
            json!({ "headers": ["x-account"] }),
        );
        assert_eq!(reason_of(&differing), Some(reason::REQUEST_MISMATCH));
    }
}
