//! The model, behind a trait so the rules can be tested without one.

use thiserror::Error;

/// Anything that turns a prompt into text.
pub trait Model {
    /// Generate a reply for the given prompt.
    fn generate(&self, prompt: &str) -> Result<String, ModelError>;

    /// The model's own name and digest, recorded on every draft so a reply can be traced back to
    /// the exact weights that produced it.
    fn identity(&self) -> ModelIdentity;
}

/// What produced a draft. Stored on the draft, so "which model said this" is answerable months
/// later even after the model has been replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelIdentity {
    pub id: String,
    pub sha256: String,
}

/// Why a generation failed.
#[derive(Debug, Error)]
pub enum ModelError {
    #[error("the model is not loaded")]
    NotLoaded,
    #[error("the model failed: {0}")]
    Failed(String),
}

/// A model that answers with a fixed string.
///
/// It exists so the pipeline can be exercised end to end in tests and in a dry run on a machine
/// with no GPU. It is never a fallback in production: an agent that cannot run its model escalates
/// instead of answering, because a fixed answer to a real customer question is worse than silence.
#[derive(Clone, Debug)]
pub struct StubModel {
    pub reply: String,
    pub identity: ModelIdentity,
}

impl StubModel {
    /// A stub with a reply and an identity that says plainly that it is one.
    pub fn new(reply: impl Into<String>) -> Self {
        Self {
            reply: reply.into(),
            identity: ModelIdentity {
                id: "stub".to_owned(),
                sha256: "0".repeat(64),
            },
        }
    }
}

impl Model for StubModel {
    fn generate(&self, _prompt: &str) -> Result<String, ModelError> {
        Ok(self.reply.clone())
    }

    fn identity(&self) -> ModelIdentity {
        self.identity.clone()
    }
}
