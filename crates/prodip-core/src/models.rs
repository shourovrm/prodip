//! The models a provider offers, for `/model` and `/scoped-models`.
//! `OpenRouter`'s list is cached for a day in `<data_dir>/models.json`,
//! because it is large and changes slowly; so are other providers' lists
//! and `AnonRouter`'s public catalog (`anonrouter.rs`).

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::client::Client;
use crate::providers::{ANONROUTER, CLAUDE};
use crate::{Context, Error, Result, anonrouter, paths};

const CACHE_AGE: Duration = Duration::from_hours(24);

#[derive(Debug, Clone, PartialEq)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub context_length: u64,
    /// Dollars per million prompt tokens; 0 when `OpenRouter` gives none.
    pub prompt_price: f64,
    /// Dollars per million completion tokens; 0 when `OpenRouter` gives none.
    pub completion_price: f64,
    pub supports_tools: bool,
    pub supports_images: bool,
}

/// One provider of a model, for `/providers`.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelProvider {
    /// The name requests use, such as `deepinfra/fp4` or `munito`.
    pub tag: String,
    pub name: String,
    /// Dollars per million tokens.
    pub prompt_price: f64,
    pub completion_price: f64,
    pub context_length: u64,
    pub supports_tools: bool,
}

/// The providers that serve `model` on `OpenRouter` or `AnonRouter`,
/// cheapest first, each once.
///
/// # Errors
/// Fails for providers that do not route, or when the list cannot be read.
pub async fn providers_of(client: &Client, model: &str) -> Result<Vec<ModelProvider>> {
    let mut found = if client.provider().id == ANONROUTER {
        anonrouter::providers(&anonrouter::catalog().await?, model)
    } else if client.is_openrouter() {
        let answer = client
            .get_json(&format!("/models/{model}/endpoints"))
            .await?;
        openrouter_providers(&answer)
    } else {
        return Err(Error::new(format!(
            "{} has no providers to choose between",
            client.provider().name
        )));
    };
    found.sort_by(|a, b| {
        (a.prompt_price + a.completion_price).total_cmp(&(b.prompt_price + b.completion_price))
    });
    let mut seen = std::collections::BTreeSet::new();
    found.retain(|provider| seen.insert(provider.tag.clone()));
    Ok(found)
}

fn openrouter_providers(answer: &Value) -> Vec<ModelProvider> {
    let Some(endpoints) = answer["data"]["endpoints"].as_array() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for endpoint in endpoints {
        let Some(tag) = endpoint["tag"].as_str() else {
            continue;
        };
        found.push(ModelProvider {
            tag: tag.to_string(),
            name: endpoint["provider_name"]
                .as_str()
                .unwrap_or(tag)
                .to_string(),
            prompt_price: per_million(&endpoint["pricing"]["prompt"]),
            completion_price: per_million(&endpoint["pricing"]["completion"]),
            context_length: endpoint["context_length"].as_u64().unwrap_or(0),
            supports_tools: has(&endpoint["supported_parameters"], "tools"),
        });
    }
    found
}

pub(crate) fn has(list: &Value, item: &str) -> bool {
    list.as_array()
        .is_some_and(|items| items.iter().any(|value| value == item))
}

/// Every model of the client's provider, from a cache less than a day old:
/// `models.json` for `OpenRouter`, `models-<provider>.json` for others,
/// whose lists also change slowly but took a request on every opening.
///
/// # Errors
/// Fails when the cache cannot be read or written, or the provider cannot
/// be reached when the cache is stale.
pub async fn all(client: &Client) -> Result<Vec<ModelInfo>> {
    if client.provider().id == ANONROUTER {
        return Ok(anonrouter::models(&anonrouter::catalog().await?));
    }
    let name = if client.is_openrouter() {
        "models.json".to_string()
    } else {
        format!("models-{}.json", client.provider().id)
    };
    let path = if client.provider().id == CLAUDE {
        "/models?limit=1000"
    } else {
        "/models"
    };
    let answer = cached_answer(client, path, &paths::data_dir()?.join(name)).await?;
    if client.is_openrouter() {
        return Ok(parse(&answer));
    }
    parse_listed(&answer).context(format!("{} sent no model list", client.provider().name))
}

/// Most providers answer `{"data": [{"id": …}]}`, with ids only; Anthropic
/// adds `display_name` and `max_input_tokens`. `OpenAI`'s sign-in answers as it does for Codex CLI:
/// `{"models": [{"slug": …}]}` with names and context windows, and models
/// marked `hide` that Codex does not offer either.
fn parse_listed(answer: &Value) -> Option<Vec<ModelInfo>> {
    if let Some(models) = answer["data"].as_array() {
        return Some(
            models
                .iter()
                .filter_map(|model| {
                    let id = model["id"].as_str()?;
                    let name = model["display_name"]
                        .as_str()
                        .or_else(|| model["name"].as_str())
                        .unwrap_or(id);
                    let context = model["context_window"]
                        .as_u64()
                        .or_else(|| model["context_length"].as_u64())
                        .or_else(|| model["max_input_tokens"].as_u64())
                        .unwrap_or(0);
                    Some(listed_model(id, name, context, false))
                })
                .collect(),
        );
    }
    let mut listed = Vec::new();
    for model in answer["models"].as_array()? {
        let Some(slug) = model["slug"].as_str() else {
            continue;
        };
        if model["visibility"] == "hide" {
            continue;
        }
        let name = model["display_name"].as_str().unwrap_or(slug);
        let context = model["context_window"].as_u64().unwrap_or(0);
        let images = model["input_modalities"]
            .as_array()
            .is_some_and(|kinds| kinds.iter().any(|kind| kind == "image"));
        listed.push(listed_model(slug, name, context, images));
    }
    Some(listed)
}

fn listed_model(id: &str, name: &str, context_length: u64, supports_images: bool) -> ModelInfo {
    ModelInfo {
        id: id.to_string(),
        name: name.to_string(),
        context_length,
        prompt_price: 0.0,
        completion_price: 0.0,
        supports_tools: true,
        supports_images,
    }
}

/// The `GET /models` answer, from `cache` when fresh, else fetched and saved.
async fn cached_answer(client: &Client, path: &str, cache: &Path) -> Result<Value> {
    if let Some(answer) = read_fresh(cache)? {
        return Ok(answer);
    }
    let answer = client.get_json(path).await?;
    save(cache, &answer)?;
    Ok(answer)
}

/// The cached answer when it is less than a day old.
pub(crate) fn read_fresh(cache: &Path) -> Result<Option<Value>> {
    if !is_fresh(cache)? {
        return Ok(None);
    }
    let text = fs::read_to_string(cache).context(format!("reading {}", cache.display()))?;
    let answer = serde_json::from_str(&text).context(format!(
        "parsing {}; delete it to fetch the list again",
        cache.display()
    ))?;
    Ok(Some(answer))
}

fn is_fresh(cache: &Path) -> Result<bool> {
    if !cache.exists() {
        return Ok(false);
    }
    let modified = fs::metadata(cache)
        .and_then(|metadata| metadata.modified())
        .context(format!("reading the time of {}", cache.display()))?;
    // A time in the future, from a clock change, counts as just written.
    let age = modified.elapsed().unwrap_or_default();
    Ok(age < CACHE_AGE)
}

/// Writes beside the cache and renames, so a crash never leaves half a file.
pub(crate) fn save(cache: &Path, answer: &Value) -> Result<()> {
    if let Some(dir) = cache.parent() {
        fs::create_dir_all(dir).context(format!("creating {}", dir.display()))?;
    }
    let partial = cache.with_extension("json.partial");
    fs::write(&partial, answer.to_string()).context(format!("writing {}", partial.display()))?;
    fs::rename(&partial, cache).context(format!("writing {}", cache.display()))
}

fn parse(answer: &Value) -> Vec<ModelInfo> {
    let Some(models) = answer["data"].as_array() else {
        return Vec::new();
    };
    models.iter().filter_map(model_info).collect()
}

fn model_info(model: &Value) -> Option<ModelInfo> {
    let id = model["id"].as_str()?.to_string();
    Some(ModelInfo {
        name: model["name"].as_str().unwrap_or(&id).to_string(),
        context_length: model["context_length"].as_u64().unwrap_or(0),
        prompt_price: per_million(&model["pricing"]["prompt"]),
        completion_price: per_million(&model["pricing"]["completion"]),
        supports_tools: has(&model["supported_parameters"], "tools"),
        supports_images: has(&model["architecture"]["input_modalities"], "image"),
        id,
    })
}

/// `OpenRouter` gives dollars per token as a string, such as `"0.0000003"`.
fn per_million(price: &Value) -> f64 {
    let per_token = price
        .as_str()
        .and_then(|text| text.parse::<f64>().ok())
        .unwrap_or(0.0);
    per_token * 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers;
    use crate::test_server::{Route, serve_once, start};

    #[test]
    fn the_openai_sign_in_list_gives_names_and_windows_without_hidden_models() {
        let answer = serde_json::json!({ "models": [
            { "slug": "gpt-6-luna", "display_name": "GPT-6-Luna", "context_window": 272_000,
              "input_modalities": ["text", "image"], "visibility": "list" },
            { "slug": "codex-auto-review", "visibility": "hide" },
        ] });
        let listed = parse_listed(&answer).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            (listed[0].id.as_str(), listed[0].name.as_str()),
            ("gpt-6-luna", "GPT-6-Luna")
        );
        assert_eq!(listed[0].context_length, 272_000);
        assert!(listed[0].supports_images);
        assert!(parse_listed(&serde_json::json!({ "error": "no" })).is_none());
    }

    #[test]
    fn anthropics_list_gives_the_display_name_and_window() {
        let answer = serde_json::json!({"data": [{
            "type": "model", "id": "claude-sonnet-5",
            "display_name": "Claude Sonnet 5", "max_input_tokens": 1_000_000
        }]});
        let listed = parse_listed(&answer).unwrap();
        assert_eq!(listed[0].id, "claude-sonnet-5");
        assert_eq!(listed[0].name, "Claude Sonnet 5");
        assert_eq!(listed[0].context_length, 1_000_000);
    }

    const ANSWER: &str = r#"{"data":[{"id":"qwen/q","name":"Qwen Q","context_length":262144,
        "pricing":{"prompt":"0.0000003","completion":"0.0000012"},
        "supported_parameters":["tools","temperature"],
        "architecture":{"input_modalities":["text","image"]}},
        {"name":"no id"}]}"#;

    #[test]
    fn models_are_read_with_prices_per_million() {
        let models = parse(&serde_json::from_str(ANSWER).unwrap());
        assert_eq!(models.len(), 1);
        let model = &models[0];
        assert_eq!(model.name, "Qwen Q");
        assert_eq!(model.context_length, 262_144);
        assert!((model.prompt_price - 0.3).abs() < 1e-9);
        assert!((model.completion_price - 1.2).abs() < 1e-9);
        assert!(model.supports_tools && model.supports_images);
    }

    #[test]
    fn openrouter_providers_come_from_the_endpoints() {
        let answer = serde_json::json!({ "data": { "endpoints": [
            { "tag": "fireworks/spot", "provider_name": "Fireworks", "context_length": 1000,
              "pricing": { "prompt": "0.0000001", "completion": "0.0000002" },
              "supported_parameters": ["tools"] },
            { "provider_name": "no tag" },
        ] } });
        let found = openrouter_providers(&answer);
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].tag.as_str(), found[0].name.as_str()),
            ("fireworks/spot", "Fireworks")
        );
        assert!((found[0].completion_price - 0.2).abs() < 1e-9);
        assert!(found[0].supports_tools);
    }

    #[tokio::test]
    async fn claudes_model_list_sends_the_oauth_beta_header() {
        let (url, sent) = serve_once("200 OK", "application/json", "{\"data\":[]}").await;
        let client =
            Client::with_provider_key(providers::find(CLAUDE).unwrap(), &url, "token".into());
        client.get_json("/models?limit=1000").await.unwrap();
        let sent = sent.await.unwrap();
        assert!(sent.starts_with("GET /models?limit=1000"));
        assert!(sent.contains("anthropic-version: 2023-06-01"));
        assert!(sent.contains("anthropic-beta: oauth-2025-04-20"));
    }

    #[tokio::test]
    async fn the_list_is_fetched_once_then_read_from_the_cache() {
        let (url, seen) = start(vec![Route::new("GET /models", 200, ANSWER)]).await;
        let client = Client::with_key(&url, "test".into());
        let dir = std::env::temp_dir().join(format!("prodip-models-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache = dir.join("models.json");
        let first = cached_answer(&client, "/models", &cache).await.unwrap();
        let second = cached_answer(&client, "/models", &cache).await.unwrap();
        assert_eq!(first, second);
        assert_eq!(seen.lock().unwrap().len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
