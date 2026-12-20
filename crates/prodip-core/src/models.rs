//! The models a provider offers, for `/model` and `/scoped-models`.
//! `OpenRouter`'s list is cached for a day in `<data_dir>/models.json`,
//! because it is large and changes slowly; other providers' short lists are
//! fetched each time.

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::client::Client;
use crate::{Context, Result, paths};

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

/// Every model, from the cache when it is less than a day old.
///
/// # Errors
/// Fails when the cache cannot be read or written, or `OpenRouter` cannot
/// be reached when the cache is stale.
pub async fn all(client: &Client) -> Result<Vec<ModelInfo>> {
    if !client.is_openrouter() {
        return listed(client).await;
    }
    let cache = paths::data_dir()?.join("models.json");
    let answer = cached_answer(client, &cache).await?;
    Ok(parse(&answer))
}

/// The ids another provider lists at `GET /models`. They come without
/// prices or context windows, which stay 0.
async fn listed(client: &Client) -> Result<Vec<ModelInfo>> {
    let answer = client.get_json("/models").await?;
    let models = answer["data"]
        .as_array()
        .context(format!("{} sent no model list", client.provider().name))?;
    let mut listed = Vec::new();
    for id in models.iter().filter_map(|model| model["id"].as_str()) {
        listed.push(ModelInfo {
            id: id.to_string(),
            name: id.to_string(),
            context_length: 0,
            prompt_price: 0.0,
            completion_price: 0.0,
            supports_tools: true,
            supports_images: false,
        });
    }
    Ok(listed)
}

/// The `GET /models` answer, from `cache` when fresh, else fetched and saved.
async fn cached_answer(client: &Client, cache: &Path) -> Result<Value> {
    if is_fresh(cache)? {
        let text = fs::read_to_string(cache).context(format!("reading {}", cache.display()))?;
        return serde_json::from_str(&text).context(format!(
            "parsing {}; delete it to fetch the list again",
            cache.display()
        ));
    }
    let answer = client.get_json("/models").await?;
    save(cache, &answer)?;
    Ok(answer)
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
fn save(cache: &Path, answer: &Value) -> Result<()> {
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
    let has = |list: &Value, item: &str| {
        list.as_array()
            .is_some_and(|items| items.iter().any(|value| value == item))
    };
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
    use crate::test_server::{Route, start};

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

    #[tokio::test]
    async fn the_list_is_fetched_once_then_read_from_the_cache() {
        let (url, seen) = start(vec![Route::new("GET /models", 200, ANSWER)]).await;
        let client = Client::with_key(&url, "test".into());
        let dir = std::env::temp_dir().join(format!("prodip-models-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache = dir.join("models.json");
        let first = cached_answer(&client, &cache).await.unwrap();
        let second = cached_answer(&client, &cache).await.unwrap();
        assert_eq!(first, second);
        assert_eq!(seen.lock().unwrap().len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
