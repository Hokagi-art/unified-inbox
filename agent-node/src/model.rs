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

/// A boxed vision model is a vision model.
///
/// The runner is generic over the concrete type, and a machine with no vision server still has to
/// pass something: this lets it pass a box holding either the real client or the unavailable stub.
impl VisionModel for Box<dyn VisionModel> {
    fn describe(&self, image: &[u8], prompt: &str) -> Result<String, ModelError> {
        (**self).describe(image, prompt)
    }

    fn identity(&self) -> ModelIdentity {
        (**self).identity()
    }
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

/// A llama-server process, reached over HTTP.
///
/// The model runs as its own process on its own port, started by the person, not by this crate: a
/// 7B model in the app process would fight the UI for memory, and a crash in the model would take
/// the agent with it. `llama-server` speaks the OpenAI chat-completions shape, so this is a small
/// POST and a small parse.
///
/// Everything here is blocking on purpose. The pipeline that calls it is a single loop over
/// claimed messages, and a blocking call keeps the rule "one message at a time" visible in the code
/// rather than in a comment.
#[derive(Clone, Debug)]
pub struct LlamaServer {
    base_url: String,
    model: String,
    identity: ModelIdentity,
    timeout: std::time::Duration,
}

impl LlamaServer {
    /// Point at a running server. `base_url` is the root, e.g. `http://127.0.0.1:8080`.
    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        identity: ModelIdentity,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            model: model.into(),
            identity,
            timeout: std::time::Duration::from_secs(120),
        }
    }

    /// Read the configuration from the environment, or None when no server is configured.
    ///
    /// `AGENT_MODEL_URL` is the root of a llama-server, `AGENT_MODEL_ID` the model's own name, and
    /// `AGENT_MODEL_SHA256` the digest of the weights file. The digest has no default: a draft
    /// records which weights produced it, and "unknown" is not an answer to that question later.
    pub fn from_env() -> Option<Self> {
        let base = std::env::var("AGENT_MODEL_URL").ok()?;
        let id = std::env::var("AGENT_MODEL_ID").ok()?;
        let sha = std::env::var("AGENT_MODEL_SHA256").ok()?;
        Some(Self::new(
            base,
            id.clone(),
            ModelIdentity { id, sha256: sha },
        ))
    }

    fn chat(&self, messages: serde_json::Value, max_tokens: u32) -> Result<String, ModelError> {
        let body = serde_json::json!({
            "model": self.model,
            "messages": messages,
            "temperature": 0.2,
            "max_tokens": max_tokens,
            "stream": false,
        });
        let response = ureq::builder()
            .timeout(self.timeout)
            .build()
            .post(&format!("{}/v1/chat/completions", self.base_url))
            .set("content-type", "application/json")
            .send_json(body)
            .map_err(|error| ModelError::Failed(format!("llama-server: {error}")))?;
        let value: serde_json::Value = response.into_json().map_err(|error| {
            ModelError::Failed(format!("llama-server answered with no JSON: {error}"))
        })?;
        first_message_text(&value)
            .ok_or_else(|| ModelError::Failed("the answer carried no message text".to_owned()))
    }
}

/// The text of the first choice, or None when the answer has none.
///
/// Pulled out of `chat` so the parsing can be tested without a server.
fn first_message_text(value: &serde_json::Value) -> Option<String> {
    let text = value
        .get("choices")?
        .get(0)?
        .get("message")?
        .get("content")?
        .as_str()?
        .trim()
        .to_owned();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

impl Model for LlamaServer {
    fn generate(&self, prompt: &str) -> Result<String, ModelError> {
        self.chat(
            serde_json::json!([{ "role": "user", "content": prompt }]),
            512,
        )
    }

    fn identity(&self) -> ModelIdentity {
        self.identity.clone()
    }
}

/// A vision model on its own llama-server port.
///
/// It is a second process for the same reason the text model is a process: the text model keeps the
/// GPU, this one runs on the CPU, and a picture that takes ten seconds must not stop the queue.
#[derive(Clone, Debug)]
pub struct LlamaVision {
    server: LlamaServer,
}

impl LlamaVision {
    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        identity: ModelIdentity,
    ) -> Self {
        Self {
            server: LlamaServer::new(base_url, model, identity),
        }
    }

    /// Read the configuration from the environment, or None when no vision server is configured.
    pub fn from_env() -> Option<Self> {
        let base = std::env::var("AGENT_VISION_URL").ok()?;
        let id = std::env::var("AGENT_VISION_ID").ok()?;
        let sha = std::env::var("AGENT_VISION_SHA256").unwrap_or_default();
        Some(Self::new(
            base,
            id.clone(),
            ModelIdentity { id, sha256: sha },
        ))
    }
}

impl VisionModel for LlamaVision {
    fn describe(&self, image: &[u8], prompt: &str) -> Result<String, ModelError> {
        // The image travels inline as a data URL: there is no shared filesystem between this
        // process and the vision server, and a temporary file would be one more thing to clean up.
        let encoded = base64(image);
        let messages = serde_json::json!([{
            "role": "user",
            "content": [
                { "type": "text", "text": prompt },
                { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{encoded}") } }
            ]
        }]);
        self.server.chat(messages, 200)
    }

    fn identity(&self) -> ModelIdentity {
        self.server.identity()
    }
}

/// Standard base64, which is what a data URL wants.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_text_comes_out_of_the_first_choice() {
        let value = serde_json::json!({
            "choices": [{ "message": { "role": "assistant", "content": "  أهلاً بيك  " } }]
        });
        assert_eq!(first_message_text(&value).as_deref(), Some("أهلاً بيك"));
    }

    #[test]
    fn an_empty_or_missing_answer_is_an_error_not_an_empty_draft() {
        assert_eq!(
            first_message_text(&serde_json::json!({ "choices": [] })),
            None
        );
        assert_eq!(
            first_message_text(
                &serde_json::json!({ "choices": [{ "message": { "content": "   " } }] })
            ),
            None
        );
    }

    #[test]
    fn base64_matches_the_standard_alphabet_with_padding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
