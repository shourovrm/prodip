//! What `AnonRouter` adds to plain chat completions (decision D-030). Its
//! public catalog gives every model's providers with their own prices, so
//! an answer's tokens become dollars once the `x-anonrouter-selected-model`
//! header names the provider that answered. Requests can name providers as
//! `OpenRouter`'s can. The balance needs a second, management key.

use serde_json::{Value, json};

use crate::chat::ChatRequest;
use crate::credentials::{self, Credential};
use crate::message::Usage;
use crate::models::{self, ModelInfo, ModelProvider, has};
use crate::{Context, Error, Result, paths};

/// Public, about 2 MB, so it is cached for a day and the key never goes there.
const CATALOG_URL: &str = "https://control.anonrouter.ai/v1/catalog/models";
const BALANCE_URL: &str = "https://control.anonrouter.ai/v1/balance";
/// The management key (`arm_…`); the inference key gets 403 on the balance.
/// A key saved with `/login` wins over this variable.
pub const MANAGEMENT_KEY_ENV: &str = "ANONROUTER_MANAGEMENT_KEY";
/// The name the management key is saved under among the logins.
pub const MANAGEMENT_LOGIN: &str = "anonrouter-management";
/// `provider/model`, such as `munito/glm-5.3-flash`.
pub const SELECTED_MODEL_HEADER: &str = "x-anonrouter-selected-model";

/// Dollars per million tokens at one provider.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Prices {
    input: f64,
    output: f64,
    cache_read: f64,
}

/// The provider choice and reasoning effort for a request. A chosen list is
/// tried in order; without fallbacks it goes in `only` too, because
/// `AnonRouter` ignores `allow_fallbacks: false` and answers from another
/// provider. Without a choice, the provider of the model's first answer is
/// asked first, for the prompt cache.
pub(crate) fn add_options(body: &mut Value, request: &ChatRequest<'_>) {
    let options = request.options;
    if !options.providers.is_empty() {
        body["provider"] = if options.allow_fallbacks {
            json!({ "order": options.providers })
        } else {
            json!({ "order": options.providers, "only": options.providers })
        };
    } else if let Some(sticky) = request.sticky_provider {
        body["provider"] = json!({ "order": [sticky] });
    }
    if let Some(effort) = &options.reasoning_effort {
        body["reasoning_effort"] = json!(effort);
    }
}

/// The catalog, from `<data_dir>/anonrouter-models.json` when less than a
/// day old.
///
/// # Errors
/// Fails when the cache cannot be read or written, or the catalog cannot
/// be fetched when the cache is stale.
pub async fn catalog() -> Result<Value> {
    let cache = paths::data_dir()?.join("anonrouter-models.json");
    if let Some(answer) = models::read_fresh(&cache)? {
        return Ok(answer);
    }
    let response = reqwest::get(CATALOG_URL)
        .await
        .context("fetching AnonRouter's catalog")?;
    let answer: Value = response
        .error_for_status()
        .context("fetching AnonRouter's catalog")?
        .json()
        .await
        .context("reading AnonRouter's catalog")?;
    models::save(&cache, &answer)?;
    Ok(answer)
}

/// The chat models: callable, text first, streamed. Each shows the price
/// of its cheapest usable provider and the smallest context window among
/// them, so compaction holds whichever answers.
#[must_use]
pub fn models(catalog: &Value) -> Vec<ModelInfo> {
    let Some(rows) = catalog["models"].as_array() else {
        return Vec::new();
    };
    rows.iter()
        .filter(|row| {
            row["callable"] == true
                && row["primaryModality"] == "text"
                && has(&row["features"], "streaming")
        })
        .filter_map(model_info)
        .collect()
}

fn model_info(row: &Value) -> Option<ModelInfo> {
    let id = row["id"].as_str()?;
    let routes = usable_routes(row);
    let cheapest = routes
        .iter()
        .map(|route| prices_of(route))
        .min_by(|a, b| (a.input + a.output).total_cmp(&(b.input + b.output)))?;
    Some(ModelInfo {
        id: id.to_string(),
        name: row["displayName"].as_str().unwrap_or(id).to_string(),
        context_length: smallest_window(row, &routes),
        prompt_price: cheapest.input,
        completion_price: cheapest.output,
        supports_tools: routes
            .iter()
            .any(|route| has(&route["features"], "tool-calling")),
        supports_images: has(&row["modalities"], "image"),
    })
}

/// The model row itself is one provider and `additionalProviderRoutes`
/// the others. End-to-end encrypted routes take no plain request.
fn usable_routes(row: &Value) -> Vec<&Value> {
    let others = row["additionalProviderRoutes"]
        .as_array()
        .into_iter()
        .flatten();
    std::iter::once(row)
        .chain(others)
        .filter(|route| route["callable"] == true && route["privacyLevel"] != "e2ee")
        .collect()
}

/// Routes without their own window share the model's.
fn smallest_window(row: &Value, routes: &[&Value]) -> u64 {
    let model_window = row["contextTokens"].as_u64().unwrap_or(0);
    routes
        .iter()
        .map(|route| route["contextTokens"].as_u64().unwrap_or(model_window))
        .min()
        .unwrap_or(model_window)
}

fn prices_of(route: &Value) -> Prices {
    let price = |key: &str| route[key].as_f64().unwrap_or(0.0);
    let input = price("inputPriceUsdPerMillion");
    Prices {
        input,
        output: price("outputPriceUsdPerMillion"),
        // Without a cache price, cached tokens cost what others do.
        cache_read: route["cacheReadPriceUsdPerMillion"]
            .as_f64()
            .unwrap_or(input),
    }
}

/// The usable providers of `model`, with their own prices; a provider
/// listed once per variant appears each time.
#[must_use]
pub fn providers(catalog: &Value, model: &str) -> Vec<ModelProvider> {
    let Some(row) = catalog["models"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == model))
    else {
        return Vec::new();
    };
    let model_window = row["contextTokens"].as_u64().unwrap_or(0);
    let mut found = Vec::new();
    for route in usable_routes(row) {
        let Some(tag) = route["provider"].as_str() else {
            continue;
        };
        let prices = prices_of(route);
        found.push(ModelProvider {
            tag: tag.to_string(),
            name: route["providerName"].as_str().unwrap_or(tag).to_string(),
            prompt_price: prices.input,
            completion_price: prices.output,
            context_length: route["contextTokens"].as_u64().unwrap_or(model_window),
            supports_tools: has(&route["features"], "tool-calling"),
        });
    }
    found
}

/// The provider in a `x-anonrouter-selected-model` value.
#[must_use]
pub fn provider_of(selected: &str) -> &str {
    selected
        .split_once('/')
        .map_or(selected, |(provider, _)| provider)
}

/// What `usage` cost at `provider` for `model`. A provider listed twice,
/// once per variant, is priced at its cheaper entry.
///
/// # Errors
/// Fails when the catalog cannot be read or does not list that provider
/// for the model.
pub async fn cost(usage: &Usage, model: &str, provider: &str) -> Result<f64> {
    let catalog = catalog().await?;
    let prices = provider_prices(&catalog, model, provider).context(format!(
        "AnonRouter's catalog has no price for {model} at {provider}"
    ))?;
    Ok(priced(usage, prices))
}

fn provider_prices(catalog: &Value, model: &str, provider: &str) -> Option<Prices> {
    let row = catalog["models"]
        .as_array()?
        .iter()
        .find(|row| row["id"] == model)?;
    let others = row["additionalProviderRoutes"]
        .as_array()
        .into_iter()
        .flatten();
    std::iter::once(row)
        .chain(others)
        .filter(|route| route["provider"] == provider)
        .map(prices_of)
        .min_by(|a, b| a.input.total_cmp(&b.input))
}

fn priced(usage: &Usage, prices: Prices) -> f64 {
    let fresh = usage.prompt_tokens.saturating_sub(usage.cached_tokens);
    let dollars = |tokens: u64, per_million: f64| {
        f64::from(u32::try_from(tokens).unwrap_or(u32::MAX)) * per_million / 1_000_000.0
    };
    dollars(fresh, prices.input)
        + dollars(usage.cached_tokens, prices.cache_read)
        + dollars(usage.completion_tokens, prices.output)
}

/// The dollars available to spend, read with the management key; `None`
/// when that key is not set.
///
/// # Errors
/// Fails when `AnonRouter` cannot be reached, refuses the key, or answers
/// without a balance.
pub async fn balance() -> Result<Option<f64>> {
    let Some(key) = management_key()? else {
        return Ok(None);
    };
    let response = reqwest::Client::new()
        .get(BALANCE_URL)
        .bearer_auth(key)
        .send()
        .await
        .context("reading AnonRouter's balance")?;
    let answer: Value = response
        .error_for_status()
        .context("reading AnonRouter's balance")?
        .json()
        .await
        .context("reading AnonRouter's balance")?;
    available(&answer).map(Some).ok_or_else(|| {
        Error::new(format!(
            "AnonRouter's balance answer has no available_usd: {answer}"
        ))
    })
}

/// Management keys start with `arm_` and inference keys with `ar_`, so
/// `/login` tells them apart by the key alone.
#[must_use]
pub fn is_management_key(key: &str) -> bool {
    key.starts_with("arm_")
}

/// The saved management key, else the one in `ANONROUTER_MANAGEMENT_KEY`.
fn management_key() -> Result<Option<String>> {
    if let Some(Credential::ApiKey { key }) = credentials::saved(MANAGEMENT_LOGIN)? {
        return Ok(Some(key));
    }
    Ok(std::env::var(MANAGEMENT_KEY_ENV).ok())
}

/// `available_usd`, at the top or under `data`; the docs show no example.
fn available(answer: &Value) -> Option<f64> {
    answer["available_usd"]
        .as_f64()
        .or_else(|| answer["data"]["available_usd"].as_f64())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ModelOptions, OpenRouterConfig};

    fn catalog_sample() -> Value {
        json!({ "models": [
            { "id": "z-ai/glm-5.3-flash", "provider": "deepinfra", "displayName": "GLM 5.3 Flash",
              "contextTokens": 1_048_576, "inputPriceUsdPerMillion": 0.173,
              "outputPriceUsdPerMillion": 0.58, "cacheReadPriceUsdPerMillion": 0.035,
              "privacyLevel": "private", "callable": true, "primaryModality": "text",
              "features": ["streaming", "tool-calling"], "modalities": ["text", "image"],
              "additionalProviderRoutes": [
                { "provider": "munito", "privacyLevel": "private", "callable": true,
                  "inputPriceUsdPerMillion": 0.051, "outputPriceUsdPerMillion": 0.2,
                  "features": ["streaming", "tool-calling"] },
                { "provider": "near-ai", "privacyLevel": "e2ee", "callable": true,
                  "inputPriceUsdPerMillion": 0.01, "outputPriceUsdPerMillion": 0.01 },
              ] },
            { "id": "some/image-model", "callable": true, "primaryModality": "image",
              "features": ["streaming"] },
        ] })
    }

    #[test]
    fn chat_models_show_their_cheapest_usable_provider() {
        let listed = models(&catalog_sample());
        assert_eq!(listed.len(), 1);
        let model = &listed[0];
        assert_eq!(
            (model.id.as_str(), model.name.as_str()),
            ("z-ai/glm-5.3-flash", "GLM 5.3 Flash")
        );
        assert!((model.prompt_price - 0.051).abs() < 1e-9);
        assert_eq!(model.context_length, 1_048_576);
        assert!(model.supports_tools && model.supports_images);
    }

    #[test]
    fn a_models_providers_leave_out_encrypted_routes() {
        let found = providers(&catalog_sample(), "z-ai/glm-5.3-flash");
        let tags: Vec<&str> = found.iter().map(|provider| provider.tag.as_str()).collect();
        assert_eq!(tags, ["deepinfra", "munito"]);
        assert_eq!(found[1].context_length, 1_048_576);
        assert!(providers(&catalog_sample(), "missing/model").is_empty());
    }

    #[test]
    fn an_answer_is_priced_at_the_provider_that_gave_it() {
        let catalog = catalog_sample();
        let usage = Usage {
            prompt_tokens: 1_000_000,
            cached_tokens: 400_000,
            completion_tokens: 100_000,
            ..Usage::default()
        };
        let at_deepinfra = provider_prices(&catalog, "z-ai/glm-5.3-flash", "deepinfra").unwrap();
        // 0.6M fresh at 0.173, 0.4M cached at 0.035, 0.1M out at 0.58.
        assert!((priced(&usage, at_deepinfra) - (0.1038 + 0.014 + 0.058)).abs() < 1e-9);
        let at_munito = provider_prices(
            &catalog,
            "z-ai/glm-5.3-flash",
            provider_of("munito/glm-5.3-flash"),
        )
        .unwrap();
        // No cache price at munito: cached tokens cost the input price.
        assert!((priced(&usage, at_munito) - (0.051 + 0.02)).abs() < 1e-9);
        assert_eq!(
            provider_prices(&catalog, "z-ai/glm-5.3-flash", "nobody"),
            None
        );
    }

    #[test]
    fn chosen_providers_without_fallbacks_go_in_only() {
        let routing = OpenRouterConfig::default();
        let options = ModelOptions {
            providers: vec!["entrim".into()],
            allow_fallbacks: false,
            reasoning_effort: Some("low".into()),
        };
        let request = ChatRequest {
            model: "z-ai/glm-5.3-flash",
            messages: &[],
            tools: &[],
            options: &options,
            routing: &routing,
            sticky_provider: Some("munito"),
        };
        let mut body = json!({});
        add_options(&mut body, &request);
        assert_eq!(
            body["provider"],
            json!({ "order": ["entrim"], "only": ["entrim"] })
        );
        assert_eq!(body["reasoning_effort"], "low");
        let options = ModelOptions::default();
        let request = ChatRequest {
            options: &options,
            ..request
        };
        let mut body = json!({});
        add_options(&mut body, &request);
        assert_eq!(body, json!({ "provider": { "order": ["munito"] } }));
    }

    #[test]
    fn management_keys_are_told_apart_by_their_prefix() {
        assert!(is_management_key("arm_abc"));
        assert!(!is_management_key("ar_abc"));
    }

    #[test]
    fn the_balance_is_read_at_the_top_or_under_data() {
        assert_eq!(
            available(&json!({ "available_usd": 4.5, "reserved_usd": 0.2 })),
            Some(4.5)
        );
        assert_eq!(
            available(&json!({ "data": { "available_usd": 1.0 } })),
            Some(1.0)
        );
        assert_eq!(available(&json!({ "error": "no" })), None);
    }
}
