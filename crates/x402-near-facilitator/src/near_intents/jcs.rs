//! JSON Canonicalization Scheme ([RFC 8785]) for the values this method binds.
//!
//! The `transaction-proof` binding objects and the `near-intents` operation
//! token are HMAC or signature inputs, so the bytes must be reproducible by
//! every implementation. RFC 8785 fixes the member order (UTF-16 code units of
//! the member name), the string escaping (ECMAScript `JSON.stringify`), and the
//! number formatting (ECMAScript `Number::toString`).
//!
//! The bound objects contain only strings and nested objects of strings, so
//! this implementation deliberately supports the exactly representable subset:
//! integers whose magnitude fits an IEEE-754 double without rounding are
//! emitted as decimal digits, and every other number is refused rather than
//! guessed. A refused value can never be minted into a credential.
//!
//! [RFC 8785]: https://www.rfc-editor.org/rfc/rfc8785.html

use serde_json::Value;

/// Largest integer magnitude a double represents exactly (`2^53 - 1`).
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Why a value has no supported canonical form.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum JcsError {
    /// A number that is not an exactly representable integer.
    #[error("number has no exact canonical form")]
    UnsupportedNumber,
    /// A string could not be escaped as JSON.
    #[error("string could not be serialized")]
    String,
}

/// Canonicalize `value` to its RFC 8785 text.
///
/// # Errors
///
/// Returns [`JcsError`] when the value contains a number outside the exactly
/// representable integer range.
pub fn canonicalize(value: &Value) -> Result<String, JcsError> {
    let mut output = String::new();
    write_value(value, &mut output)?;
    Ok(output)
}

fn write_value(value: &Value, output: &mut String) -> Result<(), JcsError> {
    match value {
        Value::Null => output.push_str("null"),
        Value::Bool(true) => output.push_str("true"),
        Value::Bool(false) => output.push_str("false"),
        Value::Number(number) => write_number(number, output)?,
        Value::String(string) => write_string(string, output)?,
        Value::Array(values) => {
            output.push('[');
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                write_value(value, output)?;
            }
            output.push(']');
        }
        Value::Object(object) => {
            let mut members: Vec<(Vec<u16>, &String, &Value)> = object
                .iter()
                .map(|(key, value)| (key.encode_utf16().collect(), key, value))
                .collect();
            members.sort_unstable_by(|left, right| left.0.cmp(&right.0));
            output.push('{');
            for (index, (_, key, value)) in members.into_iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                write_string(key, output)?;
                output.push(':');
                write_value(value, output)?;
            }
            output.push('}');
        }
    }
    Ok(())
}

fn write_number(number: &serde_json::Number, output: &mut String) -> Result<(), JcsError> {
    if let Some(unsigned) = number.as_u64() {
        if unsigned > MAX_SAFE_INTEGER {
            return Err(JcsError::UnsupportedNumber);
        }
        output.push_str(&unsigned.to_string());
        return Ok(());
    }
    if let Some(signed) = number.as_i64() {
        if signed.unsigned_abs() > MAX_SAFE_INTEGER {
            return Err(JcsError::UnsupportedNumber);
        }
        output.push_str(&signed.to_string());
        return Ok(());
    }
    Err(JcsError::UnsupportedNumber)
}

/// `serde_json` escapes exactly the set ECMAScript `JSON.stringify` escapes for
/// well-formed Unicode: the quote, the backslash, the five short control
/// escapes, and lowercase `\u00xx` for the remaining C0 controls. A Rust
/// `str` cannot hold a lone surrogate, the only place the two differ.
fn write_string(string: &str, output: &mut String) -> Result<(), JcsError> {
    let escaped = serde_json::to_string(string).map_err(|_| JcsError::String)?;
    output.push_str(&escaped);
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn members_sort_by_utf16_code_units_and_drop_insignificant_space() {
        let value = json!({
            "b": "2",
            "a": {"d": "4", "c": "3"},
            "": "empty",
        });
        assert_eq!(
            canonicalize(&value).as_deref(),
            Ok(r#"{"":"empty","a":{"c":"3","d":"4"},"b":"2"}"#)
        );
    }

    #[test]
    fn member_order_uses_utf16_units_not_utf8_bytes() {
        // U+FB33 sorts before U+1F600 by code point and by UTF-8 bytes, but
        // U+1F600 is the surrogate pair D83D DE00, which sorts first by UTF-16
        // code unit. RFC 8785 section 3.2.3 requires the UTF-16 order.
        let value = json!({ "\u{fb33}": "hebrew", "\u{1f600}": "emoji" });
        assert_eq!(
            canonicalize(&value).as_deref(),
            Ok("{\"\u{1f600}\":\"emoji\",\"\u{fb33}\":\"hebrew\"}")
        );
    }

    #[test]
    fn strings_use_ecmascript_escapes() {
        let value = json!("\u{8}\t\n\u{c}\r\"\\\u{1f}\u{7f}/é\u{2028}");
        assert_eq!(
            canonicalize(&value).as_deref(),
            Ok("\"\\b\\t\\n\\f\\r\\\"\\\\\\u001f\u{7f}/é\u{2028}\"")
        );
    }

    #[test]
    fn literals_arrays_and_exact_integers_are_supported() {
        let value = json!([null, true, false, 0, -7, 9_007_199_254_740_991_u64]);
        assert_eq!(
            canonicalize(&value).as_deref(),
            Ok("[null,true,false,0,-7,9007199254740991]")
        );
    }

    #[test]
    fn inexact_numbers_are_refused() {
        for value in [
            json!(1.5),
            json!(1.0),
            json!(9_007_199_254_740_992_u64),
            json!(-9_007_199_254_740_992_i64),
        ] {
            assert_eq!(canonicalize(&value), Err(JcsError::UnsupportedNumber));
        }
    }

    /// The upstream EVM `transaction-proof` test vector: the request binding
    /// object and the signature binding bytes are quoted in
    /// `scheme_exact_evm.md` as single canonical lines.
    #[test]
    fn upstream_transaction_proof_vectors_canonicalize_byte_for_byte() {
        let request = json!({
            "url": "https://api.example.com/premium-data",
            "method": "GET",
            "headers": [],
            "domain": "x402:exact:transaction-proof:http:1",
            "bodyHash": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        });
        assert_eq!(
            canonicalize(&request).as_deref(),
            Ok(
                r#"{"bodyHash":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855","domain":"x402:exact:transaction-proof:http:1","headers":[],"method":"GET","url":"https://api.example.com/premium-data"}"#
            )
        );
        let binding = json!({
            "transactionId": "0x260fedcc6061979671aac8f3542d87e11cc9f666acc9de4e529d63a49fc3c1a2",
            "requestHash": "0728d95cc572f28747725dbbb951cb49139051c4599e6e7dd3ddcd5d98488fa1",
            "payer": "0x7e5f4552091a69125d5dfcb7b8c2659029395bdf",
            "payTo": "0x209693bc6afc0c5328ba36faf03c514ef312287c",
            "network": "eip155:8453",
            "domain": "x402:exact:transaction-proof:1",
            "asset": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
            "amount": "10000",
        });
        assert_eq!(
            canonicalize(&binding).as_deref(),
            Ok(
                r#"{"amount":"10000","asset":"0x833589fcd6edb6e08f4c7c32d4f71b54bda02913","domain":"x402:exact:transaction-proof:1","network":"eip155:8453","payTo":"0x209693bc6afc0c5328ba36faf03c514ef312287c","payer":"0x7e5f4552091a69125d5dfcb7b8c2659029395bdf","requestHash":"0728d95cc572f28747725dbbb951cb49139051c4599e6e7dd3ddcd5d98488fa1","transactionId":"0x260fedcc6061979671aac8f3542d87e11cc9f666acc9de4e529d63a49fc3c1a2"}"#
            )
        );
    }

    /// The request-hash digests quoted next to that vector.
    #[test]
    fn upstream_request_hash_digests_match() {
        use sha2::{Digest as _, Sha256};

        let digest = |url: &str| {
            let request = json!({
                "bodyHash": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                "domain": "x402:exact:transaction-proof:http:1",
                "headers": [],
                "method": "GET",
                "url": url,
            });
            canonicalize(&request).map(|text| hex::encode(Sha256::digest(text.as_bytes())))
        };
        assert_eq!(
            digest("https://api.example.com/premium-data").as_deref(),
            Ok("0728d95cc572f28747725dbbb951cb49139051c4599e6e7dd3ddcd5d98488fa1")
        );
        assert_eq!(
            digest("https://api.example.com/other-data").as_deref(),
            Ok("f2ddfb087d8bbc95f0a3e29af93e4f44628ac956a5d5819591619611a5b0ed9e")
        );
    }
}
