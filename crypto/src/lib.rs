#![deny(unsafe_code)]
//! Account keys, sealed envelopes and device key rotation.
//!
//! # What this protects, and what it does not
//!
//! One account key per account is created on the first device and handed to later devices
//! during QR pairing. Everything that leaves a device for the relay, and everything the
//! relay stores, is sealed with a subkey derived from that account key.
//!
//! The relay needs the account key to seal inbound webhook payloads, so the relay holds it,
//! wrapped under the Worker's master secret. That means the relay can read messages. This
//! crate makes the relay's database, its backups and its logs useless to someone who steals
//! only those. It does not make the system end to end encrypted, and nothing here should be
//! described that way.
//!
//! # Algorithms
//!
//! - `XChaCha20-Poly1305` for everything a device seals: local records, device to device
//!   payloads, the pairing key wrap. 24 byte nonce, so random nonces are safe.
//! - `AES-256-GCM` for envelopes the Cloudflare Worker seals, because Workers WebCrypto
//!   offers AES-GCM and has no XChaCha20. Envelopes name their algorithm, so a device opens
//!   either kind without guessing.
//! - `HKDF-SHA256` for subkeys, with the purpose string as `info` and the account or
//!   pairing id as salt.

pub mod account_keypair;
pub mod device_key;
pub mod envelope;
pub mod hierarchy;
pub mod key;
pub mod keyring;
pub mod pairing;
pub mod wasm_api;

mod b64;

pub use account_keypair::AccountKeyPair;
pub use b64::encode_standard as to_base64_text;
pub use device_key::{unwrap_from_device_token, wrap_for_device_token};
pub use envelope::{Algorithm, SealedEnvelope, RELAY_MESSAGE_CONTEXT};
pub use key::AccountKey;
pub use keyring::DeviceKeyRing;
pub use pairing::{unwrap_account_key, wrap_account_key, PairingSecret};
