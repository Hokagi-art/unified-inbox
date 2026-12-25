//! Small string identifier types.
//!
//! They are transparent over `String` on the wire so the relay, the device database and
//! the Android bridge all agree without a shared schema generator.

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::domain::AccountRef;

macro_rules! string_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Wrap an existing string.
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            /// Borrow the inner string.
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// Take the inner string.
            pub fn into_inner(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}

string_id!(
    AccountId,
    "Opaque identifier the app assigns to one configured account."
);
string_id!(
    ConversationId,
    "The provider's conversation or chat identifier."
);
string_id!(MessageId, "Local message identifier.");
string_id!(
    ThreadId,
    "Stable identifier of a thread inside one account."
);
string_id!(
    DeviceId,
    "Identifier of a paired device, issued by the relay."
);

/// A fresh version 4 identifier, drawn from the platform's random source.
///
/// On a device or a server that is the operating system. On wasm there is no operating system to
/// ask, so the bytes come from the host through the same random source the account keys use, and
/// the version and variant bits are set here. That keeps `uuid`'s own v4 support out of the wasm
/// build, and with it the wasm-bindgen glue the relay would otherwise have to load.
fn random_uuid() -> uuid::Uuid {
    #[cfg(not(target_arch = "wasm32"))]
    {
        uuid::Uuid::new_v4()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let mut bytes = [0u8; 16];
        getrandom::getrandom(&mut bytes).expect("the host random source failed");
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        uuid::Uuid::from_bytes(bytes)
    }
}

impl AccountId {
    /// A fresh random account id, used when an account is added on a device.
    pub fn random() -> Self {
        Self(random_uuid().to_string())
    }
}

impl MessageId {
    /// A fresh random local message id.
    pub fn random() -> Self {
        Self(random_uuid().to_string())
    }
}

impl DeviceId {
    /// A fresh random device id.
    pub fn random() -> Self {
        Self(random_uuid().to_string())
    }
}

impl ThreadId {
    /// Derive the thread id from the account and the peer.
    ///
    /// The relay and every device compute the same value for the same pair, so a thread
    /// keeps its identity while it syncs, without a lookup table.
    pub fn for_account_peer(account: &AccountRef, peer_id: &str) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(account.channel.as_str().as_bytes());
        hasher.update([0x1f]);
        hasher.update(account.account_id.as_str().as_bytes());
        hasher.update([0x1f]);
        hasher.update(peer_id.as_bytes());
        let digest = hasher.finalize();
        Self(hex::encode(&digest[..16]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ChannelId;

    #[test]
    fn thread_id_is_stable_and_scoped_to_the_account() {
        let account = AccountRef::new(
            ChannelId::WhatsApp,
            AccountId::new("acc-1"),
            "phone-number-id",
        );
        let first = ThreadId::for_account_peer(&account, "201000000000");
        let second = ThreadId::for_account_peer(&account, "201000000000");
        assert_eq!(first, second);

        let other_peer = ThreadId::for_account_peer(&account, "201000000001");
        assert_ne!(first, other_peer);

        let other_account = AccountRef::new(
            ChannelId::WhatsApp,
            AccountId::new("acc-2"),
            "phone-number-id",
        );
        assert_ne!(
            first,
            ThreadId::for_account_peer(&other_account, "201000000000")
        );
    }

    #[test]
    fn thread_id_is_hex_and_short() {
        let account = AccountRef::new(ChannelId::Telegram, AccountId::new("a"), "bot");
        let id = ThreadId::for_account_peer(&account, "42");
        assert_eq!(id.as_str().len(), 32);
        assert!(id.as_str().chars().all(|c| c.is_ascii_hexdigit()));
    }
}
