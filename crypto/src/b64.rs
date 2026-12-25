//! Base64 for the byte fields of an envelope.
//!
//! The Cloudflare Worker writes these fields as base64url (it uses `btoa` and then swaps `+` and
//! `/`), while Rust has historically written standard base64. Both alphabets have to be readable
//! here: a relay sealed envelope that happens to contain a `-` or `_` used to fail to parse on the
//! device, which looked like a random sync failure rather than a format mismatch.

use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
    Engine as _,
};

/// Standard base64 with padding, the shape the Worker's `btoa` writes.
pub fn encode_standard(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// Base64url text with no padding: what the relay expects for a public key.
pub(crate) fn encode_url_safe(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decode base64 in any of the four shapes that reach a device.
///
/// The relay writes its sealed envelopes with `btoa`, which is padded standard base64, while the
/// older fields are unpadded base64url. A body that arrives in one shape and is read as the other
/// is a sync failure with no visible cause, so all four are tried here and nothing else has to
/// know which one it was handed.
pub(crate) fn decode_any(text: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let bytes = text.as_bytes();
    STANDARD
        .decode(bytes)
        .or_else(|_| STANDARD_NO_PAD.decode(bytes))
        .or_else(|_| URL_SAFE.decode(bytes))
        .or_else(|_| URL_SAFE_NO_PAD.decode(bytes))
}
use serde::{Deserialize, Deserializer, Serializer};

pub(crate) fn serialize<S>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(&STANDARD_NO_PAD.encode(bytes))
}

pub(crate) fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
where
    D: Deserializer<'de>,
{
    let text = String::deserialize(deserializer)?;
    // Standard alphabet first, then the URL safe one the Worker emits.
    STANDARD_NO_PAD
        .decode(text.as_bytes())
        .or_else(|_| URL_SAFE_NO_PAD.decode(text.as_bytes()))
        .map_err(serde::de::Error::custom)
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    #[derive(Debug, Deserialize, PartialEq)]
    struct Bytes {
        #[serde(with = "super")]
        value: Vec<u8>,
    }

    #[test]
    fn standard_and_url_safe_base64_both_parse() {
        let standard = Bytes {
            value: vec![0xfb, 0xff, 0x01],
        };
        // `+/8B` in standard base64 is `-_8B` in base64url: the two characters the Worker emits
        // and the Rust side used to reject.
        let url_safe: Bytes = serde_json::from_str(r#"{"value":"-_8B"}"#).unwrap();
        assert_eq!(url_safe, standard);
        let plain: Bytes = serde_json::from_str(r#"{"value":"+/8B"}"#).unwrap();
        assert_eq!(plain, standard);
    }

    #[test]
    fn a_padded_standard_body_decodes_like_an_unpadded_one() {
        // The relay's sealed envelopes are `btoa` output: standard alphabet, padded.
        let bytes = super::decode_any("+/8B").unwrap();
        assert_eq!(bytes, vec![0xfb, 0xff, 0x01]);
        let padded = super::decode_any("BTVqdCN4elCMngwj").unwrap();
        assert_eq!(padded.len(), 12);
        assert_eq!(super::encode_url_safe(&bytes), "-_8B");
    }

    #[test]
    fn malformed_base64_is_an_error_not_a_panic() {
        assert!(serde_json::from_str::<Bytes>(r#"{"value":"not base64!"}"#).is_err());
    }
}
