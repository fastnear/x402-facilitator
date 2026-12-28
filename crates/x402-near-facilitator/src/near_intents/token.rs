//! The `operationToken`: the off-chain credential of a quoted deposit address.
//!
//! A deposit address is public once the client pays it, so the address alone
//! proves nothing about who is presenting the payment. The token is what the
//! facilitator hands to the request that minted the quote, and it is the only
//! thing that lets that request redeem the deposit.
//!
//! Format (upstream `scheme_exact_nearintents.md`, "Operation Token"):
//! `<keyId>.<expiry>.<mac>`, where `mac` is the unpadded base64url
//! `HMAC-SHA256(key, UTF8(JCS(binding)))`. The binding ties the instrument
//! (`network`, `payTo`, `depositMemo`) to the payment terms (`asset`, `amount`,
//! `requestHash`), the resource, the merchant's destination terms, and the
//! expiry. Nothing is stored: verification rebuilds the binding from the
//! presented request and recomputes the MAC.
//!
//! The token is a bearer credential. It is never logged, never placed in a
//! receipt, and never persisted.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use rand::TryRng as _;
use serde_json::{Map, Value};
use sha2::Sha256;
use zeroize::Zeroizing;

use super::jcs;

type HmacSha256 = Hmac<Sha256>;

/// The binding object's `domain` member.
pub const TOKEN_DOMAIN: &str = "x402:exact:near-intents:operation-token:1";
/// The least time a token must outlive its refund deadline.
pub const MIN_GRACE_SECONDS: u64 = 86_400;

const KEY_BYTES: usize = 32;
const MAC_BYTES: usize = 32;
const MAX_KEY_ID_LENGTH: usize = 32;
/// Ten digits cover every Unix time in seconds until the year 2286.
const MAX_EXPIRY_DIGITS: usize = 10;
/// Longest well-formed token: key id, expiry, 43 MAC characters, two dots.
const MAX_TOKEN_LENGTH: usize = MAX_KEY_ID_LENGTH + MAX_EXPIRY_DIGITS + 43 + 2;

/// Why key material was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum TokenKeyError {
    /// The material is not `<keyId>:<64 hexadecimal characters>`.
    #[error("operation-token key must be <keyId>:<64 hexadecimal characters>")]
    Format,
    /// The key id is empty, too long, or uses a character outside `[A-Za-z0-9_-]`.
    #[error("operation-token key id must be 1 to 32 characters of [A-Za-z0-9_-]")]
    KeyId,
    /// The current and previous keys share an id, so a token could not name one.
    #[error("current and previous operation-token keys must use different key ids")]
    DuplicateKeyId,
    /// The operating system could not supply randomness.
    #[error("operating-system randomness is unavailable")]
    Entropy,
}

/// Why a presented token was refused. The spec maps every case to one error
/// code; the variants exist for tests and bounded telemetry only.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TokenRejection {
    /// Not `<keyId>.<expiry>.<mac>` in canonical form.
    Malformed,
    /// No configured key has this id.
    UnknownKey,
    /// `now` is past the token's expiry.
    Expired,
    /// The MAC does not cover the presented instrument and terms.
    Mismatch,
}

/// Minting failed before any token existed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("operation-token binding could not be canonicalized")]
pub struct TokenMintError;

/// One HMAC key and the id tokens name it by.
#[derive(Clone)]
#[allow(missing_debug_implementations)]
pub struct TokenKey {
    id: String,
    secret: Zeroizing<[u8; KEY_BYTES]>,
}

impl TokenKey {
    /// Parse the credential-file form, `<keyId>:<64 hexadecimal characters>`.
    ///
    /// # Errors
    ///
    /// Returns [`TokenKeyError`] when the material is not in that form.
    pub fn parse(material: &str) -> Result<Self, TokenKeyError> {
        let (id, secret_hex) = material.split_once(':').ok_or(TokenKeyError::Format)?;
        validate_key_id(id)?;
        if secret_hex.len() != KEY_BYTES * 2 {
            return Err(TokenKeyError::Format);
        }
        let mut secret = Zeroizing::new([0_u8; KEY_BYTES]);
        hex::decode_to_slice(secret_hex, secret.as_mut()).map_err(|_| TokenKeyError::Format)?;
        Ok(Self {
            id: id.to_owned(),
            secret,
        })
    }

    /// Generate fresh credential-file material for `key_id`.
    ///
    /// # Errors
    ///
    /// Returns [`TokenKeyError`] for an invalid id or unavailable randomness.
    pub fn generate_material(key_id: &str) -> Result<Zeroizing<String>, TokenKeyError> {
        validate_key_id(key_id)?;
        let mut secret = Zeroizing::new([0_u8; KEY_BYTES]);
        rand::rngs::SysRng
            .try_fill_bytes(secret.as_mut())
            .map_err(|_| TokenKeyError::Entropy)?;
        Ok(Zeroizing::new(format!(
            "{key_id}:{}",
            hex::encode(secret.as_slice())
        )))
    }

    /// The public key id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    fn mac(&self, canonical_binding: &str) -> Option<HmacSha256> {
        let mut mac = HmacSha256::new_from_slice(self.secret.as_slice()).ok()?;
        mac.update(canonical_binding.as_bytes());
        Some(mac)
    }
}

fn validate_key_id(id: &str) -> Result<(), TokenKeyError> {
    let valid = !id.is_empty()
        && id.len() <= MAX_KEY_ID_LENGTH
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if valid {
        Ok(())
    } else {
        Err(TokenKeyError::KeyId)
    }
}

/// The instrument and terms a token binds. `expiry` is supplied separately:
/// by the facilitator when minting, by the token itself when verifying.
#[derive(Clone, Copy)]
#[allow(missing_debug_implementations)]
pub struct TokenBinding<'a> {
    /// CAIP-2 origin network.
    pub network: &'a str,
    /// The deposit address, in the origin network's canonical encoding.
    pub pay_to: &'a str,
    /// The deposit memo, or `""` where the network has none.
    pub deposit_memo: &'a str,
    /// The origin asset, in canonical encoding.
    pub asset: &'a str,
    /// The quoted amount to deposit, in atomic units.
    pub amount: &'a str,
    /// The request hash, or `""` when the requirements bind no request.
    pub request_hash: &'a str,
    /// `resource.url`.
    pub resource: &'a str,
    /// `paymentRequirements.extra.destination`, exactly as the server sent it.
    pub destination: &'a Value,
}

impl TokenBinding<'_> {
    fn canonical(&self, expiry: &str) -> Result<String, jcs::JcsError> {
        let mut binding = Map::new();
        for (member, value) in [
            ("domain", TOKEN_DOMAIN),
            ("network", self.network),
            ("payTo", self.pay_to),
            ("depositMemo", self.deposit_memo),
            ("asset", self.asset),
            ("amount", self.amount),
            ("requestHash", self.request_hash),
            ("resource", self.resource),
            ("expiry", expiry),
        ] {
            binding.insert(member.to_owned(), Value::String(value.to_owned()));
        }
        binding.insert("destination".to_owned(), self.destination.clone());
        jcs::canonicalize(&Value::Object(binding))
    }
}

/// The key that mints, and optionally the one it replaced.
///
/// Rotation keeps the retired key as `previous` (verify only) until every
/// token minted with it has expired, as the spec requires.
#[derive(Clone)]
#[allow(missing_debug_implementations)]
pub struct TokenKeys {
    current: TokenKey,
    previous: Option<TokenKey>,
}

impl TokenKeys {
    /// # Errors
    ///
    /// Returns [`TokenKeyError::DuplicateKeyId`] when both keys share an id.
    pub fn new(current: TokenKey, previous: Option<TokenKey>) -> Result<Self, TokenKeyError> {
        if previous
            .as_ref()
            .is_some_and(|previous| previous.id == current.id)
        {
            return Err(TokenKeyError::DuplicateKeyId);
        }
        Ok(Self { current, previous })
    }

    /// The id new tokens carry.
    #[must_use]
    pub fn current_key_id(&self) -> &str {
        self.current.id()
    }

    /// Mint a token for `binding` that expires at Unix second `expiry`.
    ///
    /// # Errors
    ///
    /// Returns [`TokenMintError`] when the binding has no canonical form.
    pub fn mint(&self, binding: &TokenBinding<'_>, expiry: u64) -> Result<String, TokenMintError> {
        let expiry = expiry.to_string();
        let canonical = binding.canonical(&expiry).map_err(|_| TokenMintError)?;
        let mac = self
            .current
            .mac(&canonical)
            .ok_or(TokenMintError)?
            .finalize()
            .into_bytes();
        Ok(format!(
            "{}.{expiry}.{}",
            self.current.id,
            URL_SAFE_NO_PAD.encode(mac)
        ))
    }

    /// Verify `token` against the presented instrument and terms at Unix
    /// second `now`, returning the token's expiry.
    ///
    /// The MAC comparison is constant time. The expiry must be checked again
    /// at the claim, against the consumption store's clock.
    ///
    /// # Errors
    ///
    /// Returns the [`TokenRejection`] that applies.
    pub fn verify(
        &self,
        token: &str,
        binding: &TokenBinding<'_>,
        now: u64,
    ) -> Result<u64, TokenRejection> {
        if token.len() > MAX_TOKEN_LENGTH {
            return Err(TokenRejection::Malformed);
        }
        let mut parts = token.split('.');
        let (Some(key_id), Some(expiry_text), Some(mac_text), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(TokenRejection::Malformed);
        };
        let expiry = parse_expiry(expiry_text).ok_or(TokenRejection::Malformed)?;
        let presented = URL_SAFE_NO_PAD
            .decode(mac_text)
            .ok()
            .filter(|mac| mac.len() == MAC_BYTES)
            .ok_or(TokenRejection::Malformed)?;
        let key = [Some(&self.current), self.previous.as_ref()]
            .into_iter()
            .flatten()
            .find(|key| key.id == key_id)
            .ok_or(TokenRejection::UnknownKey)?;
        // The MAC is checked before the expiry so a forged token learns
        // nothing about the clock.
        let canonical = binding
            .canonical(expiry_text)
            .map_err(|_| TokenRejection::Mismatch)?;
        key.mac(&canonical)
            .ok_or(TokenRejection::Mismatch)?
            .verify_slice(&presented)
            .map_err(|_| TokenRejection::Mismatch)?;
        if now > expiry {
            return Err(TokenRejection::Expired);
        }
        Ok(expiry)
    }
}

/// Parse the canonical decimal form only: digits without a sign or a leading
/// zero, so one expiry has exactly one spelling.
fn parse_expiry(text: &str) -> Option<u64> {
    let canonical = !text.is_empty()
        && text.len() <= MAX_EXPIRY_DIGITS
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text.len() == 1 || !text.starts_with('0'));
    if canonical { text.parse().ok() } else { None }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    // Not a secret: a fixed test vector that never guards a real deposit.
    const KEY_ONE: &str = "k1:000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
    const KEY_TWO: &str = "k2:ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100";
    const EXPIRY: u64 = 1_790_244_600;

    fn keys(current: &str, previous: Option<&str>) -> Result<TokenKeys, TokenKeyError> {
        TokenKeys::new(
            TokenKey::parse(current)?,
            previous.map(TokenKey::parse).transpose()?,
        )
    }

    fn destination() -> Value {
        json!({
            "network": "near:mainnet",
            "asset": "17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1",
            "amount": "1000000",
            "recipient": "merchant.near",
        })
    }

    fn binding(destination: &Value) -> TokenBinding<'_> {
        TokenBinding {
            network: "eip155:8453",
            pay_to: "0x76b4c56085ed136a8744d52be956396624a730e8",
            deposit_memo: "",
            asset: "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
            amount: "1005000",
            request_hash: "",
            resource: "https://api.example.com/premium-data",
            destination,
        }
    }

    #[test]
    fn binding_bytes_are_the_documented_canonical_object() -> Result<(), jcs::JcsError> {
        let destination = destination();
        assert_eq!(
            binding(&destination).canonical("1790244600")?,
            concat!(
                r#"{"amount":"1005000","#,
                r#""asset":"0x833589fcd6edb6e08f4c7c32d4f71b54bda02913","#,
                r#""depositMemo":"","#,
                r#""destination":{"amount":"1000000","#,
                r#""asset":"17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1","#,
                r#""network":"near:mainnet","recipient":"merchant.near"},"#,
                r#""domain":"x402:exact:near-intents:operation-token:1","#,
                r#""expiry":"1790244600","#,
                r#""network":"eip155:8453","#,
                r#""payTo":"0x76b4c56085ed136a8744d52be956396624a730e8","#,
                r#""requestHash":"","#,
                r#""resource":"https://api.example.com/premium-data"}"#,
            )
        );
        Ok(())
    }

    #[test]
    fn a_minted_token_has_the_spec_shape_and_verifies() -> Result<(), Box<dyn std::error::Error>> {
        let keys = keys(KEY_ONE, None)?;
        let destination = destination();
        let token = keys.mint(&binding(&destination), EXPIRY)?;
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "k1");
        assert_eq!(parts[1], "1790244600");
        // 32 MAC bytes as unpadded base64url.
        assert_eq!(parts[2].len(), 43);
        assert!(
            parts[2]
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        );
        assert_eq!(
            keys.verify(&token, &binding(&destination), EXPIRY),
            Ok(EXPIRY)
        );
        // Deterministic: the same binding and key always give the same MAC.
        assert_eq!(keys.mint(&binding(&destination), EXPIRY)?, token);
        Ok(())
    }

    #[test]
    fn the_mac_is_hmac_sha256_over_the_canonical_binding() -> Result<(), Box<dyn std::error::Error>>
    {
        let keys = keys(KEY_ONE, None)?;
        let destination = destination();
        let token = keys.mint(&binding(&destination), EXPIRY)?;
        let canonical = binding(&destination).canonical("1790244600")?;
        let secret: Vec<u8> = (0_u8..32).collect();
        let mut mac = HmacSha256::new_from_slice(&secret)?;
        mac.update(canonical.as_bytes());
        let expected = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        assert_eq!(token, format!("k1.1790244600.{expected}"));
        Ok(())
    }

    #[test]
    fn every_bound_member_changes_the_mac() -> Result<(), Box<dyn std::error::Error>> {
        let keys = keys(KEY_ONE, None)?;
        let destination = destination();
        let token = keys.mint(&binding(&destination), EXPIRY)?;
        let base = binding(&destination);
        let mut other_recipient = destination.clone();
        other_recipient["recipient"] = json!("attacker.near");
        let mut other_amount = destination.clone();
        other_amount["amount"] = json!("1");
        let tampered = [
            TokenBinding {
                network: "eip155:84532",
                ..base
            },
            TokenBinding {
                pay_to: "0x0000000000000000000000000000000000000001",
                ..base
            },
            TokenBinding {
                deposit_memo: "7",
                ..base
            },
            TokenBinding {
                asset: "0x036cbd53842c5426634e7929541ec2318f3dcf7e",
                ..base
            },
            TokenBinding {
                amount: "1",
                ..base
            },
            TokenBinding {
                request_hash: "0728d95cc572f28747725dbbb951cb49139051c4599e6e7dd3ddcd5d98488fa1",
                ..base
            },
            TokenBinding {
                resource: "https://api.example.com/other-data",
                ..base
            },
            TokenBinding {
                destination: &other_recipient,
                ..base
            },
            TokenBinding {
                destination: &other_amount,
                ..base
            },
        ];
        for binding in &tampered {
            assert_eq!(
                keys.verify(&token, binding, EXPIRY),
                Err(TokenRejection::Mismatch)
            );
        }
        Ok(())
    }

    #[test]
    fn destination_member_order_does_not_matter() -> Result<(), Box<dyn std::error::Error>> {
        let keys = keys(KEY_ONE, None)?;
        let destination = destination();
        let token = keys.mint(&binding(&destination), EXPIRY)?;
        let reordered: Value = serde_json::from_str(
            r#"{"recipient":"merchant.near","amount":"1000000","network":"near:mainnet",
                "asset":"17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1"}"#,
        )?;
        assert_eq!(
            keys.verify(&token, &binding(&reordered), EXPIRY),
            Ok(EXPIRY)
        );
        Ok(())
    }

    #[test]
    fn expiry_is_inclusive_and_cannot_be_extended() -> Result<(), Box<dyn std::error::Error>> {
        let keys = keys(KEY_ONE, None)?;
        let destination = destination();
        let token = keys.mint(&binding(&destination), EXPIRY)?;
        assert_eq!(
            keys.verify(&token, &binding(&destination), EXPIRY),
            Ok(EXPIRY)
        );
        assert_eq!(
            keys.verify(&token, &binding(&destination), EXPIRY + 1),
            Err(TokenRejection::Expired)
        );
        let mac = token.rsplit('.').next().unwrap_or_default();
        let extended = format!("k1.{}.{mac}", EXPIRY + 86_400);
        assert_eq!(
            keys.verify(&extended, &binding(&destination), EXPIRY + 1),
            Err(TokenRejection::Mismatch)
        );
        Ok(())
    }

    #[test]
    fn rotation_keeps_the_previous_key_verifying() -> Result<(), Box<dyn std::error::Error>> {
        let destination = destination();
        let old = keys(KEY_ONE, None)?.mint(&binding(&destination), EXPIRY)?;
        let rotated = keys(KEY_TWO, Some(KEY_ONE))?;
        assert_eq!(rotated.current_key_id(), "k2");
        assert_eq!(
            rotated.verify(&old, &binding(&destination), EXPIRY),
            Ok(EXPIRY)
        );
        let new = rotated.mint(&binding(&destination), EXPIRY)?;
        assert!(new.starts_with("k2."));
        assert_eq!(
            rotated.verify(&new, &binding(&destination), EXPIRY),
            Ok(EXPIRY)
        );
        // Once the previous key is dropped its tokens are unknown, not valid.
        assert_eq!(
            keys(KEY_TWO, None)?.verify(&old, &binding(&destination), EXPIRY),
            Err(TokenRejection::UnknownKey)
        );
        // A token cannot be re-labelled onto another key.
        let relabelled = old.replacen("k1.", "k2.", 1);
        assert_eq!(
            rotated.verify(&relabelled, &binding(&destination), EXPIRY),
            Err(TokenRejection::Mismatch)
        );
        Ok(())
    }

    #[test]
    fn malformed_tokens_are_rejected_before_any_key_is_used()
    -> Result<(), Box<dyn std::error::Error>> {
        let keys = keys(KEY_ONE, None)?;
        let destination = destination();
        let token = keys.mint(&binding(&destination), EXPIRY)?;
        let mac = token.rsplit('.').next().unwrap_or_default().to_owned();
        for malformed in [
            String::new(),
            "k1".to_owned(),
            format!("k1.{EXPIRY}"),
            format!("k1.{EXPIRY}.{mac}.extra"),
            format!("k1.0{EXPIRY}.{mac}"),
            format!("k1.+{EXPIRY}.{mac}"),
            format!("k1..{mac}"),
            format!("k1.99999999999.{mac}"),
            format!("k1.{EXPIRY}.{mac}="),
            format!("k1.{EXPIRY}.{}", &mac[..42]),
            format!("k1.{EXPIRY}.{}!", &mac[..42]),
            format!("{}.{EXPIRY}.{mac}", "k".repeat(64)),
        ] {
            assert!(
                matches!(
                    keys.verify(&malformed, &binding(&destination), EXPIRY),
                    Err(TokenRejection::Malformed | TokenRejection::Mismatch)
                ),
                "accepted a malformed token"
            );
        }
        assert_eq!(
            keys.verify(
                &format!("k9.{EXPIRY}.{mac}"),
                &binding(&destination),
                EXPIRY
            ),
            Err(TokenRejection::UnknownKey)
        );
        Ok(())
    }

    #[test]
    fn key_material_is_validated_and_generated_in_the_file_form()
    -> Result<(), Box<dyn std::error::Error>> {
        for invalid in [
            "",
            "k1",
            "k1:",
            ":00",
            "k1:zz0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
            "k1:000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e",
            "k.1:000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
            "k 1:000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
        ] {
            assert!(TokenKey::parse(invalid).is_err(), "accepted {invalid:?}");
        }
        assert_eq!(
            keys(KEY_ONE, Some(KEY_ONE)).err(),
            Some(TokenKeyError::DuplicateKeyId)
        );
        let first = TokenKey::generate_material("k2027-01")?;
        let second = TokenKey::generate_material("k2027-01")?;
        assert_ne!(first.as_str(), second.as_str());
        assert_eq!(TokenKey::parse(&first)?.id(), "k2027-01");
        assert_eq!(first.len(), "k2027-01".len() + 1 + 64);
        assert_eq!(
            TokenKey::generate_material("bad.id").err(),
            Some(TokenKeyError::KeyId)
        );
        Ok(())
    }
}
