//! Turning a model's text into a draft the relay will accept.
//!
//! A draft is not a message: it has a status, an expiry, and the provenance of whatever produced
//! it. The id is derived from the account and the message it answers, so a retry after a timeout
//! cannot create a second draft for the same inbound message.

use chrono::{DateTime, Duration, Utc};

use crate::model::ModelIdentity;
use crate::prompt::KnowledgeBase;

/// How long a draft stays sendable. Fifteen minutes: a price sent a day later is not a price.
pub const DEFAULT_DRAFT_TTL_MINUTES: i64 = 15;

/// Everything needed to build one draft.
#[derive(Clone, Debug)]
pub struct DraftRequest {
    pub account_id: String,
    pub reply_to_seq: u64,
    pub body: String,
    pub model: ModelIdentity,
    /// The vision model that described the image, when the message had one. Recorded the same way
    /// the text model is, so a bad image draft can be traced to the model that saw it.
    pub vision: Option<ModelIdentity>,
    pub prompt_version: String,
    pub kb: KnowledgeBase,
    /// How sure the pipeline is, when it can say. `None` until there is something real to compute
    /// it from: a constant makes every threshold downstream meaningless.
    pub confidence: Option<f32>,
    pub generated_at: DateTime<Utc>,
    pub ttl_minutes: i64,
}

/// The draft id: stable for (account, inbound message), so a retry is the same draft.
///
/// The relay enforces one pending draft per inbound message with a partial unique index; this makes
/// the client's retries land on the same row instead of relying on that index to catch them.
pub fn draft_id(account_id: &str, reply_to_seq: u64) -> String {
    format!("draft-{account_id}-{reply_to_seq}")
}

impl DraftRequest {
    /// The expiry, from the generation time and the TTL.
    pub fn expires_at(&self) -> DateTime<Utc> {
        self.generated_at + Duration::minutes(self.ttl_minutes)
    }

    /// The id this draft will be stored under.
    pub fn id(&self) -> String {
        draft_id(&self.account_id, self.reply_to_seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> DraftRequest {
        DraftRequest {
            account_id: "acc-1".to_owned(),
            reply_to_seq: 42,
            body: "السعر ٤٧٠٠٠ جنيه".to_owned(),
            model: ModelIdentity {
                id: "qwen2.5-7b-instruct-q4_k_m".to_owned(),
                sha256: "a".repeat(64),
            },
            vision: None,
            prompt_version: "draft-v1".to_owned(),
            kb: KnowledgeBase::new(vec![]),
            confidence: None,
            generated_at: Utc::now(),
            ttl_minutes: DEFAULT_DRAFT_TTL_MINUTES,
        }
    }

    #[test]
    fn the_id_is_stable_for_the_same_message() {
        let first = request();
        let mut retry = request();
        retry.body = "a different attempt at the same answer".to_owned();
        assert_eq!(first.id(), retry.id());
        assert_eq!(first.id(), draft_id("acc-1", 42));
    }

    #[test]
    fn two_messages_do_not_share_a_draft_id() {
        let mut other = request();
        other.reply_to_seq = 43;
        assert_ne!(request().id(), other.id());
    }

    #[test]
    fn the_expiry_is_fifteen_minutes_by_default() {
        let draft = request();
        assert_eq!(
            draft.expires_at() - draft.generated_at,
            Duration::minutes(15)
        );
    }

    #[test]
    fn confidence_is_absent_until_it_can_be_computed() {
        // Not 0.7: a constant makes every threshold downstream meaningless.
        assert!(request().confidence.is_none());
    }
}
