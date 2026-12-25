//! The QR payload.
//!
//! A pairing QR code carries the relay URL, the account id, the pairing id and the single use
//! secret. Whoever scans it first wins, so it is short lived and single use, and the relay
//! stores only a hash of the secret.
//!
//! Format: `unified-inbox://pair?v=1&relay=<https url>&account=<id>&pid=<pairing id>&secret=<b64url>`

use url::Url;

use unified_core::{AccountId, Error, Result};

use crate::types::PairingTicket;

/// URL scheme for pairing payloads.
pub const QR_SCHEME: &str = "unified-inbox";

/// The only payload version this build writes.
pub const QR_VERSION: u32 = 1;

/// A decoded pairing QR payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrPayload {
    /// Relay base URL.
    pub relay_url: String,
    /// Which account is being paired.
    pub account_id: AccountId,
    /// Pairing id.
    pub pairing_id: String,
    /// Single use secret.
    pub pairing_secret: String,
}

/// Build the QR payload for a ticket.
pub fn qr_payload(relay_url: &str, account_id: &AccountId, ticket: &PairingTicket) -> String {
    format!(
        "{QR_SCHEME}://pair?v={QR_VERSION}&relay={}&account={}&pid={}&secret={}",
        encode(relay_url),
        encode(account_id.as_str()),
        encode(&ticket.pairing_id),
        encode(&ticket.pairing_secret),
    )
}

/// Whether this is a relay a development build may talk to over plain http.
///
/// `10.0.2.2` is the address an Android emulator uses for the machine it runs on, which is where a
/// relay served locally answers. The whole allowance is compiled out of a release build: a release
/// app only ever pairs over https.
fn is_development_relay(relay_url: &str) -> bool {
    let loopback = relay_url.starts_with("http://localhost")
        || relay_url.starts_with("http://127.0.0.1")
        || relay_url.starts_with("http://[::1]");
    if loopback {
        return true;
    }
    cfg!(debug_assertions) && relay_url.starts_with("http://10.0.2.2")
}

/// Decode and validate a QR payload.
pub fn parse_qr_payload(text: &str) -> Result<QrPayload> {
    let url = Url::parse(text.trim())
        .map_err(|error| Error::InvalidPayload(format!("pairing payload is not a URL: {error}")))?;
    if url.scheme() != QR_SCHEME || url.host_str() != Some("pair") {
        return Err(Error::InvalidPayload(
            "pairing payload must start with unified-inbox://pair".to_owned(),
        ));
    }

    let mut version = None;
    let mut relay_url = None;
    let mut account_id = None;
    let mut pairing_id = None;
    let mut pairing_secret = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "v" => version = Some(value.into_owned()),
            "relay" => relay_url = Some(value.into_owned()),
            "account" => account_id = Some(value.into_owned()),
            "pid" => pairing_id = Some(value.into_owned()),
            "secret" => pairing_secret = Some(value.into_owned()),
            _ => {}
        }
    }

    let version =
        version.ok_or_else(|| Error::InvalidPayload("pairing payload has no v".to_owned()))?;
    if version != QR_VERSION.to_string() {
        return Err(Error::InvalidPayload(format!(
            "unsupported pairing payload version {version}"
        )));
    }
    let relay_url = relay_url
        .ok_or_else(|| Error::InvalidPayload("pairing payload has no relay".to_owned()))?;
    if !relay_url.starts_with("https://") && !is_development_relay(&relay_url) {
        return Err(Error::InvalidPayload(
            "relay url must be https (http is allowed only for a development relay)".to_owned(),
        ));
    }

    Ok(QrPayload {
        relay_url,
        account_id: AccountId::new(
            account_id.ok_or_else(|| {
                Error::InvalidPayload("pairing payload has no account".to_owned())
            })?,
        ),
        pairing_id: pairing_id
            .ok_or_else(|| Error::InvalidPayload("pairing payload has no pid".to_owned()))?,
        pairing_secret: pairing_secret
            .ok_or_else(|| Error::InvalidPayload("pairing payload has no secret".to_owned()))?,
    })
}

fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' | b'/' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn ticket() -> PairingTicket {
        PairingTicket {
            pairing_id: "pair-1".to_owned(),
            // Fake ticket secret for the QR payload fixture.
            pairing_secret: "abc-DEF_123".to_owned(), // safe-anything:ignore secret.hardcoded-password
            expires_at: Utc::now(),
            qr_payload: String::new(),
            code: "K7QM4X".to_owned(),
        }
    }

    #[test]
    fn payload_round_trips() {
        let payload = qr_payload(
            "https://relay.example.workers.dev",
            &AccountId::new("acc 1"),
            &ticket(),
        );
        let parsed = parse_qr_payload(&payload).unwrap();
        assert_eq!(parsed.relay_url, "https://relay.example.workers.dev");
        assert_eq!(parsed.account_id, AccountId::new("acc 1"));
        assert_eq!(parsed.pairing_id, "pair-1");
        assert_eq!(parsed.pairing_secret, "abc-DEF_123");
    }

    #[test]
    fn localhost_is_allowed_for_development() {
        let payload = qr_payload("http://localhost:8787", &AccountId::new("a"), &ticket());
        assert!(parse_qr_payload(&payload).is_ok());
    }

    #[test]
    fn bad_payloads_are_refused() {
        assert!(parse_qr_payload("https://example.com/pair").is_err());
        assert!(parse_qr_payload(
            "unified-inbox://pair?v=2&relay=https://x&account=a&pid=p&secret=s"
        )
        .is_err());
        assert!(parse_qr_payload(
            "unified-inbox://pair?v=1&relay=http://insecure.example&account=a&pid=p&secret=s"
        )
        .is_err());
        assert!(
            parse_qr_payload("unified-inbox://pair?v=1&relay=https://x&pid=p&secret=s").is_err()
        );
    }

    #[test]
    fn the_emulator_host_is_allowed_only_in_a_debug_build() {
        let payload = qr_payload("http://10.0.2.2:8787", &AccountId::new("acc-1"), &ticket());
        let parsed = parse_qr_payload(&payload);
        if cfg!(debug_assertions) {
            assert_eq!(parsed.unwrap().relay_url, "http://10.0.2.2:8787");
        } else {
            assert!(
                parsed.is_err(),
                "a release build must not pair over plain http"
            );
        }
        // A host that is not the machine's own is refused either way.
        assert!(parse_qr_payload(&qr_payload(
            "http://relay.example",
            &AccountId::new("a"),
            &ticket()
        ))
        .is_err());
    }
}
