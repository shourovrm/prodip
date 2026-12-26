//! The HTTP client for the chosen provider. Chat streaming lives in
//! `chat.rs` and `responses.rs`; this file holds the connection, the key,
//! and the plain JSON calls other parts share, such as the model list and
//! the media endpoints.

use std::env;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::Mutex;

use crate::config::Config;
use crate::credentials::{self, Credential, Tokens};
use crate::providers::{self, CLAUDE, OPENROUTER, Provider};
use crate::{Context, Error, Result, login};

#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    provider: &'static Provider,
    base_url: String,
    auth: Auth,
}

/// An API key, or sign-in tokens that `bearer` renews when they expire.
/// Clones share the tokens, so one renewal serves them all.
#[derive(Clone)]
enum Auth {
    Key(String),
    Tokens(Arc<Mutex<Tokens>>),
}

impl fmt::Debug for Auth {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Auth(hidden)")
    }
}

impl Client {
    /// A client for the provider the config names.
    ///
    /// # Errors
    /// Fails when the provider is unknown or there is no key for it.
    pub fn new(config: &Config) -> Result<Self> {
        Self::for_provider(&config.provider, config)
    }

    /// A client for `provider_id` with its saved login, else the key in its
    /// environment variable. `OpenRouter`'s address and variable come from
    /// the config, so tests and proxies can change them.
    ///
    /// # Errors
    /// Fails when the provider is unknown or there is no key for it.
    pub fn for_provider(provider_id: &str, config: &Config) -> Result<Self> {
        let provider = providers::find(provider_id)
            .context(format!("unknown provider \"{provider_id}\" in config"))?;
        let (base_url, key_env) = if provider.id == OPENROUTER {
            (
                config.openrouter.base_url.as_str(),
                config.openrouter.key_env.as_str(),
            )
        } else {
            (provider.base_url, provider.key_env)
        };
        let auth = match credentials::saved(provider.id)? {
            Some(Credential::ApiKey { key }) => Auth::Key(key),
            Some(Credential::OAuth(tokens)) => Auth::Tokens(Arc::new(Mutex::new(tokens))),
            None => Auth::Key(env_key(key_env, provider.name)?),
        };
        Ok(Self::with_auth(provider, base_url, auth))
    }

    /// An `OpenRouter` client for a given address and key; tests point it at
    /// a local server.
    #[must_use]
    pub fn with_key(base_url: &str, key: String) -> Self {
        // OpenRouter is first in the table.
        Self::with_auth(&providers::PROVIDERS[0], base_url, Auth::Key(key))
    }

    /// A client for any provider at a given address, for tests.
    #[must_use]
    pub fn with_provider_key(provider: &'static Provider, base_url: &str, key: String) -> Self {
        Self::with_auth(provider, base_url, Auth::Key(key))
    }

    fn with_auth(provider: &'static Provider, base_url: &str, auth: Auth) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        Self {
            http,
            provider,
            base_url: base_url.trim_end_matches('/').to_string(),
            auth,
        }
    }

    #[must_use]
    pub fn provider(&self) -> &'static Provider {
        self.provider
    }

    /// True for `OpenRouter`, whose extras (routing, balance, model
    /// details, media) other providers lack.
    #[must_use]
    pub fn is_openrouter(&self) -> bool {
        self.provider.id == OPENROUTER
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

    /// `POST` to a full URL beside the API, such as `OpenRouter`'s
    /// `/api/alpha/decisions`, with the same key; returns the JSON answer.
    ///
    /// # Errors
    /// Fails on a network error, a non-2xx status (with the body in the
    /// message) or an answer that is not JSON.
    pub async fn post_json_to_url(&self, url: &str, body: &Value) -> Result<Value> {
        let response = self.post_to_url(url, body).await?;
        response
            .json()
            .await
            .context(format!("reading the answer of {url}"))
    }

    /// `GET <base_url><path>`, returning the JSON answer.
    ///
    /// # Errors
    /// Fails on a network error, a non-2xx status or an answer that is not JSON.
    pub async fn get_json(&self, path: &str) -> Result<Value> {
        let request = self
            .http
            .get(self.url(path))
            .bearer_auth(self.bearer().await?);
        let request = self.anthropic_headers(request, false);
        let response = self
            .check_status(request.send().await.context(format!("GET {path}"))?)
            .await?;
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
            request = request.bearer_auth(self.bearer().await?);
        }
        let response = self
            .check_status(request.send().await.context(format!("GET {url}"))?)
            .await?;
        let bytes = response
            .bytes()
            .await
            .context(format!("downloading {url}"))?;
        Ok(bytes.to_vec())
    }

    /// Starts a POST and returns the response once its status is 2xx. The
    /// chat stream reads the body piece by piece from here.
    pub(crate) async fn post(&self, path: &str, body: &Value) -> Result<reqwest::Response> {
        self.post_to_url(&self.url(path), body).await
    }

    async fn post_to_url(&self, url: &str, body: &Value) -> Result<reqwest::Response> {
        let request = self
            .http
            .post(url)
            .bearer_auth(self.bearer().await?)
            .json(body);
        let request = self.anthropic_headers(request, true);
        self.check_status(request.send().await.context(format!("POST {url}"))?)
            .await
    }

    /// The Claude plan's sign-in token needs Anthropic's version header;
    /// messages also carry the Claude Code identity headers and beta flags.
    fn anthropic_headers(
        &self,
        request: reqwest::RequestBuilder,
        messages: bool,
    ) -> reqwest::RequestBuilder {
        if self.provider.id != CLAUDE {
            return request;
        }
        let request = request.header("anthropic-version", crate::messages::ANTHROPIC_VERSION);
        if messages {
            request
                .header("anthropic-beta", crate::messages::CLAUDE_CODE_BETA)
                .header("user-agent", crate::messages::CLAUDE_CODE_USER_AGENT)
                .header("x-app", "cli")
        } else {
            request.header("anthropic-beta", crate::messages::MODEL_LIST_BETA)
        }
    }

    /// The key, or the access token, renewed and saved first when it expired.
    async fn bearer(&self) -> Result<String> {
        let tokens = match &self.auth {
            Auth::Key(key) => return Ok(key.clone()),
            Auth::Tokens(tokens) => tokens,
        };
        let mut tokens = tokens.lock().await;
        if tokens.expires_at > login::now_secs() {
            return Ok(tokens.access.clone());
        }
        let renewed = if self.provider.id == CLAUDE {
            login::refresh_claude(&self.http, &tokens).await?
        } else {
            login::refresh_openai(&self.http, &tokens).await?
        };
        credentials::save_login(self.provider.id, Credential::OAuth(renewed.clone()))?;
        *tokens = renewed;
        Ok(tokens.access.clone())
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    async fn check_status(&self, response: reqwest::Response) -> Result<reqwest::Response> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body = response.text().await.unwrap_or_default();
        Err(Error::new(format!(
            "{} answered {status}: {}",
            self.provider.name,
            body.trim()
        )))
    }
}

fn env_key(variable: &str, provider_name: &str) -> Result<String> {
    env::var(variable)
        .ok()
        .filter(|key| !key.is_empty())
        .context(format!(
            "no key for {provider_name}: run /login, or export {variable}"
        ))
}
