//! `web_fetch`: reads one web page as plain text. HTML is reduced to its
//! text by a small tag stripper (scripts, navigation, headers and footers
//! left out; `<main>` or `<article>` kept when the page has one); a PDF is
//! read with `pdftotext`. Jonaki uses Readability for this; the stripper is
//! simpler and needs no crate.

use std::time::Duration;

use serde_json::{Value, json};

use super::{cut_to_limit, required_str};
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};

const TIMEOUT: Duration = Duration::from_secs(30);
/// Larger pages are refused rather than read into memory.
const MAX_BYTES: usize = 5_000_000;
/// Elements whose content is never the page's text.
const SKIPPED: [&str; 10] = [
    "script", "style", "noscript", "svg", "nav", "header", "footer", "aside", "form", "template",
];
/// Elements that start a new line.
const BLOCKS: [&str; 14] = [
    "p",
    "div",
    "br",
    "tr",
    "section",
    "article",
    "pre",
    "table",
    "ul",
    "ol",
    "dl",
    "dt",
    "dd",
    "blockquote",
];

pub struct WebFetch {
    pub output_limit: usize,
    pub http: reqwest::Client,
}

impl Tool for WebFetch {
    fn name(&self) -> &'static str {
        "web_fetch"
    }

    fn description(&self) -> &'static str {
        "Read a web page or PDF at an http(s) URL as plain text."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "url": { "type": "string" } },
            "required": ["url"],
        })
    }

    fn request(&self, arguments: &Value) -> Request {
        Request {
            tool: "WebFetch".to_string(),
            subject: host(arguments["url"].as_str().unwrap_or_default()).to_string(),
            effect: Effect::Network,
        }
    }

    fn run<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let url = match required_str(&arguments, "url") {
                Ok(url) => url,
                Err(message) => return ToolOutput::error(message),
            };
            if !url.starts_with("https://") && !url.starts_with("http://") {
                return ToolOutput::error("web_fetch reads only http and https URLs");
            }
            match self.fetch(url, context).await {
                Ok(text) => ToolOutput::text(cut_to_limit(
                    text,
                    self.output_limit,
                    "The rest of the page was left out.",
                )),
                Err(message) => ToolOutput::error(message),
            }
        })
    }
}

impl WebFetch {
    async fn fetch(&self, url: &str, context: &ToolContext) -> Result<String, String> {
        let response = self
            .http
            .get(url)
            .header("User-Agent", "prodip")
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(|error| format!("could not fetch {url}: {error}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("{url} answered {status}"));
        }
        let kind = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_lowercase();
        let body = response
            .bytes()
            .await
            .map_err(|error| format!("reading {url}: {error}"))?;
        if body.len() > MAX_BYTES {
            return Err(format!("{url} is larger than {MAX_BYTES} bytes"));
        }
        if kind.contains("pdf") {
            return super::read_document::pdf_bytes_as_text(&body, context).await;
        }
        let text = String::from_utf8_lossy(&body);
        if kind.contains("html") {
            return Ok(html_to_text(&text));
        }
        if kind.starts_with("text/") || kind.contains("json") || kind.contains("xml") {
            return Ok(text.into_owned());
        }
        Err(format!("web_fetch cannot read {kind} content"))
    }
}

/// `docs.rs` from `https://user@docs.rs:443/tokio?x#y`.
fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let without_user = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    without_user.split(':').next().unwrap_or_default()
}

/// The page's readable text: the main part when marked, without the parts
/// that are never content, with one line per block.
fn html_to_text(html: &str) -> String {
    let mut text = html.to_string();
    for element in SKIPPED {
        text = remove_elements(&text, element);
    }
    let main = inner_of(&text, "main").or_else(|| inner_of(&text, "article"));
    let text = main.unwrap_or(&text);
    let text = tags_to_text(text);
    tidy(&decode_entities(&text))
}

/// The text with every `<name ...>...</name>` cut out, case-insensitively.
fn remove_elements(html: &str, name: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let mut kept = String::new();
    let mut position = 0;
    while let Some(start) = find_tag(&lower, &open, position) {
        kept.push_str(&html[position..start]);
        position = lower[start..]
            .find(&close)
            .map_or(html.len(), |end| start + end + close.len());
    }
    kept.push_str(&html[position..]);
    kept
}

/// The first `<name` at or after `from` that is that tag, not a longer one.
fn find_tag(lower: &str, open: &str, from: usize) -> Option<usize> {
    let mut search = from;
    while let Some(found) = lower[search..].find(open) {
        let start = search + found;
        let next = lower[start + open.len()..].chars().next();
        if matches!(next, Some('>' | ' ' | '\n' | '\t' | '/')) {
            return Some(start);
        }
        search = start + open.len();
    }
    None
}

/// What is between the first `<name ...>` and its `</name>`.
fn inner_of<'a>(html: &'a str, name: &str) -> Option<&'a str> {
    let lower = html.to_ascii_lowercase();
    let start = find_tag(&lower, &format!("<{name}"), 0)?;
    let content_start = start + lower[start..].find('>')? + 1;
    let end = lower[content_start..].find(&format!("</{name}>"))?;
    Some(&html[content_start..content_start + end])
}

/// Tags become nothing, a new line, a list dash or a heading mark. Line
/// breaks in the source are spaces, as a browser shows them.
fn tags_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start].replace('\n', " "));
        let Some(end) = rest[start..].find('>') else {
            break;
        };
        out.push_str(tag_text(&rest[start + 1..start + end]));
        rest = &rest[start + end + 1..];
    }
    out.push_str(&rest.replace('\n', " "));
    out
}

fn tag_text(tag: &str) -> &'static str {
    let name = tag
        .trim_start_matches('/')
        .split([' ', '/', '\n'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let closing = tag.starts_with('/');
    match name.as_str() {
        "li" if !closing => "\n- ",
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if !closing => "\n\n# ",
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "\n",
        "td" | "th" => " ",
        _ if BLOCKS.contains(&name.as_str()) => "\n",
        _ => "",
    }
}

fn decode_entities(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let entity_end = rest[start..].find(';').filter(|end| *end <= 10);
        let decoded = entity_end.and_then(|end| entity(&rest[start + 1..start + end]));
        if let (Some(end), Some(character)) = (entity_end, decoded) {
            out.push(character);
            rest = &rest[start + end + 1..];
        } else {
            out.push('&');
            rest = &rest[start + 1..];
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
        return u32::from_str_radix(hex, 16).ok().and_then(char::from_u32);
    }
    if let Some(decimal) = name.strip_prefix('#') {
        return decimal.parse().ok().and_then(char::from_u32);
    }
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => None,
    }
}

/// Spaces collapsed inside lines, and at most one empty line in a row.
fn tidy(text: &str) -> String {
    let mut out = String::new();
    let mut empty_lines = 0;
    for line in text.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            empty_lines += 1;
            if empty_lines > 1 {
                continue;
            }
        } else {
            empty_lines = 0;
        }
        out.push_str(&line);
        out.push('\n');
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_is_what_rules_match() {
        assert_eq!(host("https://user@docs.rs:443/tokio?x#y"), "docs.rs");
        assert_eq!(host("http://example.com"), "example.com");
    }

    #[test]
    fn a_page_becomes_its_main_text() {
        let html = r#"<html><head><style>p{}</style><script>var a = "<p>";</script></head>
            <body><nav><a href="/">Home</a></nav><main><h1>Tokio</h1><p>An async
            runtime &amp; more&#33;</p><ul><li>fast</li><li>reliable</li></ul></main>
            <footer>© 2026</footer></body></html>"#;
        assert_eq!(
            html_to_text(html),
            "# Tokio\n\nAn async runtime & more!\n\n- fast\n- reliable"
        );
    }

    #[test]
    fn a_longer_tag_name_is_not_taken_for_a_shorter_one() {
        assert_eq!(
            remove_elements("<header>x</header><headline>keep</headline>", "header"),
            "<headline>keep</headline>"
        );
        assert_eq!(decode_entities("a & b &bogus; &lt;"), "a & b &bogus; <");
    }
}
