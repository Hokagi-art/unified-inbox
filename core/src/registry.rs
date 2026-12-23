//! A registry of channel adapters.
//!
//! Adding a channel is: write the crate, implement [`Channel`], then call
//! [`ChannelRegistry::register`] once at startup. Nothing else in the app changes.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::channel::{Channel, WebhookOutcome, WebhookRequest};
use crate::domain::ChannelId;
use crate::error::{Error, Result};

/// Every channel adapter the app knows about.
#[derive(Default, Clone)]
pub struct ChannelRegistry {
    channels: BTreeMap<ChannelId, Arc<dyn Channel>>,
}

impl fmt::Debug for ChannelRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelRegistry")
            .field("channels", &self.channels.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl ChannelRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an adapter, replacing any adapter for the same channel.
    pub fn register(&mut self, channel: Arc<dyn Channel>) -> Option<Arc<dyn Channel>> {
        self.channels.insert(channel.id(), channel)
    }

    /// Look an adapter up.
    pub fn get(&self, channel: ChannelId) -> Option<Arc<dyn Channel>> {
        self.channels.get(&channel).cloned()
    }

    /// The channels that have an adapter.
    pub fn ids(&self) -> Vec<ChannelId> {
        self.channels.keys().copied().collect()
    }

    /// How many adapters are registered.
    pub fn len(&self) -> usize {
        self.channels.len()
    }

    /// True when nothing is registered.
    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    /// Route a webhook request to its adapter.
    pub fn verify_webhook(
        &self,
        channel: ChannelId,
        request: &WebhookRequest,
    ) -> Result<WebhookOutcome> {
        let adapter = self
            .get(channel)
            .ok_or_else(|| Error::Unsupported(format!("no adapter registered for {channel}")))?;
        adapter.verify_webhook(request)
    }
}
