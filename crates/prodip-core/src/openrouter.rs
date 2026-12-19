//! The `OpenRouter` HTTP client. Chat streaming lives in `chat.rs`; this file
//! holds the connection and the plain JSON calls other parts share, such as
//! the model list and the media endpoints.

use std::env;
use std::time::Duration;

use serde_json::Value;

use crate::config::OpenRouterConfig;
use crate::{Context, Error, Result};

#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    base_url: String,
    key: String,
}

impl Client {
    /// Reads the API key from the environment variable the config names.
    ///
    /// # Errors
    /// Fails when the variable is unset or empty.
    pub fn new(config: &OpenRouterConfig) -> Result<Self> {
        let key = env::var(&config.key_env)
            .ok()
            .filter(|key| !key.is_empty())
            .context(format!(
                "{} is not set; export your OpenRouter API key",
                config.key_env
            ))?;
        Ok(Self::with_key(&config.base_url, key))
    }

    /// A client for a given address and key; tests point it at a local server.
    #[must_use]
    pub fn with_key(base_url: &str, key: String) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            key,
        }
    }

    /// The API address, such as `https://openrouter.ai/api/v1`.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// `POST <base_url><path>` with a JSON body, returning the JSON answer.
    ///
    /// # Errors
    /// Fails on a network error, a non-2xx status (with the body in the
    /// message) or an answer that is not JSON.
    pub async fn post_json(&self, path: &str, body: &Value) -> Result<Value> {
        let response = self.post(path, body).await?;
        response
            .json()
            .await
            .context(format!("reading the answer of {path}"))
    }

    /// `GET <base_url><path>`, returning the JSON answer.
    ///
    /// # Errors
    /// Fails on a network error, a non-2xx status or an answer that is not JSON.
    pub async fn get_json(&self, path: &str) -> Result<Value> {
        let request = self.http.get(self.url(path)).bearer_auth(&self.key);
        let response = check_status(request.send().await.context(format!("GET {path}"))?).await?;
        response
            .json()
            .await
            .context(format!("reading the answer of {path}"))
    }

    /// Downloads a file, such as a finished video, from a full URL.
    ///
    /// # Errors
    /// Fails on a network error or a non-2xx status.
    pub async fn get_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let mut request = self.http.get(url);
        if url.starts_with(&self.base_url) {
            request = request.bearer_auth(&self.key);
        }
        let response = check_status(request.send().await.context(format!("GET {url}"))?).await?;
        let bytes = response
            .bytes()
            .await
            .context(format!("downloading {url}"))?;
        Ok(bytes.to_vec())
    }

    /// Starts a POST and returns the response once its status is 2xx. The
    /// chat stream reads the body piece by piece from here.
    pub(crate) async fn post(&self, path: &str, body: &Value) -> Result<reqwest::Response> {
        let request = self
            .http
            .post(self.url(path))
            .bearer_auth(&self.key)
            .json(body);
        check_status(request.send().await.context(format!("POST {path}"))?).await
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }
}

async fn check_status(response: reqwest::Response) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.text().await.unwrap_or_default();
    Err(Error::new(format!(
        "OpenRouter answered {status}: {}",
        body.trim()
    )))
}
