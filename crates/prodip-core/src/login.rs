//! Browser sign-in for `/login`: OAuth with PKCE. Prodip opens the
//! provider's page, and a one-shot server on 127.0.0.1 receives the answer
//! the browser is sent back with. PKCE (RFC 7636) means Prodip sends the
//! SHA-256 of a random secret first and the secret itself when it collects
//! the login, so whoever sees only the browser's address cannot collect it.
//!
//! `OpenRouter` gives back an API key. `OpenAI`'s "Sign in with `ChatGPT`",
//! made for third-party agents, gives tokens for `api.openai.com` that
//! last about an hour and are renewed with [`refresh_openai`]. Claude's
//! Claude plan sign-in uses Claude Code's public client id and PKCE flow,
//! with tokens for Anthropic's Messages API renewed by [`refresh_claude`].

use std::collections::BTreeMap;
use std::fmt::Write;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::Url;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::credentials::{self, Credential, Credentials, Tokens};
use crate::providers::{CLAUDE, OPENAI, OPENROUTER};
use crate::{Context, Error, Result};

const LOGIN_TIMEOUT: Duration = Duration::from_mins(5);

const OPENROUTER_AUTHORIZE_URL: &str = "https://openrouter.ai/auth";
const OPENROUTER_KEYS_URL: &str = "https://openrouter.ai/api/v1/auth/keys";

const OPENAI_AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
const OPENAI_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
/// `OpenAI` registers a client for each sign-in from this public id and sends
/// the issued id back with the answer.
const OPENAI_CLIENT_ID: &str = "dynamic_agent_client";
/// `OpenAI`'s sign-in redirects only to this port.
const OPENAI_CALLBACK_PORT: u16 = 1455;
const OPENAI_CALLBACK_PATH: &str = "/auth/callback";
const OPENAI_REDIRECT_URI: &str = "http://127.0.0.1:1455/auth/callback";
const OPENAI_RESOURCE: &str = "https://api.openai.com/v1";
const OPENAI_DIRECT_SCOPE: &str = "chatgpt.tokens.use.direct";
const OPENAI_SCOPE: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

const CLAUDE_AUTHORIZE_URL: &str = "https://claude.ai/oauth/authorize";
const CLAUDE_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
/// Claude Code's public OAuth client, the one pi uses; Anthropic publishes
/// no third-party id for this flow.
const CLAUDE_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CLAUDE_SCOPE: &str = "org:create_api_key user:profile user:inference \
user:sessions:claude_code user:mcp_servers user:file_upload";
/// pi's registered callback port; another port is used if it is taken.
const CLAUDE_CALLBACK_PORT: u16 = 53692;
const CLAUDE_CALLBACK_PATH: &str = "/callback";
/// Tokens count as expired this long before they do, so a request never
/// starts with one about to run out.
const EXPIRY_MARGIN_SECS: u64 = 180;
const CLAUDE_EXPIRY_MARGIN_SECS: u64 = 300;

/// A sign-in waiting for the browser.
pub struct BrowserSignIn {
    /// The provider's page, to open in the browser.
    pub url: String,
    provider_id: &'static str,
    listener: TcpListener,
    callback_path: String,
    verifier: String,
    state: String,
    redirect_uri: String,
}

/// Starts listening for the browser and builds the page to open.
///
/// # Errors
/// Fails when the provider has no browser sign-in or the port is taken.
pub async fn start(provider_id: &str) -> Result<BrowserSignIn> {
    match provider_id {
        OPENAI => start_openai().await,
        OPENROUTER => start_openrouter().await,
        CLAUDE => start_claude().await,
        _ => Err(Error::new(format!("{provider_id} has no browser sign-in"))),
    }
}

impl BrowserSignIn {
    /// Waits up to five minutes for the browser, then collects the login.
    ///
    /// # Errors
    /// Fails on a timeout, a refused sign-in, or a failed exchange.
    pub async fn finish(self) -> Result<Credential> {
        let waiting = wait_for_callback(&self.listener, &self.callback_path);
        let query = tokio::time::timeout(LOGIN_TIMEOUT, waiting)
            .await
            .map_err(|_| Error::new("the sign-in timed out after five minutes"))??;
        let http = reqwest::Client::new();
        match self.provider_id {
            OPENAI => self.finish_openai(&http, &query).await,
            CLAUDE => self.finish_claude(&http, &query).await,
            _ => self.finish_openrouter(&http, &query).await,
        }
    }

    async fn finish_openrouter(
        &self,
        http: &reqwest::Client,
        query: &BTreeMap<String, String>,
    ) -> Result<Credential> {
        let body = json!({
            "code": required(query, "code")?,
            "code_verifier": self.verifier,
            "code_challenge_method": "S256",
        });
        let response = http
            .post(OPENROUTER_KEYS_URL)
            .json(&body)
            .send()
            .await
            .context("collecting the OpenRouter key")?;
        let answer = json_answer(response, "OpenRouter").await?;
        let key = answer["key"]
            .as_str()
            .filter(|key| !key.is_empty())
            .context("OpenRouter's answer carries no key")?;
        Ok(Credential::ApiKey {
            key: key.to_string(),
        })
    }

    async fn finish_openai(
        &self,
        http: &reqwest::Client,
        query: &BTreeMap<String, String>,
    ) -> Result<Credential> {
        check_state(query, &self.state)?;
        let client_id = required(query, "client_id")?;
        let body = form(&[
            ("grant_type", "authorization_code"),
            ("client_id", client_id),
            ("code", required(query, "code")?),
            ("code_verifier", &self.verifier),
            ("redirect_uri", OPENAI_REDIRECT_URI),
            ("resource", OPENAI_RESOURCE),
        ]);
        let answer = post_form(http, OPENAI_TOKEN_URL, body).await?;
        Ok(Credential::OAuth(openai_tokens(&answer, client_id)?))
    }

    async fn finish_claude(
        &self,
        http: &reqwest::Client,
        query: &BTreeMap<String, String>,
    ) -> Result<Credential> {
        check_state(query, &self.state)?;
        let body = claude_exchange_body(
            required(query, "code")?,
            &self.state,
            &self.verifier,
            &self.redirect_uri,
        );
        let answer = post_json(http, CLAUDE_TOKEN_URL, &body, "Claude").await?;
        Ok(Credential::OAuth(claude_tokens(&answer)?))
    }
}

fn check_state(query: &BTreeMap<String, String>, expected: &str) -> Result<()> {
    if query.get("state").map(String::as_str) != Some(expected) {
        return Err(Error::new(
            "the browser's answer belongs to another sign-in; run /login again",
        ));
    }
    Ok(())
}

fn claude_exchange_body(code: &str, state: &str, verifier: &str, redirect_uri: &str) -> Value {
    json!({
        "grant_type": "authorization_code",
        "client_id": CLAUDE_CLIENT_ID,
        "code": code,
        "state": state,
        "redirect_uri": redirect_uri,
        "code_verifier": verifier,
    })
}

async fn start_openrouter() -> Result<BrowserSignIn> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("listening for the browser")?;
    let port = listener.local_addr()?.port();
    // OpenRouter sends no state back; a random path keeps stray requests out.
    let callback_path = format!("/callback/{}", random_token()?);
    let verifier = random_token()?;
    let callback_url = format!("http://127.0.0.1:{port}{callback_path}");
    let url = page_url(
        OPENROUTER_AUTHORIZE_URL,
        &[
            ("callback_url", &callback_url),
            ("code_challenge", &challenge(&verifier)),
            ("code_challenge_method", "S256"),
        ],
    )?;
    Ok(BrowserSignIn {
        url,
        provider_id: OPENROUTER,
        listener,
        callback_path,
        verifier,
        state: String::new(),
        redirect_uri: String::new(),
    })
}

async fn start_openai() -> Result<BrowserSignIn> {
    let listener = TcpListener::bind(("127.0.0.1", OPENAI_CALLBACK_PORT))
        .await
        .context(format!(
            "port {OPENAI_CALLBACK_PORT} is taken, maybe by another sign-in or by Codex CLI"
        ))?;
    let verifier = random_token()?;
    let state = random_token()?;
    let host_id = format!("urn:uuid:{}", device_id()?);
    let url = page_url(
        OPENAI_AUTHORIZE_URL,
        &[
            ("client_id", OPENAI_CLIENT_ID),
            ("agent_name_hint", "Prodip"),
            ("ext_agent_host_id", &host_id),
            ("response_type", "code"),
            ("redirect_uri", OPENAI_REDIRECT_URI),
            ("resource", OPENAI_RESOURCE),
            ("scope", OPENAI_SCOPE),
            ("state", &state),
            ("code_challenge", &challenge(&verifier)),
            ("code_challenge_method", "S256"),
            ("nonce", &random_token()?),
        ],
    )?;
    Ok(BrowserSignIn {
        url,
        provider_id: OPENAI,
        listener,
        callback_path: OPENAI_CALLBACK_PATH.to_string(),
        verifier,
        state,
        redirect_uri: OPENAI_REDIRECT_URI.to_string(),
    })
}

async fn start_claude() -> Result<BrowserSignIn> {
    let listener = match TcpListener::bind(("127.0.0.1", CLAUDE_CALLBACK_PORT)).await {
        Ok(listener) => listener,
        Err(_) => TcpListener::bind("127.0.0.1:0")
            .await
            .context("listening for the browser")?,
    };
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://localhost:{port}{CLAUDE_CALLBACK_PATH}");
    let verifier = random_token()?;
    let url = claude_authorize_url(&redirect_uri, &verifier)?;
    Ok(BrowserSignIn {
        url,
        provider_id: CLAUDE,
        listener,
        callback_path: CLAUDE_CALLBACK_PATH.to_string(),
        state: verifier.clone(),
        verifier,
        redirect_uri,
    })
}

fn claude_authorize_url(redirect_uri: &str, verifier: &str) -> Result<String> {
    page_url(
        CLAUDE_AUTHORIZE_URL,
        &[
            ("code", "true"),
            ("client_id", CLAUDE_CLIENT_ID),
            ("response_type", "code"),
            ("redirect_uri", redirect_uri),
            ("scope", CLAUDE_SCOPE),
            ("code_challenge", &challenge(verifier)),
            ("code_challenge_method", "S256"),
            ("state", verifier),
        ],
    )
}

/// New tokens for ones that expired.
///
/// # Errors
/// Fails when `OpenAI` refuses; then the user signs in again.
pub async fn refresh_openai(http: &reqwest::Client, tokens: &Tokens) -> Result<Tokens> {
    let body = form(&[
        ("grant_type", "refresh_token"),
        ("client_id", &tokens.client_id),
        ("refresh_token", &tokens.refresh),
        ("resource", OPENAI_RESOURCE),
    ]);
    let answer = post_form(http, OPENAI_TOKEN_URL, body)
        .await
        .context("renewing the OpenAI sign-in; run /login again if this persists")?;
    openai_tokens(&answer, &tokens.client_id)
}

/// New Claude tokens for ones that expired. Claude replaces the refresh
/// token on every renewal, so the caller must save the answer.
///
/// # Errors
/// Fails when Claude refuses; then the user signs in again.
pub async fn refresh_claude(http: &reqwest::Client, tokens: &Tokens) -> Result<Tokens> {
    let body = claude_refresh_body(&tokens.refresh);
    let answer = post_json(http, CLAUDE_TOKEN_URL, &body, "Claude")
        .await
        .context("renewing the Claude sign-in; run /login again if this persists")?;
    claude_tokens(&answer)
}

fn claude_refresh_body(refresh_token: &str) -> Value {
    json!({
        "grant_type": "refresh_token",
        "client_id": CLAUDE_CLIENT_ID,
        "refresh_token": refresh_token,
    })
}

fn claude_tokens(answer: &Value) -> Result<Tokens> {
    let field = |name: &str| {
        answer[name]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .context(format!("Claude's token answer has no {name}"))
    };
    let expires_in = answer["expires_in"]
        .as_u64()
        .context("Claude's token answer has no expires_in")?;
    Ok(Tokens {
        access: field("access_token")?,
        refresh: field("refresh_token")?,
        expires_at: now_secs() + expires_in.saturating_sub(CLAUDE_EXPIRY_MARGIN_SECS),
        client_id: CLAUDE_CLIENT_ID.to_string(),
    })
}

/// The tokens in a token answer. Without the direct-use scope the tokens
/// would not reach the API, so that is checked here.
fn openai_tokens(answer: &Value, client_id: &str) -> Result<Tokens> {
    let field = |name: &str| {
        answer[name]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .context(format!("OpenAI's token answer has no {name}"))
    };
    let scope = field("scope")?;
    if !scope
        .split_whitespace()
        .any(|item| item == OPENAI_DIRECT_SCOPE)
    {
        return Err(Error::new(format!(
            "OpenAI did not grant {OPENAI_DIRECT_SCOPE}"
        )));
    }
    let expires_in = answer["expires_in"]
        .as_u64()
        .context("OpenAI's token answer has no expires_in")?;
    Ok(Tokens {
        access: field("access_token")?,
        refresh: field("refresh_token")?,
        expires_at: now_secs() + expires_in.saturating_sub(EXPIRY_MARGIN_SECS),
        client_id: client_id.to_string(),
    })
}

/// Seconds since 1970.
#[must_use]
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The program, and its first arguments, that opens a web address.
/// Windows uses the URL handler, not `start`, whose `cmd` would cut the
/// address at its first `&`.
#[cfg(target_os = "macos")]
const BROWSER_OPENER: &[&str] = &["open"];
#[cfg(windows)]
const BROWSER_OPENER: &[&str] = &["rundll32", "url.dll,FileProtocolHandler"];
#[cfg(not(any(target_os = "macos", windows)))]
const BROWSER_OPENER: &[&str] = &["xdg-open"];

/// Opens `url` in the user's browser.
///
/// # Errors
/// Fails when the system's opener cannot be started.
pub fn open_browser(url: &str) -> Result<()> {
    tokio::process::Command::new(BROWSER_OPENER[0])
        .args(&BROWSER_OPENER[1..])
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context(format!("opening the browser with {}", BROWSER_OPENER[0]))?;
    Ok(())
}

/// Answers requests until one comes to `path`, and returns its query. A
/// browser may ask for other paths first, such as `/favicon.ico`.
async fn wait_for_callback(listener: &TcpListener, path: &str) -> Result<BTreeMap<String, String>> {
    loop {
        let (stream, _) = listener.accept().await.context("waiting for the browser")?;
        let (mut stream, target) = request_target(stream).await?;
        let url = Url::parse(&format!("http://127.0.0.1{target}"))
            .map_err(|error| Error::new(format!("reading the browser's request: {error}")))?;
        if url.path() != path {
            reply(&mut stream, "404 Not Found", "Not found.").await;
            continue;
        }
        let query: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
        if let Some(error) = query.get("error") {
            reply(
                &mut stream,
                "400 Bad Request",
                &format!("Sign-in failed: {error}"),
            )
            .await;
            return Err(Error::new(format!("the sign-in failed: {error}")));
        }
        reply(
            &mut stream,
            "200 OK",
            "Received. You can close this tab; Prodip finishes the sign-in.",
        )
        .await;
        return Ok(query);
    }
}

/// The path and query of a request line such as `GET /a?b=1 HTTP/1.1`.
async fn request_target(stream: TcpStream) -> Result<(TcpStream, String)> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .await
        .context("reading the browser's request")?;
    let target = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    Ok((reader.into_inner(), target))
}

/// A plain-text page for the browser. The sign-in goes on whether or not
/// the browser still listens, so a write error is of no interest.
async fn reply(stream: &mut TcpStream, status: &str, text: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn required<'a>(query: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str> {
    query
        .get(name)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .context(format!("the browser's answer has no {name}"))
}

fn page_url(base: &str, parameters: &[(&str, &str)]) -> Result<String> {
    Url::parse_with_params(base, parameters)
        .map(String::from)
        .map_err(|error| Error::new(format!("building the sign-in address: {error}")))
}

/// `a=1&b=x%20y`, the body of a form POST.
fn form(pairs: &[(&str, &str)]) -> String {
    let mut url = Url::parse("http://form.invalid/").expect("a constant, valid address");
    url.query_pairs_mut().extend_pairs(pairs);
    url.query().unwrap_or_default().to_string()
}

async fn post_form(http: &reqwest::Client, url: &str, body: String) -> Result<Value> {
    let response = http
        .post(url)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(ACCEPT, "application/json")
        .body(body)
        .send()
        .await
        .context(format!("POST {url}"))?;
    json_answer(response, "OpenAI").await
}

async fn post_json(
    http: &reqwest::Client,
    url: &str,
    body: &Value,
    provider: &str,
) -> Result<Value> {
    let response = http
        .post(url)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json")
        .json(body)
        .send()
        .await
        .context(format!("POST {url}"))?;
    json_answer(response, provider).await
}

async fn json_answer(response: reqwest::Response, provider: &str) -> Result<Value> {
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(Error::new(format!(
            "{provider} answered {status}: {}",
            text.trim()
        )));
    }
    serde_json::from_str(&text).context(format!("reading {provider}'s answer"))
}

/// 32 random bytes, URL-safe base64.
fn random_token() -> Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(random_bytes::<32>()?))
}

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    aws_lc_rs::rand::fill(&mut bytes).map_err(|_| Error::new("the system gave no random bytes"))?;
    Ok(bytes)
}

/// The PKCE challenge: the URL-safe base64 of the verifier's SHA-256.
fn challenge(verifier: &str) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest.as_ref())
}

/// This installation's id, a random UUID made on first use and saved with
/// the logins.
fn device_id() -> Result<String> {
    let path = credentials::path()?;
    let mut saved = Credentials::load(&path)?;
    if saved.device_id.is_empty() {
        saved.device_id = random_uuid()?;
        saved.save(&path)?;
    }
    Ok(saved.device_id)
}

/// A version 4 UUID, such as `0b5f…-4…`, from 16 random bytes.
fn random_uuid() -> Result<String> {
    let mut bytes = random_bytes::<16>()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut hex = String::new();
    for byte in bytes {
        // Writing to a String cannot fail.
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_is_the_base64_sha256_of_the_verifier() {
        // Checked with: printf %s <verifier> | openssl dgst -sha256 -binary | base64
        assert_eq!(
            challenge("dBjftJeZ4CVP-mrA2fsPCjV6Qso7UUH6Y0KA0X2Mkn0"),
            "-GTJ6Vs0K5oa6VPbxXTPY1-nHwwA3PX3ikm7Zh1VHEI"
        );
    }

    #[test]
    fn uuids_have_the_version_and_variant_bits() {
        let uuid = random_uuid().unwrap();
        assert_eq!(uuid.len(), 36);
        assert_eq!(&uuid[14..15], "4");
        assert!(matches!(&uuid[19..20], "8" | "9" | "a" | "b"));
    }

    #[test]
    fn forms_are_url_encoded() {
        assert_eq!(form(&[("a", "x y"), ("b", "1&2")]), "a=x+y&b=1%262");
    }

    #[tokio::test]
    async fn the_callback_server_skips_other_paths_and_returns_the_query() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let browser = tokio::spawn(async move {
            let http = reqwest::Client::new();
            let missing = http
                .get(format!("{base}/favicon.ico"))
                .send()
                .await
                .unwrap();
            let done = http
                .get(format!("{base}/cb?code=a%2Bb&state=s"))
                .send()
                .await
                .unwrap();
            (missing.status().as_u16(), done.status().as_u16())
        });
        let query = wait_for_callback(&listener, "/cb").await.unwrap();
        assert_eq!(browser.await.unwrap(), (404, 200));
        assert_eq!(query["code"], "a+b");
        assert_eq!(query["state"], "s");
    }

    #[test]
    fn tokens_without_the_direct_scope_are_refused() {
        let answer = json!({
            "access_token": "a", "refresh_token": "r", "expires_in": 3600, "scope": "openid",
        });
        assert!(openai_tokens(&answer, "c").is_err());
        let answer = json!({
            "access_token": "a", "refresh_token": "r", "expires_in": 3600,
            "scope": OPENAI_SCOPE,
        });
        let tokens = openai_tokens(&answer, "c").unwrap();
        assert!(tokens.expires_at > now_secs() + 3000);
        assert_eq!(tokens.client_id, "c");
    }

    #[test]
    fn the_claude_page_uses_pkce_and_the_verifier_as_state() {
        let verifier = "verifier-1";
        let redirect = "http://localhost:53692/callback";
        let url = Url::parse(&claude_authorize_url(redirect, verifier).unwrap()).unwrap();
        let query: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(url.host_str(), Some("claude.ai"));
        assert_eq!(url.path(), "/oauth/authorize");
        assert_eq!(
            (
                query["code"].as_str(),
                query["client_id"].as_str(),
                query["response_type"].as_str(),
                query["redirect_uri"].as_str(),
                query["scope"].as_str(),
                query["code_challenge_method"].as_str(),
                query["state"].as_str(),
            ),
            (
                "true",
                CLAUDE_CLIENT_ID,
                "code",
                redirect,
                CLAUDE_SCOPE,
                "S256",
                verifier,
            )
        );
        assert_eq!(query["code_challenge"], challenge(verifier));
    }

    #[test]
    fn claude_exchange_and_refresh_send_json_grants() {
        let exchange =
            claude_exchange_body("code-1", "state-1", "verifier-1", "http://localhost/cb");
        assert_eq!(exchange["grant_type"], "authorization_code");
        assert_eq!(exchange["client_id"], CLAUDE_CLIENT_ID);
        assert_eq!(exchange["code"], "code-1");
        assert_eq!(exchange["state"], "state-1");
        assert_eq!(exchange["code_verifier"], "verifier-1");
        assert_eq!(exchange["redirect_uri"], "http://localhost/cb");
        let refresh = claude_refresh_body("refresh-1");
        assert_eq!(refresh["grant_type"], "refresh_token");
        assert_eq!(refresh["client_id"], CLAUDE_CLIENT_ID);
        assert_eq!(refresh["refresh_token"], "refresh-1");
    }

    #[test]
    fn claude_tokens_are_read_with_a_five_minute_margin() {
        let answer = json!({"access_token": "a", "refresh_token": "r", "expires_in": 3600});
        let tokens = claude_tokens(&answer).unwrap();
        assert_eq!(tokens.access, "a");
        assert_eq!(tokens.refresh, "r");
        assert_eq!(tokens.client_id, CLAUDE_CLIENT_ID);
        assert!(tokens.expires_at > now_secs() + 3200);
        assert!(tokens.expires_at <= now_secs() + 3300);
        assert!(claude_tokens(&json!({"access_token": "a"})).is_err());
    }
}
