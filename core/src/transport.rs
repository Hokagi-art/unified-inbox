//! A tiny HTTP abstraction so channel adapters can be tested without a network.

use async_trait::async_trait;
use serde_json::Value;

#[cfg(feature = "reqwest")]
use crate::error::Error;
use crate::error::Result;

/// The two HTTP calls a channel adapter needs.
///
/// Tests implement this with canned responses. The app implements it with `reqwest`
/// through [`ReqwestTransport`], which is behind the `reqwest` feature so the crate stays
/// light for callers that bring their own client.
#[async_trait]
pub trait HttpTransport: Send + Sync + std::fmt::Debug {
    /// POST a JSON body, optionally with a bearer token, and return the JSON response.
    async fn post_json(&self, url: &str, bearer: Option<&str>, body: &Value) -> Result<Value>;

    /// GET a URL, optionally with a bearer token, and return the JSON response.
    async fn get_json(&self, url: &str, bearer: Option<&str>) -> Result<Value>;

    /// GET a URL and return the raw bytes, for media a provider serves as a file rather than as
    /// JSON.
    ///
    /// The default refuses instead of pretending: a transport that cannot fetch bytes is a fact the
    /// caller has to see, not a silent empty picture. `ReqwestTransport` implements it, and so does
    /// anything else that carries media.
    async fn get_bytes(&self, _url: &str, _bearer: Option<&str>) -> Result<Vec<u8>> {
        Err(crate::error::Error::Transport(
            "this transport cannot fetch bytes".to_owned(),
        ))
    }
}

/// A [`HttpTransport`] backed by `reqwest` with rustls.
#[cfg(feature = "reqwest")]
#[derive(Debug, Clone, Default)]
pub struct ReqwestTransport {
    client: reqwest::Client,
}

#[cfg(feature = "reqwest")]
impl ReqwestTransport {
    /// Build a transport with the default client settings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Wrap an existing client, for timeouts and proxies.
    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }

    async fn finish(response: reqwest::Response) -> Result<Value> {
        let status = response.status();
        if status.as_u16() == 429 {
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok());
            return Err(crate::error::Error::RateLimited {
                retry_after_secs: retry_after,
            });
        }
        let body = response
            .text()
            .await
            .map_err(|error| Error::Transport(error.to_string()))?;
        if !status.is_success() {
            return Err(Error::Transport(format!(
                "provider returned {}: {}",
                status.as_u16(),
                truncate(&body, 512)
            )));
        }
        serde_json::from_str(&body).map_err(Error::from)
    }
}

#[cfg(feature = "reqwest")]
fn truncate(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((boundary, _)) => &text[..boundary],
        None => text,
    }
}

#[cfg(feature = "reqwest")]
#[async_trait]
impl HttpTransport for ReqwestTransport {
    async fn post_json(&self, url: &str, bearer: Option<&str>, body: &Value) -> Result<Value> {
        let mut request = self.client.post(url).json(body);
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .map_err(|error| Error::Transport(error.to_string()))?;
        Self::finish(response).await
    }

    async fn get_json(&self, url: &str, bearer: Option<&str>) -> Result<Value> {
        let mut request = self.client.get(url);
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .map_err(|error| Error::Transport(error.to_string()))?;
        Self::finish(response).await
    }

    async fn get_bytes(&self, url: &str, bearer: Option<&str>) -> Result<Vec<u8>> {
        let mut request = self.client.get(url);
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .map_err(|error| Error::Transport(error.to_string()))?;
        let status = response.status();
        if status.as_u16() == 429 {
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok());
            return Err(crate::error::Error::RateLimited {
                retry_after_secs: retry_after,
            });
        }
        if !status.is_success() {
            // A file endpoint that answers with JSON is describing a failure, so its words are what
            // the person needs rather than a status code alone.
            let body = response
                .text()
                .await
                .map_err(|error| Error::Transport(error.to_string()))?;
            return Err(Error::Transport(format!(
                "provider returned {}: {}",
                status.as_u16(),
                truncate(&body, 512)
            )));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|error| Error::Transport(error.to_string()))?;
        Ok(bytes.to_vec())
    }
}
