//! Multi-device fan-out.
//!
//! Every message that reaches the relay is appended to one per-account stream with a
//! monotonically increasing sequence number. Devices do not own a share of the stream: each
//! active device keeps its own cursor and can read the whole stream, so a message received
//! while only one phone was online still appears on every other linked device on its next
//! pull.
//!
//! This module is the pure part of that: given the device list and the newest sequence, it
//! says what each device is owed, which devices still need the current key version, and
//! whether a device may sync at all. The relay implements the same rules in TypeScript; the
//! tests here and there use the same fixtures so the two cannot drift silently.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::ids::DeviceId;

/// What kind of device a paired client is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevicePlatform {
    /// Android phone or tablet.
    Android,
    /// iPhone or iPad.
    Ios,
    /// Desktop build.
    Desktop,
    /// Anything that did not say.
    Unknown,
}

/// One device linked to an account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceState {
    /// Relay issued id.
    pub device_id: DeviceId,
    /// Label the user sees in the device list.
    pub label: String,
    /// Platform.
    pub platform: DevicePlatform,
    /// Highest sequence number this device has confirmed.
    pub last_seq: u64,
    /// Last time it talked to the relay.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Revoked devices keep their local copy but get nothing new.
    pub revoked: bool,
    /// Key version the device is known to hold.
    pub key_version: u32,
}

impl DeviceState {
    /// A freshly paired, active device.
    pub fn new(device_id: DeviceId, label: impl Into<String>, platform: DevicePlatform) -> Self {
        Self {
            device_id,
            label: label.into(),
            platform,
            last_seq: 0,
            last_seen_at: None,
            revoked: false,
            key_version: 1,
        }
    }

    /// True when the device may still pull.
    pub fn is_active(&self) -> bool {
        !self.revoked
    }
}

/// What one device is owed on its next pull.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncBatch {
    /// The device.
    pub device_id: DeviceId,
    /// Exclusive lower bound, the device's current cursor.
    pub from_seq: u64,
    /// Inclusive upper bound, the newest sequence at plan time.
    pub to_seq: u64,
}

impl SyncBatch {
    /// How many sequence numbers the batch covers.
    pub fn len(&self) -> u64 {
        self.to_seq.saturating_sub(self.from_seq)
    }

    /// True when there is nothing to send.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Plan one batch per active device.
///
/// Revoked devices are left out. A device that is already current gets an empty batch, so
/// the caller can still answer it with "nothing new" instead of a special case.
pub fn fan_out(devices: &[DeviceState], newest_seq: u64) -> Vec<SyncBatch> {
    devices
        .iter()
        .filter(|device| device.is_active())
        .map(|device| SyncBatch {
            device_id: device.device_id.clone(),
            from_seq: device.last_seq,
            to_seq: newest_seq.max(device.last_seq),
        })
        .collect()
}

/// Devices that do not yet hold `active_key_version`.
///
/// After a revocation the account key is rotated; each remaining device has to fetch the new
/// key before it can read messages sealed with it. Revoked devices are never listed.
pub fn devices_needing_key(devices: &[DeviceState], active_key_version: u32) -> Vec<&DeviceState> {
    devices
        .iter()
        .filter(|device| device.is_active() && device.key_version < active_key_version)
        .collect()
}

/// Refuse a revoked device, with the same error the relay returns.
pub fn authorize(device: &DeviceState) -> Result<()> {
    if device.revoked {
        return Err(Error::Auth(format!(
            "device {} was revoked",
            device.device_id
        )));
    }
    Ok(())
}

/// True when every active device is already at or past `seq`.
pub fn fully_delivered(devices: &[DeviceState], seq: u64) -> bool {
    devices
        .iter()
        .filter(|device| device.is_active())
        .all(|device| device.last_seq >= seq)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::DeviceId;

    fn device(id: &str, last_seq: u64) -> DeviceState {
        let mut state = DeviceState::new(
            DeviceId::new(id),
            format!("device {id}"),
            DevicePlatform::Android,
        );
        state.last_seq = last_seq;
        state
    }

    #[test]
    fn every_active_device_is_owed_the_same_stream() {
        let devices = vec![device("phone", 4), device("tablet", 0), device("laptop", 9)];
        let batches = fan_out(&devices, 10);

        assert_eq!(batches.len(), 3);
        assert_eq!(batches[0].from_seq, 4);
        assert_eq!(batches[0].to_seq, 10);
        assert_eq!(batches[1].from_seq, 0);
        assert_eq!(batches[1].to_seq, 10);
        assert_eq!(batches[2].len(), 1);

        // The message that arrived while only the laptop was online is owed to the others.
        assert!(batches.iter().all(|batch| batch.to_seq >= 10));
    }

    #[test]
    fn revoked_devices_get_nothing() {
        let mut revoked = device("old-phone", 2);
        revoked.revoked = true;
        let devices = vec![device("phone", 5), revoked];
        let batches = fan_out(&devices, 7);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].device_id, DeviceId::new("phone"));
        assert!(authorize(&devices[1]).is_err());
        assert!(authorize(&devices[0]).is_ok());
    }

    #[test]
    fn a_current_device_gets_an_empty_batch() {
        let devices = vec![device("phone", 10)];
        let batches = fan_out(&devices, 10);
        assert_eq!(batches.len(), 1);
        assert!(batches[0].is_empty());
        assert!(fully_delivered(&devices, 10));
        assert!(!fully_delivered(&devices, 11));
    }

    #[test]
    fn devices_behind_a_rotation_are_listed_once() {
        let mut phone = device("phone", 5);
        phone.key_version = 2;
        let mut tablet = device("tablet", 5);
        tablet.key_version = 1;
        let mut revoked = device("old", 5);
        revoked.key_version = 1;
        revoked.revoked = true;

        let devices = vec![phone, tablet, revoked];
        let needing = devices_needing_key(&devices, 3);
        assert_eq!(needing.len(), 2);
        assert!(needing
            .iter()
            .any(|device| device.device_id == DeviceId::new("tablet")));
    }

    #[test]
    fn a_device_ahead_of_the_relay_is_not_rewound() {
        let devices = vec![device("phone", 20)];
        let batches = fan_out(&devices, 10);
        assert_eq!(batches[0].from_seq, 20);
        assert_eq!(batches[0].to_seq, 20);
        assert!(batches[0].is_empty());
    }
}
