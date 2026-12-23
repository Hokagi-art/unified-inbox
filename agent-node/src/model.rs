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

/// A model that can look at an image.
///
/// It is a second process on its own port, not the text model: the text model keeps the GPU and
/// this one runs on the CPU, because swapping models between messages costs more than the slower
/// image path. The two are independent on purpose: if this one is down, text drafts keep working and
/// image messages escalate.
pub trait VisionModel {
    /// Describe an image in a short factual sentence, naming any product, code or label it shows.
    fn describe(&self, image: &[u8], prompt: &str) -> Result<String, ModelError>;

    /// Which model saw the image, recorded on the draft so a bad image draft can be traced.
    fn identity(&self) -> ModelIdentity;
}

/// A vision model that answers with a fixed description, for tests and dry runs.
#[derive(Clone, Debug)]
pub struct StubVision {
    pub description: String,
    pub identity: ModelIdentity,
    /// When true, `describe` fails the way a vision server that is not running would.
    pub down: bool,
}

impl StubVision {
    pub fn new(description: impl Into<String>) -> Self {
        Self {
            description: description.into(),
            identity: ModelIdentity {
                id: "stub-vision".to_owned(),
                sha256: "1".repeat(64),
            },
            down: false,
        }
    }

    /// A stub that behaves like a vision server nobody started.
    pub fn unavailable() -> Self {
        Self {
            down: true,
            ..Self::new("")
        }
    }
}

impl VisionModel for StubVision {
    fn describe(&self, _image: &[u8], _prompt: &str) -> Result<String, ModelError> {
        if self.down {
            return Err(ModelError::NotLoaded);
        }
        Ok(self.description.clone())
    }

    fn identity(&self) -> ModelIdentity {
        self.identity.clone()
    }
}
