//! `web_search`: searches the web through the first service that answers,
//! as Jonaki does (its D-011). A service that is out of credit or
//! rate-limited hands the search to the next one; any other failure ends the
//! search, so a wrong key is noticed. Each key comes from its own
//! environment variable and is never shown to the model.

use std::fmt::Write as _;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use super::{cut_to_limit, required_str};
use crate::config::{SearchConfig, SearchService};
use crate::prompt::iso_date;
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};

/// Ollama returns whole pages; their snippet is cut to this many characters.
const SNIPPET_CHARS: usize = 300;
/// Exa's page text, when the model asks for page content.
const EXA_CONTENT_CHARS: u32 = 5_000;
const MAX_RESULTS: u64 = 10;
const TIMEOUT: Duration = Duration::from_secs(30);

/// One service the tool may use, with its key.
struct Backend {
    service: SearchService,
    key: String,
    base_url: String,
}

impl Backend {
    /// The service with its key from the environment and its public address;
    /// `None` when the key is not set.
    fn from_env(service: SearchService) -> Option<Self> {
        let key = std::env::var(key_env(service))
            .ok()
            .filter(|key| !key.is_empty())?;
        Some(Self {
            service,
            key,
            base_url: public_url(service).to_string(),
        })
    }
}

pub struct WebSearch {
    backends: Vec<Backend>,
    output_limit: usize,
    http: reqwest::Client,
}

impl WebSearch {
    /// The tool with each configured service whose key is set, in the
    /// configured order; `None` when no key is set.
    #[must_use]
    pub fn from_config(config: &SearchConfig, output_limit: usize) -> Option<Self> {
        let backends: Vec<Backend> = config
            .services
            .iter()
            .filter_map(|service| Backend::from_env(*service))
            .collect();
        if backends.is_empty() {
            return None;
        }
        Some(Self {
            backends,
            output_limit,
            http: reqwest::Client::new(),
        })
    }
}

struct Query {
    text: String,
    site: Option<String>,
    freshness: Option<Freshness>,
    count: u64,
    include_content: bool,
}

#[derive(Debug, Clone, Copy)]
enum Freshness {
    Day,
    Week,
    Month,
    Year,
}

struct SearchResult {
    title: String,
    url: String,
    snippet: String,
    content: Option<String>,
    published: Option<String>,
}

enum Outcome {
    Found(Vec<SearchResult>),
    OutOfCredit(String),
    Failed(String),
}

impl Tool for WebSearch {
    fn name(&self) -> &'static str {
        "web_search"
    }

    fn description(&self) -> &'static str {
        "Search the web. Returns titles, links and snippets; include_content adds page text. \
         A query holds only general topic words, never names, personal details, secrets or \
         file contents: the search service keeps every query."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string" },
                "site": { "type": "string", "description": "Only results from this domain, such as docs.rs" },
                "freshness": { "type": "string", "enum": ["day", "week", "month", "year"] },
                "count": { "type": "integer", "description": "Results wanted, 1 to 10; 5 when left out" },
                "include_content": { "type": "boolean", "description": "Also return page text where the service has it" },
            },
            "required": ["query"],
        })
    }

    fn request(&self, arguments: &Value) -> Request {
        Request {
            tool: "WebSearch".to_string(),
            subject: arguments["query"].as_str().unwrap_or_default().to_string(),
            effect: Effect::Network,
        }
    }

    fn run<'a>(&'a self, arguments: Value, _context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            match parse_query(&arguments) {
                Ok(query) => self.search_in_order(&query).await,
                Err(message) => ToolOutput::error(message),
            }
        })
    }
}

impl WebSearch {
    /// Tries each service until one answers or fails for a reason other
    /// than credit.
    async fn search_in_order(&self, query: &Query) -> ToolOutput {
        let mut out_of_credit = Vec::new();
        for backend in &self.backends {
            match search(&self.http, backend, query).await {
                Outcome::Found(results) => {
                    let text = format_results(name(backend.service), &results);
                    return ToolOutput::text(cut_to_limit(
                        text,
                        self.output_limit,
                        "Ask for fewer results.",
                    ));
                }
                Outcome::OutOfCredit(message) => out_of_credit.push(message),
                Outcome::Failed(message) => return ToolOutput::error(message),
            }
        }
        ToolOutput::error(format!(
            "every search service is out of credit: {}",
            out_of_credit.join("; ")
        ))
    }
}

fn parse_query(arguments: &Value) -> Result<Query, String> {
    let freshness = match arguments["freshness"].as_str() {
        None => None,
        Some("day") => Some(Freshness::Day),
        Some("week") => Some(Freshness::Week),
        Some("month") => Some(Freshness::Month),
        Some("year") => Some(Freshness::Year),
        Some(other) => {
            return Err(format!(
                "freshness is day, week, month or year, not {other}"
            ));
        }
    };
    Ok(Query {
        text: required_str(arguments, "query")?.to_string(),
        site: arguments["site"].as_str().map(str::to_string),
        freshness,
        count: arguments["count"]
            .as_u64()
            .unwrap_or(5)
            .clamp(1, MAX_RESULTS),
        include_content: arguments["include_content"].as_bool().unwrap_or(false),
    })
}

async fn search(http: &reqwest::Client, backend: &Backend, query: &Query) -> Outcome {
    let service = backend.service;
    let (status, text) = match send(http, backend, query).await {
        Ok(answer) => answer,
        Err(error) => {
            return Outcome::Failed(format!("could not search with {}: {error}", name(service)));
        }
    };
    let answer: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if (200..300).contains(&status) && !answer.is_null() {
        return Outcome::Found(results(service, &answer, query.include_content));
    }
    let message = format!(
        "{} answered {status}: {}",
        name(service),
        error_message(&answer, &text)
    );
    if is_out_of_credit(service, status, &message) {
        Outcome::OutOfCredit(message)
    } else {
        Outcome::Failed(message)
    }
}

/// Posts the query and returns the status and the answer's text.
async fn send(
    http: &reqwest::Client,
    backend: &Backend,
    query: &Query,
) -> reqwest::Result<(u16, String)> {
    let service = backend.service;
    let url = format!(
        "{}{}",
        backend.base_url.trim_end_matches('/'),
        path(service)
    );
    let (header, value) = auth_header(service, &backend.key);
    let response = http
        .post(url)
        .header(header, value)
        .json(&body(service, query, SystemTime::now()))
        .timeout(TIMEOUT)
        .send()
        .await?;
    let status = response.status().as_u16();
    Ok((status, response.text().await?))
}

pub(crate) fn name(service: SearchService) -> &'static str {
    match service {
        SearchService::Tavily => "Tavily",
        SearchService::Serper => "Serper",
        SearchService::Ollama => "Ollama",
        SearchService::Exa => "Exa",
    }
}

pub(crate) fn key_env(service: SearchService) -> &'static str {
    match service {
        SearchService::Tavily => "TAVILY_API_KEY",
        SearchService::Serper => "SERPER_API_KEY",
        SearchService::Ollama => "OLLAMA_API_KEY",
        SearchService::Exa => "EXA_API_KEY",
    }
}

fn public_url(service: SearchService) -> &'static str {
    match service {
        SearchService::Tavily => "https://api.tavily.com",
        SearchService::Serper => "https://google.serper.dev",
        SearchService::Ollama => "https://ollama.com",
        SearchService::Exa => "https://api.exa.ai",
    }
}

fn path(service: SearchService) -> &'static str {
    match service {
        SearchService::Ollama => "/api/web_search",
        _ => "/search",
    }
}

fn auth_header(service: SearchService, key: &str) -> (&'static str, String) {
    match service {
        SearchService::Tavily | SearchService::Ollama => ("Authorization", format!("Bearer {key}")),
        SearchService::Serper => ("X-API-KEY", key.to_string()),
        SearchService::Exa => ("x-api-key", key.to_string()),
    }
}

/// The status codes each service documents for an empty account or a rate
/// limit. Serper answers 400 with "Not enough credits" when the account is empty.
fn is_out_of_credit(service: SearchService, status: u16, message: &str) -> bool {
    match service {
        SearchService::Tavily => matches!(status, 429 | 432 | 433),
        SearchService::Serper => status == 429 || message.to_lowercase().contains("credits"),
        SearchService::Ollama | SearchService::Exa => matches!(status, 402 | 429),
    }
}

/// The error text the service sent: Tavily wraps it as `{"detail": {"error"}}`,
/// Serper as `{"message"}`, Ollama and Exa as `{"error"}`.
fn error_message(answer: &Value, text: &str) -> String {
    let said = answer["detail"]["error"]
        .as_str()
        .or_else(|| answer["message"].as_str())
        .or_else(|| answer["error"].as_str());
    if let Some(said) = said {
        return said.to_string();
    }
    let start: String = text.chars().take(300).collect();
    if start.trim().is_empty() {
        "no details".to_string()
    } else {
        start
    }
}

fn body(service: SearchService, query: &Query, now: SystemTime) -> Value {
    match service {
        SearchService::Tavily => tavily_body(query),
        SearchService::Serper => serper_body(query),
        SearchService::Ollama => json!({ "query": with_site(query), "max_results": query.count }),
        SearchService::Exa => exa_body(query, now),
    }
}

fn tavily_body(query: &Query) -> Value {
    let mut body =
        json!({ "query": query.text, "max_results": query.count, "search_depth": "basic" });
    if let Some(site) = &query.site {
        body["include_domains"] = json!([site]);
    }
    if let Some(freshness) = query.freshness {
        body["time_range"] = json!(freshness.word());
    }
    if query.include_content {
        body["include_raw_content"] = json!("markdown");
    }
    body
}

/// Serper returns Google's results and has no domain or content fields, so
/// the site becomes Google's `site:` operator and `include_content` is ignored.
fn serper_body(query: &Query) -> Value {
    let mut body = json!({ "q": with_site(query), "num": query.count });
    if let Some(freshness) = query.freshness {
        body["tbs"] = json!(format!("qdr:{}", freshness.letter()));
    }
    body
}

fn exa_body(query: &Query, now: SystemTime) -> Value {
    let mut body = json!({
        "query": query.text,
        "numResults": query.count,
        "type": "auto",
        "contents": { "highlights": { "numSentences": 2 } },
    });
    if let Some(site) = &query.site {
        body["includeDomains"] = json!([site]);
    }
    if let Some(freshness) = query.freshness {
        let start = now - Duration::from_hours(24 * freshness.days());
        body["startPublishedDate"] = json!(iso_date(start));
    }
    if query.include_content {
        body["contents"]["text"] = json!({ "maxCharacters": EXA_CONTENT_CHARS });
    }
    body
}

fn with_site(query: &Query) -> String {
    match &query.site {
        Some(site) => format!("{} site:{site}", query.text),
        None => query.text.clone(),
    }
}

impl Freshness {
    fn word(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Year => "year",
        }
    }

    fn letter(self) -> char {
        self.word().chars().next().unwrap_or('y')
    }

    fn days(self) -> u64 {
        match self {
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 31,
            Self::Year => 365,
        }
    }
}

fn results(service: SearchService, answer: &Value, include_content: bool) -> Vec<SearchResult> {
    let list = if service == SearchService::Serper {
        "organic"
    } else {
        "results"
    };
    let Some(items) = answer[list].as_array() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for item in items {
        let mut result = match service {
            SearchService::Tavily => tavily_result(item),
            SearchService::Serper => serper_result(item),
            SearchService::Ollama => ollama_result(item),
            SearchService::Exa => exa_result(item),
        };
        if !include_content {
            result.content = None;
        }
        found.push(result);
    }
    found
}

fn tavily_result(item: &Value) -> SearchResult {
    SearchResult {
        title: text(item, "title"),
        url: text(item, "url"),
        snippet: text(item, "content"),
        content: optional_text(item, "raw_content"),
        published: optional_text(item, "published_date"),
    }
}

fn serper_result(item: &Value) -> SearchResult {
    SearchResult {
        title: text(item, "title"),
        url: text(item, "link"),
        snippet: text(item, "snippet"),
        content: None,
        published: optional_text(item, "date"),
    }
}

/// Ollama always sends the page text; the snippet is its start.
fn ollama_result(item: &Value) -> SearchResult {
    let page = text(item, "content");
    SearchResult {
        title: text(item, "title"),
        url: text(item, "url"),
        snippet: snippet_of(&page),
        content: Some(page),
        published: None,
    }
}

fn exa_result(item: &Value) -> SearchResult {
    let highlights: Vec<&str> = item["highlights"]
        .as_array()
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    SearchResult {
        title: text(item, "title"),
        url: text(item, "url"),
        snippet: highlights.join(" … "),
        content: optional_text(item, "text"),
        published: optional_text(item, "publishedDate"),
    }
}

fn text(item: &Value, key: &str) -> String {
    item[key].as_str().unwrap_or_default().to_string()
}

fn optional_text(item: &Value, key: &str) -> Option<String> {
    item[key].as_str().map(str::to_string)
}

/// The page with its whitespace collapsed, cut at a word near `SNIPPET_CHARS`.
fn snippet_of(page: &str) -> String {
    let collapsed = page.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some((cut_at, _)) = collapsed.char_indices().nth(SNIPPET_CHARS) else {
        return collapsed;
    };
    let start = &collapsed[..cut_at];
    let at_word = start.rsplit_once(' ').map_or(start, |(words, _)| words);
    format!("{at_word} …")
}

fn format_results(service_name: &str, results: &[SearchResult]) -> String {
    if results.is_empty() {
        return format!("{service_name} found nothing for this query.");
    }
    let mut out = format!("Results from {service_name}:\n");
    for (index, result) in results.iter().enumerate() {
        let _ = writeln!(out, "\n{}. {}\n   {}", index + 1, result.title, result.url);
        if let Some(published) = &result.published {
            let _ = writeln!(out, "   Published {published}");
        }
        let _ = writeln!(out, "   {}", result.snippet);
        if let Some(content) = &result.content {
            let _ = writeln!(out, "   Page text:\n{content}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::config::SandboxConfig;
    use crate::test_server::{Route, start};

    fn backend(service: SearchService, base_url: String) -> Backend {
        Backend {
            service,
            key: "k".into(),
            base_url,
        }
    }

    fn context() -> ToolContext {
        ToolContext {
            project_dir: PathBuf::from("/tmp"),
            session_dir: PathBuf::from("/tmp"),
            sandbox: SandboxConfig::default(),
            events: None,
        }
    }

    fn query(arguments: &Value) -> Query {
        parse_query(arguments).unwrap()
    }

    #[tokio::test]
    async fn a_service_out_of_credit_hands_over_to_the_next() {
        let (tavily, tavily_seen) = start(vec![Route::new(
            "POST /search",
            432,
            r#"{"detail":{"error":"plan limit"}}"#,
        )])
        .await;
        let serper_answer = r#"{"organic":[{"title":"Tokio","link":"https://tokio.rs","snippet":"An async runtime"}]}"#;
        let (serper, serper_seen) =
            start(vec![Route::new("POST /search", 200, serper_answer)]).await;
        let tool = WebSearch {
            backends: vec![
                backend(SearchService::Tavily, tavily),
                backend(SearchService::Serper, serper),
            ],
            output_limit: 10_000,
            http: reqwest::Client::new(),
        };
        let output = tool
            .run(
                json!({"query": "rust async runtime", "site": "tokio.rs"}),
                &context(),
            )
            .await;
        assert!(!output.is_error, "{}", output.text);
        assert_eq!(
            output.text,
            "Results from Serper:\n\n1. Tokio\n   https://tokio.rs\n   An async runtime\n"
        );
        assert_eq!(tavily_seen.lock().unwrap().len(), 1);
        assert!(
            serper_seen.lock().unwrap()[0].contains(r#""q":"rust async runtime site:tokio.rs""#)
        );
    }

    #[tokio::test]
    async fn any_other_failure_stops_the_search() {
        let (tavily, _) = start(vec![Route::new(
            "POST /search",
            401,
            r#"{"detail":{"error":"bad key"}}"#,
        )])
        .await;
        let (exa, exa_seen) =
            start(vec![Route::new("POST /search", 200, r#"{"results":[]}"#)]).await;
        let tool = WebSearch {
            backends: vec![
                backend(SearchService::Tavily, tavily),
                backend(SearchService::Exa, exa),
            ],
            output_limit: 10_000,
            http: reqwest::Client::new(),
        };
        let output = tool.run(json!({"query": "x"}), &context()).await;
        assert!(output.is_error);
        assert_eq!(output.text, "Tavily answered 401: bad key");
        assert!(exa_seen.lock().unwrap().is_empty());
    }

    #[test]
    fn each_service_gets_its_own_request_shape() {
        let wanted = query(
            &json!({"query": "q", "site": "a.b", "freshness": "week", "count": 3, "include_content": true}),
        );
        let tavily = tavily_body(&wanted);
        assert_eq!(tavily["include_domains"], json!(["a.b"]));
        assert_eq!(tavily["time_range"], "week");
        assert_eq!(serper_body(&wanted)["tbs"], "qdr:w");
        let day_100 = SystemTime::UNIX_EPOCH + Duration::from_hours(24 * 100);
        let exa = exa_body(&wanted, day_100);
        assert_eq!(exa["startPublishedDate"], "1970-04-04");
        assert_eq!(exa["contents"]["text"]["maxCharacters"], 5_000);
    }

    #[test]
    fn ollama_pages_become_short_snippets() {
        let page = "word ".repeat(200);
        let snippet = snippet_of(&page);
        assert!(snippet.ends_with("word …"));
        assert!(snippet.chars().count() <= SNIPPET_CHARS + 2);
        assert_eq!(snippet_of("short\n\npage"), "short page");
    }

    #[test]
    fn a_count_outside_one_to_ten_is_clamped_and_bad_freshness_is_refused() {
        assert_eq!(query(&json!({"query": "q", "count": 50})).count, 10);
        assert!(parse_query(&json!({"query": "q", "freshness": "hour"})).is_err());
    }
}
