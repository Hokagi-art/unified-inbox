//! Base64 for the byte fields of an envelope.
//!
//! The Cloudflare Worker writes these fields as base64url (it uses `btoa` and then swaps `+` and
//! `/`), while Rust has historically written standard base64. Both alphabets have to be readable
//! here: a relay sealed envelope that happens to contain a `-` or `_` used to fail to parse on the
//! device, which looked like a random sync failure rather than a format mismatch.

use base64::{
    engine::general_purpose::STANDARD_NO_PAD, engine::general_purpose::URL_SAFE_NO_PAD, Engine as _,
};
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
    fn malformed_base64_is_an_error_not_a_panic() {
        assert!(serde_json::from_str::<Bytes>(r#"{"value":"not base64!"}"#).is_err());
    }
}
