//! Transfer identification for the client-submitted `transaction-proof`
//! asset transfer method (the EVM binding in upstream `scheme_exact_evm.md`,
//! section 4).
//!
//! The client broadcasts its own ERC-20 transfer and presents the transaction
//! hash; the facilitator signs and pays nothing. This module holds the pure
//! half of that check: strict receipt parsing, the ERC-20 `Transfer` log match,
//! dual-reader agreement, and the confirmation-depth decision.
//! [`EvmChainProvider::observe_transfer`](crate::provider::EvmChainProvider::observe_transfer)
//! performs the reads.
//!
//! Only the ERC-20 form is implemented. The facilitator is pinned to one
//! configured token contract, so the native-ETH and call-trace forms of the
//! binding do not apply.
//!
//! Receipt identity is parsed strictly, as for the facilitator's own
//! submissions. The fee fields those need (`effectiveGasPrice`, Base `l1Fee`)
//! are deliberately not read here: the payer chose the transaction type and
//! the facilitator owes no gas for it.

use alloy_primitives::{Address, B256, Bytes, U256, b256};
use serde_json::Value;

use crate::provider::{EvmRpcError, canonical_quantity_digits};

type RpcObject = serde_json::Map<String, Value>;

/// `keccak256("Transfer(address,address,uint256)")`.
const TRANSFER_TOPIC: B256 =
    b256!("0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef");

/// What a presented transaction must contain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransferProofQuery {
    /// The presented transaction hash.
    pub transaction: B256,
    /// The account the transfer must credit.
    pub pay_to: Address,
    /// The least value one `Transfer` log must carry, in atomic units.
    pub minimum_value: U256,
}

impl TransferProofQuery {
    /// Build a query from the neutral forms the settlement engine holds: a
    /// `0x`-prefixed 32-byte transaction hash, a `0x`-prefixed 20-byte address
    /// (either hexadecimal case), and an atomic amount.
    ///
    /// Returns `None` when a string is not exactly that form.
    #[must_use]
    pub fn from_wire(transaction: &str, pay_to: &str, minimum_value: u128) -> Option<Self> {
        let prefixed = |value: &str, hex_digits: usize| {
            value.strip_prefix("0x").is_some_and(|hex| {
                hex.len() == hex_digits && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
        };
        if !prefixed(transaction, 64) || !prefixed(pay_to, 40) {
            return None;
        }
        Some(Self {
            transaction: transaction.parse().ok()?,
            pay_to: pay_to.parse().ok()?,
            minimum_value: U256::from(minimum_value),
        })
    }
}

/// Whether the letter case of a `0x`-prefixed 20-byte address is consistent
/// with EIP-55: all lowercase, all uppercase, or exactly the checksum casing.
///
/// A mixed-case address whose casing is not the checksum is the signature of
/// a mistyped or corrupted address. Returns `false` for anything that is not
/// a `0x`-prefixed 20-byte hexadecimal string.
#[must_use]
pub fn checksum_is_consistent(address: &str) -> bool {
    let Some(hex) = address.strip_prefix("0x") else {
        return false;
    };
    if hex.len() != 40 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    let has_lower = hex.bytes().any(|byte| byte.is_ascii_lowercase());
    let has_upper = hex.bytes().any(|byte| byte.is_ascii_uppercase());
    if !(has_lower && has_upper) {
        return true;
    }
    Address::parse_checksummed(address, None).is_ok()
}

/// A transfer both readers agree on, at or beyond the confirmation depth.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConfirmedTransfer {
    /// The `from` of the matching `Transfer` log: the debited account as
    /// observed on chain. It is not authenticated as the presenter.
    pub payer: Address,
    /// The value the matching log carries.
    pub value: U256,
    /// The block that includes the transaction.
    pub block_number: u64,
    /// Depth of that block below the conservative head, counting itself.
    pub confirmations: u64,
}

/// The facilitator's answer about one presented transaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferProofStatus {
    /// Neither reader recognizes the transaction or has a receipt.
    NotFound,
    /// Known to at least one reader, but the readers do not yet agree on
    /// inclusion at the required depth. Nothing may be concluded yet.
    Pending,
    /// Both readers report receipt `status` 0.
    Reverted,
    /// The transaction succeeded without a `Transfer` of the asset to `pay_to`.
    NoMatchingTransfer,
    /// Every `Transfer` of the asset to `pay_to` is below the minimum value.
    InsufficientValue,
    /// A matching transfer is final under the configured depth policy.
    Confirmed(ConfirmedTransfer),
}

/// How one receipt answers the query, independent of depth.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TransferMatch {
    Reverted,
    NoMatchingTransfer,
    InsufficientValue,
    Matched {
        payer: Address,
        value: U256,
        log_index: u64,
    },
}

/// The receipt facts two readers must agree on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProofReceipt {
    pub(crate) block_number: u64,
    pub(crate) block_hash: B256,
    pub(crate) outcome: TransferMatch,
}

/// One reader's view of the presented transaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProofObservation {
    /// No receipt.
    Absent,
    /// The reader recognizes the transaction but has no mined receipt yet.
    Pending,
    Included(ProofReceipt),
}

/// Both readers' views, reconciled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MergedProof {
    NotFound,
    /// A blockless receipt or only one reader reports inclusion.
    Pending,
    Included(ProofReceipt),
}

fn parse_quantity(value: &Value, field: &'static str) -> Result<u64, EvmRpcError> {
    let digits = value
        .as_str()
        .and_then(|raw| raw.strip_prefix("0x"))
        .ok_or(EvmRpcError::InvalidReceipt(field))?;
    if !canonical_quantity_digits(digits) {
        return Err(EvmRpcError::InvalidReceipt(field));
    }
    u64::from_str_radix(digits, 16).map_err(|_| EvmRpcError::InvalidReceipt(field))
}

fn parse_data<T: std::str::FromStr>(
    value: Option<&Value>,
    field: &'static str,
) -> Result<T, EvmRpcError> {
    value
        .and_then(Value::as_str)
        .filter(|raw| raw.starts_with("0x") && raw.len().is_multiple_of(2))
        .and_then(|raw| raw.parse().ok())
        .ok_or(EvmRpcError::InvalidReceipt(field))
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct ReceiptIdentity {
    transaction: B256,
    block_number: u64,
    block_hash: B256,
}

impl ReceiptIdentity {
    fn parse(object: &RpcObject) -> Result<Self, EvmRpcError> {
        Ok(Self {
            transaction: parse_data(object.get("transactionHash"), "transactionHash")?,
            block_number: parse_quantity(
                object
                    .get("blockNumber")
                    .ok_or(EvmRpcError::InvalidReceipt("blockNumber"))?,
                "blockNumber",
            )?,
            block_hash: parse_data(object.get("blockHash"), "blockHash")?,
        })
    }
}

/// The address an indexed `address` topic encodes, or `None` when the upper
/// twelve bytes are not zero and it therefore is not a canonical address word.
fn topic_address(topic: &B256) -> Option<Address> {
    let (padding, address) = topic.as_slice().split_at(12);
    padding
        .iter()
        .all(|byte| *byte == 0)
        .then(|| Address::from_slice(address))
}

struct TransferLog {
    from: Address,
    to: Address,
    value: U256,
    log_index: u64,
}

/// Parse one receipt log strictly, returning the ERC-20 transfer it encodes
/// when it is one emitted by `asset`. Any other well-formed log is `None`.
fn parse_log(
    asset: Address,
    receipt: ReceiptIdentity,
    log: &Value,
) -> Result<Option<TransferLog>, EvmRpcError> {
    let object = log
        .as_object()
        .ok_or(EvmRpcError::InvalidReceipt("log object"))?;
    // A stale log from a different transaction or fork cannot be evidence
    // for this receipt, even if both readers agree on the enclosing block.
    if ReceiptIdentity::parse(object)? != receipt {
        return Err(EvmRpcError::InvalidReceipt("log identity mismatch"));
    }
    match object.get("removed") {
        None | Some(Value::Bool(false)) => {}
        // A canonical receipt never lists a log removed by a reorganization.
        Some(_) => return Err(EvmRpcError::InvalidReceipt("removed log")),
    }
    let emitter: Address = parse_data(object.get("address"), "log address")?;
    let topics = object
        .get("topics")
        .and_then(Value::as_array)
        .filter(|topics| topics.len() <= 4)
        .ok_or(EvmRpcError::InvalidReceipt("log topics"))?
        .iter()
        .map(|topic| parse_data(Some(topic), "log topics"))
        .collect::<Result<Vec<B256>, _>>()?;
    let data: Bytes = parse_data(object.get("data"), "log data")?;
    if emitter != asset || topics.first() != Some(&TRANSFER_TOPIC) {
        return Ok(None);
    }
    // The configured ERC-20's Transfer event has one fixed ABI. A corrupted
    // match cannot establish that the payer sent nothing.
    let [_, from, to] = topics.as_slice() else {
        return Err(EvmRpcError::InvalidReceipt("Transfer topics"));
    };
    if data.len() != 32 {
        return Err(EvmRpcError::InvalidReceipt("Transfer data"));
    }
    let (Some(from), Some(to)) = (topic_address(from), topic_address(to)) else {
        return Err(EvmRpcError::InvalidReceipt("Transfer address padding"));
    };
    Ok(Some(TransferLog {
        from,
        to,
        value: U256::from_be_slice(&data),
        log_index: parse_quantity(
            object
                .get("logIndex")
                .ok_or(EvmRpcError::InvalidReceipt("logIndex"))?,
            "logIndex",
        )?,
    }))
}

/// Parse one reader's `eth_getTransactionReceipt` result for `query`.
///
/// The first `Transfer` of `asset` to `query.pay_to` carrying at least
/// `query.minimum_value` is the match, and its `from` is the payer. Values are
/// never summed across logs: the binding requires one log that covers the
/// amount.
pub(crate) fn parse_proof_receipt(
    query: &TransferProofQuery,
    asset: Address,
    value: Option<Value>,
) -> Result<ProofObservation, EvmRpcError> {
    let Some(value) = value else {
        return Ok(ProofObservation::Absent);
    };
    let object = value
        .as_object()
        .ok_or(EvmRpcError::InvalidReceipt("receipt object"))?;
    if object.get("blockNumber") == Some(&Value::Null) {
        let transaction: B256 = parse_data(object.get("transactionHash"), "transactionHash")?;
        if transaction != query.transaction || object.get("blockHash").is_some_and(|v| !v.is_null())
        {
            return Err(EvmRpcError::InvalidReceipt("pending receipt identity"));
        }
        return Ok(ProofObservation::Pending);
    }
    let receipt = ReceiptIdentity::parse(object)?;
    if receipt.transaction != query.transaction {
        return Err(EvmRpcError::InvalidReceipt("transactionHash mismatch"));
    }
    let succeeded = match parse_quantity(
        object
            .get("status")
            .ok_or(EvmRpcError::InvalidReceipt("status"))?,
        "status",
    )? {
        0 => false,
        1 => true,
        _ => return Err(EvmRpcError::InvalidReceipt("status value")),
    };
    let logs = object
        .get("logs")
        .and_then(Value::as_array)
        .ok_or(EvmRpcError::InvalidReceipt("logs"))?;
    let mut credited = false;
    let mut matched = None;
    for log in logs {
        let Some(transfer) = parse_log(asset, receipt, log)? else {
            continue;
        };
        if transfer.to != query.pay_to {
            continue;
        }
        credited = true;
        if matched.is_none() && transfer.value >= query.minimum_value {
            matched = Some(TransferMatch::Matched {
                payer: transfer.from,
                value: transfer.value,
                log_index: transfer.log_index,
            });
        }
    }
    let outcome = if !succeeded {
        TransferMatch::Reverted
    } else if let Some(matched) = matched {
        matched
    } else if credited {
        TransferMatch::InsufficientValue
    } else {
        TransferMatch::NoMatchingTransfer
    };
    Ok(ProofObservation::Included(ProofReceipt {
        block_number: receipt.block_number,
        block_hash: receipt.block_hash,
        outcome,
    }))
}

/// A null receipt alone does not distinguish a dropped transaction from one
/// still in the mempool. A transaction lookup can establish only that we
/// should wait. In particular, its sender is never evidence of the payer.
pub(crate) fn unreceipted_transaction(
    expected: B256,
    chain_id: u64,
    value: Option<&Value>,
) -> Result<ProofObservation, EvmRpcError> {
    let Some(value) = value else {
        return Ok(ProofObservation::Absent);
    };
    let hash: B256 = parse_data(value.get("hash"), "hash")
        .map_err(|_| EvmRpcError::InvalidTransaction("hash"))?;
    if hash != expected {
        return Err(EvmRpcError::InvalidTransaction("hash mismatch"));
    }
    // A legacy transaction can omit chainId. The head read still checks
    // that both endpoints are serving the configured chain.
    if let Some(id) = value.get("chainId")
        && parse_quantity(id, "chainId").ok() != Some(chain_id)
    {
        return Err(EvmRpcError::InvalidTransaction("chainId"));
    }
    Ok(ProofObservation::Pending)
}

/// Reconcile the two readers. Agreement is required on the block and on the
/// transfer facts; a presence difference waits, exactly as it does for the
/// facilitator's own submissions.
pub(crate) fn merge_proofs(
    primary: ProofObservation,
    backup: ProofObservation,
) -> Result<MergedProof, EvmRpcError> {
    match (primary, backup) {
        (ProofObservation::Absent, ProofObservation::Absent) => Ok(MergedProof::NotFound),
        (ProofObservation::Included(primary), ProofObservation::Included(backup))
            if primary == backup =>
        {
            Ok(MergedProof::Included(primary))
        }
        (ProofObservation::Included(_), ProofObservation::Included(_)) => {
            Err(EvmRpcError::ReaderDisagreement("transfer receipt facts"))
        }
        _ => Ok(MergedProof::Pending),
    }
}

/// Everything except a matched transfer can be classified without computing
/// confirmation depth.
pub(crate) fn settled_without_depth(
    merged: MergedProof,
) -> Result<TransferProofStatus, ProofReceipt> {
    match merged {
        MergedProof::NotFound => Ok(TransferProofStatus::NotFound),
        MergedProof::Pending => Ok(TransferProofStatus::Pending),
        MergedProof::Included(receipt) => match receipt.outcome {
            TransferMatch::Reverted => Ok(TransferProofStatus::Reverted),
            TransferMatch::NoMatchingTransfer => Ok(TransferProofStatus::NoMatchingTransfer),
            TransferMatch::InsufficientValue => Ok(TransferProofStatus::InsufficientValue),
            TransferMatch::Matched { .. } => Err(receipt),
        },
    }
}

/// Apply the confirmation-depth policy to a matched transfer.
///
/// `rechecked` is the readers' view after the conservative head was read. The
/// transfer is final only when that view is unchanged, so a receipt that moves
/// or disappears between the two reads can never be confirmed. A head behind
/// the including block is likewise only pending.
pub(crate) fn classify_matched_transfer(
    first: ProofReceipt,
    rechecked: MergedProof,
    head_block: u64,
    required_confirmations: u64,
) -> Result<TransferProofStatus, EvmRpcError> {
    if required_confirmations == 0 {
        return Err(EvmRpcError::InvalidConfirmations);
    }
    let TransferMatch::Matched { payer, value, .. } = first.outcome else {
        return Ok(TransferProofStatus::Pending);
    };
    if rechecked != MergedProof::Included(first) {
        return Ok(TransferProofStatus::Pending);
    }
    let Some(depth) = head_block.checked_sub(first.block_number) else {
        return Ok(TransferProofStatus::Pending);
    };
    let confirmations = depth.saturating_add(1);
    if confirmations < required_confirmations {
        return Ok(TransferProofStatus::Pending);
    }
    Ok(TransferProofStatus::Confirmed(ConfirmedTransfer {
        payer,
        value,
        block_number: first.block_number,
        confirmations,
    }))
}

#[cfg(test)]
mod tests {
    use alloy_primitives::address;
    use serde_json::json;

    use super::*;

    const ASSET: Address = address!("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913");
    const PAY_TO: Address = address!("0x76b4c56085ed136a8744d52be956396624a730e8");
    const PAYER: Address = address!("0x2527d02599ba641c19fea793cd0f9a6e8457c317");
    const OTHER: Address = address!("0x00000000000000000000000000000000000000aa");
    const TRANSACTION: B256 =
        b256!("0x9bcff372aee89b648c922b850573b22387c31d693079f5e37cd255814e2d615a");
    const BLOCK_HASH: B256 =
        b256!("0x1111111111111111111111111111111111111111111111111111111111111111");

    fn query(minimum: u64) -> TransferProofQuery {
        TransferProofQuery {
            transaction: TRANSACTION,
            pay_to: PAY_TO,
            minimum_value: U256::from(minimum),
        }
    }

    fn word(address: Address) -> String {
        format!("0x{}{}", "0".repeat(24), hex(address.as_slice()))
    }

    fn hex(bytes: &[u8]) -> String {
        ::hex::encode(bytes)
    }

    fn transfer_log(emitter: Address, from: Address, to: Address, value: u64) -> serde_json::Value {
        json!({
            "transactionHash": TRANSACTION.to_string(),
            "blockNumber": "0x64",
            "blockHash": BLOCK_HASH.to_string(),
            "address": format!("0x{}", hex(emitter.as_slice())),
            "topics": [format!("0x{}", hex(TRANSFER_TOPIC.as_slice())), word(from), word(to)],
            "data": format!("0x{}", hex(&U256::from(value).to_be_bytes::<32>())),
            "logIndex": "0x0",
            "removed": false,
        })
    }

    fn receipt(status: &str, logs: &[serde_json::Value]) -> serde_json::Value {
        json!({
            "transactionHash": format!("0x{}", hex(TRANSACTION.as_slice())),
            "blockNumber": "0x64",
            "blockHash": format!("0x{}", hex(BLOCK_HASH.as_slice())),
            "status": status,
            "logs": logs,
            // Any transaction type qualifies, so the fee fields are optional.
            "type": "0x2",
        })
    }

    fn outcome(
        minimum: u64,
        value: serde_json::Value,
    ) -> Result<TransferMatch, Box<dyn std::error::Error>> {
        match parse_proof_receipt(&query(minimum), ASSET, Some(value))? {
            ProofObservation::Included(receipt) => Ok(receipt.outcome),
            ProofObservation::Absent | ProofObservation::Pending => {
                Err("receipt was not mined".into())
            }
        }
    }

    fn included(outcome: TransferMatch) -> ProofReceipt {
        ProofReceipt {
            block_number: 100,
            block_hash: BLOCK_HASH,
            outcome,
        }
    }

    fn matched() -> TransferMatch {
        TransferMatch::Matched {
            payer: PAYER,
            value: U256::from(1_005_000_u64),
            log_index: 0,
        }
    }

    #[test]
    fn a_covering_transfer_reports_the_log_sender_as_payer()
    -> Result<(), Box<dyn std::error::Error>> {
        let value = receipt("0x1", &[transfer_log(ASSET, PAYER, PAY_TO, 1_005_000)]);
        assert_eq!(outcome(1_005_000, value)?, matched());
        Ok(())
    }

    #[test]
    fn overpayment_is_accepted_and_the_first_covering_log_wins()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut first_cover = transfer_log(ASSET, PAYER, PAY_TO, 2_000_000);
        first_cover["logIndex"] = json!("0x1");
        let mut second_cover = transfer_log(ASSET, OTHER, PAY_TO, 3_000_000);
        second_cover["logIndex"] = json!("0x2");
        let value = receipt(
            "0x1",
            &[
                transfer_log(ASSET, OTHER, PAY_TO, 10),
                first_cover,
                second_cover,
            ],
        );
        assert_eq!(
            outcome(1_005_000, value)?,
            TransferMatch::Matched {
                payer: PAYER,
                value: U256::from(2_000_000_u64),
                log_index: 1,
            }
        );
        Ok(())
    }

    #[test]
    fn transfers_are_never_summed_to_reach_the_amount() -> Result<(), Box<dyn std::error::Error>> {
        let value = receipt(
            "0x1",
            &[
                transfer_log(ASSET, PAYER, PAY_TO, 600_000),
                transfer_log(ASSET, PAYER, PAY_TO, 600_000),
            ],
        );
        assert_eq!(outcome(1_005_000, value)?, TransferMatch::InsufficientValue);
        Ok(())
    }

    #[test]
    fn another_token_or_another_recipient_is_not_a_match() -> Result<(), Box<dyn std::error::Error>>
    {
        let value = receipt(
            "0x1",
            &[
                transfer_log(OTHER, PAYER, PAY_TO, 5_000_000),
                transfer_log(ASSET, PAYER, OTHER, 5_000_000),
            ],
        );
        assert_eq!(
            outcome(1_005_000, value)?,
            TransferMatch::NoMatchingTransfer
        );
        Ok(())
    }

    #[test]
    fn a_reverted_transaction_is_never_a_match() -> Result<(), Box<dyn std::error::Error>> {
        let value = receipt("0x0", &[transfer_log(ASSET, PAYER, PAY_TO, 5_000_000)]);
        assert_eq!(outcome(1_005_000, value)?, TransferMatch::Reverted);
        Ok(())
    }

    #[test]
    fn other_events_from_the_token_are_ignored() -> Result<(), Box<dyn std::error::Error>> {
        let mut approval = transfer_log(ASSET, PAYER, PAY_TO, 5_000_000);
        approval["topics"][0] =
            json!("0x8c5be1e5ebec7d5bd14f71427d1e84f3dd0314c0f7b2291e5b200ac8c7c3b925");
        assert_eq!(
            outcome(1, receipt("0x1", &[approval]))?,
            TransferMatch::NoMatchingTransfer
        );
        Ok(())
    }

    #[test]
    fn malformed_erc20_evidence_is_not_a_definitive_mismatch() {
        // An ERC-721 style transfer indexes a third argument and has no data.
        let mut indexed_value = transfer_log(ASSET, PAYER, PAY_TO, 5_000_000);
        indexed_value["topics"] = json!([
            format!("0x{}", hex(TRANSFER_TOPIC.as_slice())),
            word(PAYER),
            word(PAY_TO),
            word(OTHER),
        ]);
        indexed_value["data"] = json!("0x");
        // A recipient topic with non-zero padding is not a canonical address.
        let mut dirty = transfer_log(ASSET, PAYER, PAY_TO, 5_000_000);
        dirty["topics"][2] = json!(format!("0x01{}{}", "0".repeat(22), hex(PAY_TO.as_slice())));
        let mut truncated = transfer_log(ASSET, PAYER, PAY_TO, 5_000_000);
        truncated["data"] = json!("0x01");
        for log in [indexed_value, dirty, truncated] {
            assert!(matches!(
                parse_proof_receipt(&query(1), ASSET, Some(receipt("0x1", &[log]))),
                Err(EvmRpcError::InvalidReceipt(_))
            ));
        }
    }

    #[test]
    fn a_covering_log_must_belong_to_the_presented_transaction_and_fork() {
        for (field, invalid) in [
            (
                "transactionHash",
                json!(B256::repeat_byte(0x77).to_string()),
            ),
            ("blockNumber", json!("0x63")),
            ("blockHash", json!(B256::repeat_byte(0x99).to_string())),
            ("blockHash", Value::Null),
            ("logIndex", json!("0x+1")),
            ("address", json!(hex(ASSET.as_slice()))),
            ("data", json!("ff".repeat(32))),
        ] {
            let mut log = transfer_log(ASSET, PAYER, PAY_TO, 5_000_000);
            log[field] = invalid;
            assert!(
                matches!(
                    parse_proof_receipt(&query(1), ASSET, Some(receipt("0x1", &[log]))),
                    Err(EvmRpcError::InvalidReceipt(_))
                ),
                "{field}"
            );
        }
    }

    #[test]
    fn blockless_receipts_are_pending_even_if_the_other_reader_sees_nothing()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            parse_proof_receipt(&query(1), ASSET, None)?,
            ProofObservation::Absent
        );
        let mut pending = receipt("0x1", &[]);
        pending["blockNumber"] = Value::Null;
        assert!(matches!(
            parse_proof_receipt(&query(1), ASSET, Some(pending.clone())),
            Err(EvmRpcError::InvalidReceipt(_))
        ));
        pending["blockHash"] = Value::Null;
        let observed = parse_proof_receipt(&query(1), ASSET, Some(pending))?;
        assert_eq!(observed, ProofObservation::Pending);
        assert_eq!(
            merge_proofs(observed, ProofObservation::Absent)?,
            MergedProof::Pending
        );
        assert_eq!(merge_proofs(observed, observed)?, MergedProof::Pending);
        Ok(())
    }

    #[test]
    fn no_receipt_is_not_proof_that_the_transaction_is_unknown()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut transaction = json!({"hash": TRANSACTION.to_string(), "chainId": "0x2105"});
        let pending = unreceipted_transaction(TRANSACTION, 8_453, Some(&transaction))?;
        let absent = unreceipted_transaction(TRANSACTION, 8_453, None)?;
        assert_eq!(merge_proofs(pending, absent)?, MergedProof::Pending);
        assert_eq!(merge_proofs(absent, absent)?, MergedProof::NotFound);
        assert!(matches!(
            unreceipted_transaction(TRANSACTION, 84_532, Some(&transaction)),
            Err(EvmRpcError::InvalidTransaction(_))
        ));
        transaction["hash"] = json!(BLOCK_HASH.to_string());
        assert!(matches!(
            unreceipted_transaction(TRANSACTION, 8_453, Some(&transaction)),
            Err(EvmRpcError::InvalidTransaction(_))
        ));
        Ok(())
    }

    #[test]
    fn malformed_receipts_fail_closed() {
        let mut wrong_hash = receipt("0x1", &[]);
        wrong_hash["transactionHash"] = json!(format!("0x{}", "22".repeat(32)));
        let mut no_logs = receipt("0x1", &[]);
        if let Some(object) = no_logs.as_object_mut() {
            object.remove("logs");
        }
        let mut removed = transfer_log(ASSET, PAYER, PAY_TO, 5_000_000);
        removed["removed"] = json!(true);
        let mut short_topic = transfer_log(ASSET, PAYER, PAY_TO, 5_000_000);
        short_topic["topics"][1] = json!("0x1234");
        let mut odd_data = transfer_log(ASSET, PAYER, PAY_TO, 5_000_000);
        odd_data["data"] = json!("not-hex");
        for value in [
            json!("0x1"),
            wrong_hash,
            no_logs,
            receipt("0x2", &[]),
            receipt("0x01", &[]),
            receipt("0x+1", &[]),
            receipt("1", &[]),
            receipt("0x1", &[removed]),
            receipt("0x1", &[short_topic]),
            receipt("0x1", &[odd_data]),
            receipt("0x1", &[json!("log")]),
        ] {
            assert!(matches!(
                parse_proof_receipt(&query(1), ASSET, Some(value)),
                Err(EvmRpcError::InvalidReceipt(_))
            ));
        }
    }

    #[test]
    fn readers_must_agree_before_anything_is_concluded() -> Result<(), Box<dyn std::error::Error>> {
        let agreed = ProofObservation::Included(included(matched()));
        assert_eq!(
            merge_proofs(ProofObservation::Absent, ProofObservation::Absent)?,
            MergedProof::NotFound
        );
        assert_eq!(
            merge_proofs(agreed, agreed)?,
            MergedProof::Included(included(matched()))
        );
        assert_eq!(
            merge_proofs(agreed, ProofObservation::Absent)?,
            MergedProof::Pending
        );
        assert_eq!(
            merge_proofs(ProofObservation::Absent, agreed)?,
            MergedProof::Pending
        );

        let other_block = ProofObservation::Included(ProofReceipt {
            block_number: 101,
            ..included(matched())
        });
        let other_payer = ProofObservation::Included(included(TransferMatch::Matched {
            payer: OTHER,
            value: U256::from(1_005_000_u64),
            log_index: 0,
        }));
        let other_log = ProofObservation::Included(included(TransferMatch::Matched {
            payer: PAYER,
            value: U256::from(1_005_000_u64),
            log_index: 1,
        }));
        let reverted = ProofObservation::Included(included(TransferMatch::Reverted));
        for conflicting in [other_block, other_payer, other_log, reverted] {
            assert!(matches!(
                merge_proofs(agreed, conflicting),
                Err(EvmRpcError::ReaderDisagreement(_))
            ));
        }
        Ok(())
    }

    #[test]
    fn definitive_failures_do_not_wait_for_depth() {
        assert_eq!(
            settled_without_depth(MergedProof::NotFound),
            Ok(TransferProofStatus::NotFound)
        );
        assert_eq!(
            settled_without_depth(MergedProof::Pending),
            Ok(TransferProofStatus::Pending)
        );
        for (outcome, status) in [
            (TransferMatch::Reverted, TransferProofStatus::Reverted),
            (
                TransferMatch::NoMatchingTransfer,
                TransferProofStatus::NoMatchingTransfer,
            ),
            (
                TransferMatch::InsufficientValue,
                TransferProofStatus::InsufficientValue,
            ),
        ] {
            assert_eq!(
                settled_without_depth(MergedProof::Included(included(outcome))),
                Ok(status)
            );
        }
        assert_eq!(
            settled_without_depth(MergedProof::Included(included(matched()))),
            Err(included(matched()))
        );
    }

    #[test]
    fn a_match_is_final_only_at_depth_and_only_when_it_stays_put()
    -> Result<(), Box<dyn std::error::Error>> {
        let first = included(matched());
        let unchanged = MergedProof::Included(first);
        assert_eq!(
            classify_matched_transfer(first, unchanged, 101, 3)?,
            TransferProofStatus::Pending
        );
        assert_eq!(
            classify_matched_transfer(first, unchanged, 102, 3)?,
            TransferProofStatus::Confirmed(ConfirmedTransfer {
                payer: PAYER,
                value: U256::from(1_005_000_u64),
                block_number: 100,
                confirmations: 3,
            })
        );
        // One confirmation is the including block itself.
        assert!(matches!(
            classify_matched_transfer(first, unchanged, 100, 1)?,
            TransferProofStatus::Confirmed(ConfirmedTransfer {
                confirmations: 1,
                ..
            })
        ));
        // A lagging head is not evidence of finality.
        assert_eq!(
            classify_matched_transfer(first, unchanged, 99, 1)?,
            TransferProofStatus::Pending
        );
        // The receipt vanished, moved, or is now seen by one reader only.
        let moved = MergedProof::Included(ProofReceipt {
            block_number: 101,
            ..first
        });
        for rechecked in [MergedProof::NotFound, MergedProof::Pending, moved] {
            assert_eq!(
                classify_matched_transfer(first, rechecked, 1_000, 1)?,
                TransferProofStatus::Pending
            );
        }
        assert!(matches!(
            classify_matched_transfer(first, unchanged, 1_000, 0),
            Err(EvmRpcError::InvalidConfirmations)
        ));
        Ok(())
    }
    #[test]
    fn wire_queries_accept_only_exact_hex_forms() {
        let transaction = "0x9bcff372aee89b648c922b850573b22387c31d693079f5e37cd255814e2d615a";
        let pay_to = "0x76b4c56085ed136a8744d52be956396624a730e8";
        assert_eq!(
            TransferProofQuery::from_wire(transaction, pay_to, 1_005_333),
            Some(TransferProofQuery {
                transaction: TRANSACTION,
                pay_to: PAY_TO,
                minimum_value: U256::from(1_005_333_u64),
            })
        );
        // Either hexadecimal case names the same bytes.
        assert_eq!(
            TransferProofQuery::from_wire(
                &transaction.to_ascii_uppercase().replacen("0X", "0x", 1),
                "0x76b4c56085ED136a8744D52bE956396624a730E8",
                1_005_333,
            ),
            TransferProofQuery::from_wire(transaction, pay_to, 1_005_333)
        );
        for (transaction, pay_to) in [
            (&transaction[2..], pay_to),
            (transaction, &pay_to[2..]),
            (&transaction[..64], pay_to),
            (transaction, &pay_to[..40]),
            ("0x", pay_to),
            (transaction, "merchant.near"),
            (pay_to, transaction),
        ] {
            assert_eq!(TransferProofQuery::from_wire(transaction, pay_to, 1), None);
        }
    }

    #[test]
    fn checksum_consistency_follows_eip_55() {
        // The addresses of the upstream near-intents examples.
        for address in [
            "0x76b4c56085ED136a8744D52bE956396624a730E8",
            "0x2527D02599Ba641c19Fea793Cd0f9A6e8457c317",
            "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
            "0x000000000000000000000000000000000000dEaD",
        ] {
            assert!(checksum_is_consistent(address), "{address}");
            assert!(checksum_is_consistent(&address.to_ascii_lowercase()));
            assert!(checksum_is_consistent(
                &address.to_ascii_uppercase().replacen("0X", "0x", 1)
            ));
        }
        for address in [
            // One letter of a checksummed address in the other case.
            "0x2527d02599Ba641c19Fea793Cd0f9A6e8457c317",
            "0x000000000000000000000000000000000000DEad",
            "0X2527D02599BA641C19FEA793CD0F9A6E8457C317",
            "2527D02599Ba641c19Fea793Cd0f9A6e8457c317",
            "0x2527D02599Ba641c19Fea793Cd0f9A6e8457c3",
            "0x2527D02599Ba641c19Fea793Cd0f9A6e8457c31g",
            "",
        ] {
            assert!(!checksum_is_consistent(address), "{address}");
        }
    }
}
