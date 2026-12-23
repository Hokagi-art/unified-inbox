//! Signature helpers shared by the Meta, TikTok and Telegram adapters.
//!
//! Every comparison here is constant time over the raw bytes, because these checks decide
//! whether a stranger on the internet can inject a message into somebody's inbox.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::{Error, Result};

type HmacSha256 = Hmac<Sha256>;

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Lowercase hex HMAC-SHA256 of `bytes` under `secret`.
pub fn hmac_sha256_hex(secret: &[u8], bytes: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts keys of any length");
    mac.update(bytes);
    hex::encode(mac.finalize().into_bytes())
}

/// Base64 HMAC-SHA256 of `bytes` under `secret`, the shape TikTok signs with.
pub fn hmac_sha256_base64(secret: &[u8], bytes: &[u8]) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts keys of any length");
    mac.update(bytes);
    STANDARD.encode(mac.finalize().into_bytes())
}

/// Compare two byte strings without leaking where they differ.
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.ct_eq(right).into()
}

/// Compare two strings without leaking where they differ.
pub fn constant_time_eq_str(left: &str, right: &str) -> bool {
    constant_time_eq(left.as_bytes(), right.as_bytes())
}

/// Drop a `prefix` from the front of `value`, case insensitively.
///
/// Meta sends `sha256=<hex>`; adapters want the hex.
pub fn strip_prefix_ci<'a>(value: &'a str, prefix: &str) -> &'a str {
    if value.len() >= prefix.len() && value[..prefix.len()].eq_ignore_ascii_case(prefix) {
        &value[prefix.len()..]
    } else {
        value
    }
}

/// Check a `sha256=<hex>` signature header against the raw body.
///
/// Returns [`Error::SignatureMismatch`] on a bad or malformed signature.
pub fn verify_hmac_sha256_hex(secret: &[u8], body: &[u8], signature_header: &str) -> Result<()> {
    let provided = strip_prefix_ci(signature_header.trim(), "sha256=").trim();
    if provided.is_empty() {
        return Err(Error::SignatureMismatch);
    }
    let expected = hmac_sha256_hex(secret, body);
    if constant_time_eq_str(&expected, &provided.to_ascii_lowercase()) {
        Ok(())
    } else {
        Err(Error::SignatureMismatch)
    }
}

/// Check a `t=<unix>,s=<base64>` signature header, the shape TikTok uses.
///
/// The signed string is `<t>.<raw body>`. The timestamp is returned so the caller can
/// reject stale deliveries; this function does not decide what counts as stale.
pub fn verify_tiktok_signature(
    secret: &[u8],
    body: &[u8],
    signature_header: &str,
) -> Result<String> {
    let mut timestamp = None;
    let mut signature = None;
    for part in signature_header.split(',') {
        let mut pieces = part.trim().splitn(2, '=');
        match (pieces.next(), pieces.next()) {
            (Some("t"), Some(value)) => timestamp = Some(value.to_owned()),
            (Some("s"), Some(value)) => signature = Some(value.to_owned()),
            _ => {}
        }
    }
    let (timestamp, signature) = match (timestamp, signature) {
        (Some(timestamp), Some(signature)) => (timestamp, signature),
        _ => return Err(Error::SignatureMismatch),
    };

    let signed = format!("{timestamp}.{}", String::from_utf8_lossy(body));
    let expected = hmac_sha256_base64(secret, signed.as_bytes());
    if constant_time_eq_str(&expected, &signature) {
        Ok(timestamp)
    } else {
        Err(Error::SignatureMismatch)
    }
}

/// Check a plain secret token header, as Telegram's `X-Telegram-Bot-Api-Secret-Token`.
///
/// An empty `expected` is a configuration error, not a wildcard: a binding with no secret must
/// reject every request instead of accepting an empty header.
pub fn verify_secret_token(expected: &str, provided: Option<&str>) -> Result<()> {
    if expected.is_empty() {
        return Err(Error::SignatureMismatch);
    }
    match provided {
        Some(provided) if constant_time_eq_str(expected, provided) => Ok(()),
        _ => Err(Error::SignatureMismatch),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_hex_verifies_and_rejects() {
        // Fake secret for the HMAC fixture, never a real app secret.
        let secret = b"app-secret"; // safe-anything:ignore secret.hardcoded-password
        let body = br#"{"object":"whatsapp_business_account"}"#;
        let signature = hmac_sha256_hex(secret, body);
        let header = format!("sha256={signature}");

        assert!(verify_hmac_sha256_hex(secret, body, &header).is_ok());
        assert!(verify_hmac_sha256_hex(
            secret,
            body,
            &header.to_uppercase().replace("SHA256=", "sha256=")
        )
        .is_ok());
        assert!(matches!(
            verify_hmac_sha256_hex(secret, br#"{"tampered":true}"#, &header),
            Err(Error::SignatureMismatch)
        ));
        assert!(matches!(
            verify_hmac_sha256_hex(secret, body, "sha256="),
            Err(Error::SignatureMismatch)
        ));
        assert!(matches!(
            verify_hmac_sha256_hex(secret, body, "deadbeef"),
            Err(Error::SignatureMismatch)
        ));
    }

    #[test]
    fn secret_token_is_constant_time_checked() {
        assert!(verify_secret_token("s3cret", Some("s3cret")).is_ok());
        assert!(verify_secret_token("s3cret", Some("s3cres")).is_err());
        assert!(verify_secret_token("s3cret", None).is_err());
        assert!(verify_secret_token("s3cret", Some("s3cret ")).is_err());
    }

    #[test]
    fn an_unconfigured_secret_accepts_nothing() {
        // A binding whose secret was never filled in must not turn into an open door.
        assert!(verify_secret_token("", Some("")).is_err());
        assert!(verify_secret_token("", None).is_err());
        assert!(verify_secret_token("", Some("anything")).is_err());
    }

    #[test]
    fn tiktok_style_signature_round_trips() {
        // Fake secret for the TikTok signature fixture.
        let secret = b"tiktok-secret"; // safe-anything:ignore secret.hardcoded-password
        let body = br#"{"event":"direct_message"}"#;
        let timestamp = "1766000000";
        let signed = format!("{timestamp}.{}", String::from_utf8_lossy(body));
        let signature = hmac_sha256_base64(secret, signed.as_bytes());
        let header = format!("t={timestamp},s={signature}");

        assert_eq!(
            verify_tiktok_signature(secret, body, &header).unwrap(),
            timestamp
        );
        assert!(verify_tiktok_signature(secret, br#"{"event":"x"}"#, &header).is_err());
        assert!(verify_tiktok_signature(secret, body, "t=1").is_err());
    }

    #[test]
    fn prefix_stripping_is_case_insensitive() {
        assert_eq!(strip_prefix_ci("SHA256=abc", "sha256="), "abc");
        assert_eq!(strip_prefix_ci("abc", "sha256="), "abc");
    }
}
