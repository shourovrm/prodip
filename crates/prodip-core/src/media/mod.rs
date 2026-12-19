//! Image, vector and video generation through `OpenRouter`, ported from
//! Jonaki (decision D-016). A tool exists only when its model is set, so the
//! prompt stays short for users who do not generate media. Files go to the
//! session's folder and the model reads only the path, size, model and cost,
//! never base64.

mod svg;
mod video;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};

use crate::config::MediaConfig;
use crate::openrouter::Client;
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};
use crate::{Context, Error, Result};

/// The largest SVG accepted, as in Jonaki.
const MAX_SVG_BYTES: usize = 2 * 1024 * 1024;

/// The generation tools whose model is set in `[media]`.
#[must_use]
pub fn tools(media: &MediaConfig, client: &Client) -> Vec<Arc<dyn Tool>> {
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    if let Some(model) = &media.image_model {
        tools.push(Arc::new(GenerateImage {
            model: model.clone(),
            client: client.clone(),
        }));
    }
    if let Some(model) = &media.vector_model {
        tools.push(Arc::new(GenerateVectorImage {
            model: model.clone(),
            client: client.clone(),
        }));
    }
    if let Some(model) = &media.video_model {
        tools.push(Arc::new(video::GenerateVideo::new(
            model.clone(),
            client.clone(),
        )));
    }
    tools
}

struct GenerateImage {
    model: String,
    client: Client,
}

impl Tool for GenerateImage {
    fn name(&self) -> &'static str {
        "generate_image"
    }

    fn description(&self) -> &'static str {
        "Make a picture from a text description. Costs money; the user approves each call."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "prompt": {"type": "string", "description": "A full description of the picture: subject, setting, style, colours, light, any text in it word for word"},
                "aspect_ratio": {"type": "string", "description": "For example 1:1, 16:9, 9:16, 4:3 or 3:2; the model's default when left out"},
                "quality": {"type": "string", "enum": ["standard", "high"], "description": "high costs more; only when the user asks for it or the picture has small text"},
                "file_name": {"type": "string", "description": "File name without folder or ending, for example blue-door"}
            },
            "required": ["prompt"]
        })
    }

    fn request(&self, arguments: &Value) -> Request {
        spend_request("GenerateImage", arguments)
    }

    fn run<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move { into_output(self.generate(&arguments, context).await) })
    }
}

impl GenerateImage {
    async fn generate(&self, arguments: &Value, context: &ToolContext) -> Result<String> {
        let mut body = json!({"model": self.model, "prompt": required_prompt(arguments)?});
        copy_present(arguments, &mut body, &["aspect_ratio", "quality"]);
        let answer = request_image(&self.client, &body).await?;
        let extension = raster_extension(&answer.media_type, &answer.bytes)?;
        let stem = file_stem(arguments, "image");
        let path = save(
            &context.session_dir.join("images"),
            &stem,
            extension,
            &answer.bytes,
        )?;
        Ok(saved_text(
            &path,
            answer.bytes.len(),
            &self.model,
            answer.cost,
        ))
    }
}

struct GenerateVectorImage {
    model: String,
    client: Client,
}

impl Tool for GenerateVectorImage {
    fn name(&self) -> &'static str {
        "generate_vector_image"
    }

    fn description(&self) -> &'static str {
        "Make a vector picture (an SVG file) from a text description, for logos, icons and diagrams. Costs money; the user approves each call."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "prompt": {"type": "string", "description": "A full description of the vector picture: subject, style, colours, any text in it word for word"},
                "aspect_ratio": {"type": "string", "description": "For example 1:1, 4:3 or 16:9; the model's default when left out"},
                "file_name": {"type": "string", "description": "File name without folder or ending, for example firefly-logo"}
            },
            "required": ["prompt"]
        })
    }

    fn request(&self, arguments: &Value) -> Request {
        spend_request("GenerateVectorImage", arguments)
    }

    fn run<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move { into_output(self.generate(&arguments, context).await) })
    }
}

impl GenerateVectorImage {
    async fn generate(&self, arguments: &Value, context: &ToolContext) -> Result<String> {
        let mut body = json!({"model": self.model, "prompt": required_prompt(arguments)?});
        copy_present(arguments, &mut body, &["aspect_ratio"]);
        let answer = request_image(&self.client, &body).await?;
        if answer.bytes.len() > MAX_SVG_BYTES {
            return Err(Error::new("the SVG is larger than 2 MB and was not saved"));
        }
        let text = String::from_utf8(answer.bytes)
            .map_err(|_| Error::new("the answer is not SVG text"))?;
        svg::check(&text).map_err(|reason| Error::new(format!("{reason}; it was not saved")))?;
        let stem = file_stem(arguments, "vector");
        let path = save(
            &context.session_dir.join("images"),
            &stem,
            "svg",
            text.as_bytes(),
        )?;
        Ok(saved_text(&path, text.len(), &self.model, answer.cost))
    }
}

/// A picture from `POST /images`.
struct ImageAnswer {
    bytes: Vec<u8>,
    /// Empty when the answer does not say.
    media_type: String,
    cost: Option<f64>,
}

/// The answer is `{"data": [{"b64_json": ..., "media_type": ...}], "usage": {"cost": ...}}`;
/// a 200 can still carry `{"error": ...}` from a provider behind `OpenRouter`.
async fn request_image(client: &Client, body: &Value) -> Result<ImageAnswer> {
    let answer = client.post_json("/images", body).await?;
    let first = &answer["data"][0];
    let Some(encoded) = first["b64_json"]
        .as_str()
        .filter(|text| !text.trim().is_empty())
    else {
        let said =
            error_message(&answer).unwrap_or_else(|| "the answer had no image data".to_string());
        return Err(Error::new(said));
    };
    Ok(ImageAnswer {
        bytes: decode_image_data(encoded)?,
        media_type: first["media_type"].as_str().unwrap_or_default().to_string(),
        cost: answer["usage"]["cost"].as_f64(),
    })
}

/// Raster models send base64. Vector models have been seen to send base64,
/// a `data:...;base64,` URI or the SVG itself, which starts with `<`.
fn decode_image_data(encoded: &str) -> Result<Vec<u8>> {
    let text = encoded.trim();
    if text.starts_with('<') {
        return Ok(text.as_bytes().to_vec());
    }
    let base64_text = match text.split_once(";base64,") {
        Some((prefix, data)) if prefix.starts_with("data:") => data,
        _ => text,
    };
    let compact: String = base64_text.chars().filter(|c| !c.is_whitespace()).collect();
    BASE64
        .decode(compact)
        .map_err(|error| Error::new(format!("the image data is not valid base64: {error}")))
}

/// The file ending from the answer's media type, else from the first bytes.
fn raster_extension(media_type: &str, bytes: &[u8]) -> Result<&'static str> {
    match media_type {
        "image/png" => return Ok("png"),
        "image/jpeg" | "image/jpg" => return Ok("jpg"),
        "image/webp" => return Ok("webp"),
        "image/gif" => return Ok("gif"),
        _ => {}
    }
    if bytes.starts_with(b"\x89PNG") {
        return Ok("png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Ok("jpg");
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Ok("webp");
    }
    if bytes.starts_with(b"GIF8") {
        return Ok("gif");
    }
    Err(Error::new(format!(
        "the answer is not a known picture type (media type {media_type:?})"
    )))
}

/// `{"error": {"message": "..."}}` or `{"error": "..."}`.
fn error_message(answer: &Value) -> Option<String> {
    let error = &answer["error"];
    let message = error["message"].as_str().or_else(|| error.as_str())?;
    Some(message.to_string())
}

fn spend_request(tool: &str, arguments: &Value) -> Request {
    Request {
        tool: tool.to_string(),
        subject: arguments["prompt"].as_str().unwrap_or_default().to_string(),
        effect: Effect::Spend,
    }
}

fn required_prompt(arguments: &Value) -> Result<&str> {
    arguments["prompt"]
        .as_str()
        .filter(|prompt| !prompt.trim().is_empty())
        .context("the argument prompt is missing; call again with a full description")
}

/// Copies the named arguments that the model set into the request body.
fn copy_present(arguments: &Value, body: &mut Value, names: &[&str]) {
    for name in names {
        if !arguments[*name].is_null() {
            body[*name] = arguments[*name].clone();
        }
    }
}

/// The model's `file_name` reduced to letters, digits, `-` and `_`, or
/// `<kind>-<unix-ms>` when it gives none.
fn file_stem(arguments: &Value, kind: &str) -> String {
    let requested = arguments["file_name"].as_str().unwrap_or_default();
    let mut stem = String::new();
    for c in requested.chars().take(60) {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            stem.push(c);
        } else if !stem.ends_with('-') {
            stem.push('-');
        }
    }
    let stem = stem.trim_matches('-');
    if stem.is_empty() {
        return format!("{kind}-{}", unix_ms());
    }
    stem.to_string()
}

/// Writes `<dir>/<stem>.<extension>`, adding `-2`, `-3`... rather than
/// overwriting an earlier file.
fn save(dir: &Path, stem: &str, extension: &str, bytes: &[u8]) -> Result<PathBuf> {
    fs::create_dir_all(dir).context(format!("creating {}", dir.display()))?;
    let mut path = dir.join(format!("{stem}.{extension}"));
    let mut number = 2;
    while path.exists() {
        path = dir.join(format!("{stem}-{number}.{extension}"));
        number += 1;
    }
    fs::write(&path, bytes).context(format!("writing {}", path.display()))?;
    Ok(path)
}

fn saved_text(path: &Path, size: usize, model: &str, cost: Option<f64>) -> String {
    let cost = cost.map_or_else(
        || "cost not reported".to_string(),
        |cost| format!("cost ${cost:.4}"),
    );
    format!(
        "Saved {} ({}), model {model}, {cost}",
        path.display(),
        readable_size(size)
    )
}

fn readable_size(bytes: usize) -> String {
    const KILOBYTE: usize = 1024;
    if bytes < KILOBYTE * KILOBYTE {
        return format!("{} KB", bytes.div_ceil(KILOBYTE));
    }
    let tenths_of_megabytes = bytes * 10 / (KILOBYTE * KILOBYTE);
    format!(
        "{}.{} MB",
        tenths_of_megabytes / 10,
        tenths_of_megabytes % 10
    )
}

fn into_output(result: Result<String>) -> ToolOutput {
    match result {
        Ok(text) => ToolOutput::text(text),
        Err(error) => ToolOutput::error(error.to_string()),
    }
}

fn unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SandboxConfig;
    use crate::test_server::{self, Route};

    pub(super) fn context(name: &str) -> ToolContext {
        let session_dir =
            std::env::temp_dir().join(format!("prodip-media-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&session_dir);
        ToolContext {
            project_dir: std::env::temp_dir(),
            session_dir,
            sandbox: SandboxConfig::default(),
            events: None,
        }
    }

    /// Trimmed from Jonaki's recorded answer `image-answer-flux.2-klein-4b.json`.
    const FLUX_ANSWER: &str = r#"{"created":0,"data":[{"b64_json":"/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAAMCAgICAgMCAgIDAwMDBAYEBAQEBAgGBgUGCQgKCgkICQkKDA8MCgsOCwkJDRENDg8QEBEQCgwSExIQEw8QEBD/yQALCAABAAEBAREA/8wABgAQEAX/2gAIAQEAAD8A0s8g/9k=","media_type":"image/jpeg"}],"usage":{"prompt_tokens":18,"completion_tokens":4096,"cost":0.014}}"#;

    #[tokio::test]
    async fn a_picture_is_saved_and_described_without_base64() {
        let (address, seen) =
            test_server::start(vec![Route::new("POST /images", 200, FLUX_ANSWER)]).await;
        let client = Client::with_key(&address, "test-key".to_string());
        let media = MediaConfig {
            image_model: Some("black-forest-labs/flux.2-klein-4b".into()),
            ..MediaConfig::default()
        };
        let tools = tools(&media, &client);
        assert_eq!(tools.len(), 1);
        let arguments =
            json!({"prompt": "a blue door", "aspect_ratio": "1:1", "file_name": "Blue door!"});
        assert_eq!(
            tools[0].request(&arguments),
            Request {
                tool: "GenerateImage".into(),
                subject: "a blue door".into(),
                effect: Effect::Spend
            }
        );

        let context = context("image");
        let output = tools[0].run(arguments, &context).await;
        let path = context.session_dir.join("images/Blue-door.jpg");
        assert_eq!(
            output.text,
            format!(
                "Saved {} (1 KB), model black-forest-labs/flux.2-klein-4b, cost $0.0140",
                path.display()
            )
        );
        assert!(fs::read(&path).unwrap().starts_with(&[0xFF, 0xD8, 0xFF]));
        let request = seen.lock().unwrap()[0].clone();
        assert!(request.starts_with("POST /images\n"), "{request}");
        let body: Value = serde_json::from_str(request.split_once('\n').unwrap().1).unwrap();
        assert_eq!(
            body,
            json!({"model": "black-forest-labs/flux.2-klein-4b", "prompt": "a blue door", "aspect_ratio": "1:1"})
        );
        fs::remove_dir_all(&context.session_dir).unwrap();
    }

    #[tokio::test]
    async fn service_errors_reach_the_model() {
        let routes = vec![Route::new(
            "POST /images",
            402,
            r#"{"error":{"message":"Insufficient credits","code":402}}"#,
        )];
        let (address, _) = test_server::start(routes).await;
        let tool = GenerateImage {
            model: "m".into(),
            client: Client::with_key(&address, "k".into()),
        };
        let output = tool.run(json!({"prompt": "x"}), &context("error")).await;
        assert!(output.is_error);
        assert!(
            output.text.contains("402") && output.text.contains("Insufficient credits"),
            "{}",
            output.text
        );
        let output = tool.run(json!({}), &context("error")).await;
        assert!(output.is_error && output.text.contains("prompt is missing"));
    }

    #[tokio::test]
    async fn a_vector_answer_is_checked_before_it_is_saved() {
        let good = json!({"data": [{"b64_json": "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect/></svg>"}], "usage": {"cost": 0.08}});
        let (address, _) =
            test_server::start(vec![Route::new("POST /images", 200, good.to_string())]).await;
        let tool = GenerateVectorImage {
            model: "recraft/v4.1-vector".into(),
            client: Client::with_key(&address, "k".into()),
        };
        let context = context("vector");
        let output = tool
            .run(
                json!({"prompt": "a firefly logo", "file_name": "firefly"}),
                &context,
            )
            .await;
        assert!(!output.is_error, "{}", output.text);
        assert!(context.session_dir.join("images/firefly.svg").exists());

        let bad = json!({"data": [{"b64_json": BASE64.encode("<svg onload=\"x()\"></svg>")}]});
        let (address, _) =
            test_server::start(vec![Route::new("POST /images", 200, bad.to_string())]).await;
        let tool = GenerateVectorImage {
            model: "m".into(),
            client: Client::with_key(&address, "k".into()),
        };
        let output = tool
            .run(json!({"prompt": "x", "file_name": "bad"}), &context)
            .await;
        assert!(
            output.is_error && output.text.contains("event attribute"),
            "{}",
            output.text
        );
        assert!(!context.session_dir.join("images/bad.svg").exists());
        fs::remove_dir_all(&context.session_dir).unwrap();
    }

    #[test]
    fn picture_types_come_from_the_media_type_then_the_bytes() {
        assert_eq!(raster_extension("image/webp", b"").unwrap(), "webp");
        assert_eq!(raster_extension("", b"\x89PNG\r\n").unwrap(), "png");
        assert_eq!(
            raster_extension("", b"RIFF\0\0\0\0WEBPVP8").unwrap(),
            "webp"
        );
        assert!(raster_extension("", b"plain text").is_err());
    }

    #[test]
    fn image_data_comes_in_three_forms() {
        assert_eq!(decode_image_data("aGk=").unwrap(), b"hi");
        assert_eq!(
            decode_image_data("data:image/png;base64,aGk=").unwrap(),
            b"hi"
        );
        assert_eq!(decode_image_data(" <svg/>").unwrap(), b"<svg/>");
        assert!(decode_image_data("not base64!").is_err());
    }

    #[test]
    fn no_model_means_no_tool() {
        let client = Client::with_key("http://127.0.0.1:1", "k".into());
        assert!(tools(&MediaConfig::default(), &client).is_empty());
    }
}
