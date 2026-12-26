//! The model providers Prodip can talk to, for `/login` and `/model`.
//! Most speak the `OpenAI` chat completions format; `OpenAI` and Meta use
//! its Responses API instead. Addresses and key names follow each
//! provider's documentation (decision D-024).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    /// `POST /chat/completions`, the format most providers copy.
    ChatCompletions,
    /// `POST /responses`, the only one `OpenAI`'s sign-in tokens reach.
    Responses,
    /// `POST /messages`, the only one `Claude`'s sign-in tokens reach.
    Messages,
}

/// How `/login` signs in to a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    /// The user pastes an API key.
    ApiKey,
    /// The provider's page opens in the browser; see `login.rs`.
    Browser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub base_url: &'static str,
    /// The environment variable read when no login is saved.
    pub key_env: &'static str,
    pub api: Api,
    pub sign_in: SignIn,
}

pub const OPENROUTER: &str = "openrouter";
pub const OPENAI: &str = "openai";
pub const CLAUDE: &str = "claude";
pub const ANONROUTER: &str = "anonrouter";

/// Every provider, in the order `/login` lists them.
pub const PROVIDERS: &[Provider] = &[
    Provider {
        sign_in: SignIn::Browser,
        ..with_key(
            OPENROUTER,
            "OpenRouter",
            "https://openrouter.ai/api/v1",
            "OPENROUTER_API_KEY",
        )
    },
    Provider {
        api: Api::Responses,
        sign_in: SignIn::Browser,
        ..with_key(
            OPENAI,
            "OpenAI (ChatGPT sign-in)",
            "https://api.openai.com/v1",
            "OPENAI_API_KEY",
        )
    },
    Provider {
        api: Api::Messages,
        sign_in: SignIn::Browser,
        ..with_key(
            CLAUDE,
            "Claude (Claude plan sign-in)",
            "https://api.anthropic.com/v1",
            "ANTHROPIC_OAUTH_TOKEN",
        )
    },
    with_key(
        "anthropic",
        "Anthropic",
        "https://api.anthropic.com/v1",
        "ANTHROPIC_API_KEY",
    ),
    with_key(
        "google",
        "Google Gemini",
        "https://generativelanguage.googleapis.com/v1beta/openai",
        "GEMINI_API_KEY",
    ),
    with_key("xai", "xAI", "https://api.x.ai/v1", "XAI_API_KEY"),
    with_key(
        "deepseek",
        "DeepSeek",
        "https://api.deepseek.com",
        "DEEPSEEK_API_KEY",
    ),
    with_key(
        "mistral",
        "Mistral",
        "https://api.mistral.ai/v1",
        "MISTRAL_API_KEY",
    ),
    with_key(
        "groq",
        "Groq",
        "https://api.groq.com/openai/v1",
        "GROQ_API_KEY",
    ),
    with_key(
        "cerebras",
        "Cerebras",
        "https://api.cerebras.ai/v1",
        "CEREBRAS_API_KEY",
    ),
    with_key(
        "together",
        "Together AI",
        "https://api.together.ai/v1",
        "TOGETHER_API_KEY",
    ),
    with_key(
        "fireworks",
        "Fireworks AI",
        "https://api.fireworks.ai/inference/v1",
        "FIREWORKS_API_KEY",
    ),
    with_key(
        "nvidia",
        "NVIDIA",
        "https://integrate.api.nvidia.com/v1",
        "NVIDIA_API_KEY",
    ),
    with_key(
        "huggingface",
        "Hugging Face",
        "https://router.huggingface.co/v1",
        "HF_TOKEN",
    ),
    with_key(
        "baseten",
        "Baseten",
        "https://inference.baseten.co/v1",
        "BASETEN_API_KEY",
    ),
    with_key(
        "vercel",
        "Vercel AI Gateway",
        "https://ai-gateway.vercel.sh/v1",
        "AI_GATEWAY_API_KEY",
    ),
    with_key(
        ANONROUTER,
        "AnonRouter",
        "https://api.anonrouter.ai/v1",
        "ANONROUTER_API_KEY",
    ),
    with_key(
        "moonshotai",
        "Moonshot AI",
        "https://api.moonshot.ai/v1",
        "MOONSHOT_API_KEY",
    ),
    with_key(
        "moonshotai-cn",
        "Moonshot AI (China)",
        "https://api.moonshot.cn/v1",
        "MOONSHOT_CN_API_KEY",
    ),
    with_key(
        "kimi-coding",
        "Kimi Code",
        "https://api.kimi.com/coding/v1",
        "KIMI_API_KEY",
    ),
    with_key(
        "zai",
        "Z.ai coding plan",
        "https://api.z.ai/api/coding/paas/v4",
        "ZAI_API_KEY",
    ),
    with_key(
        "zai-cn",
        "Z.ai coding plan (China)",
        "https://open.bigmodel.cn/api/coding/paas/v4",
        "ZAI_CODING_CN_API_KEY",
    ),
    with_key(
        "minimax",
        "MiniMax",
        "https://api.minimax.io/v1",
        "MINIMAX_API_KEY",
    ),
    with_key(
        "qwen",
        "Qwen token plan",
        "https://token-plan.maas.qwencloudapi.com/compatible-mode/v1",
        "QWEN_TOKEN_PLAN_API_KEY",
    ),
    with_key(
        "xiaomi",
        "Xiaomi MiMo",
        "https://api.xiaomimimo.com/v1",
        "XIAOMI_API_KEY",
    ),
    Provider {
        api: Api::Responses,
        ..with_key("meta", "Meta", "https://api.meta.ai/v1", "META_API_KEY")
    },
];

/// A chat completions provider that takes a pasted API key.
const fn with_key(
    id: &'static str,
    name: &'static str,
    base_url: &'static str,
    key_env: &'static str,
) -> Provider {
    Provider {
        id,
        name,
        base_url,
        key_env,
        api: Api::ChatCompletions,
        sign_in: SignIn::ApiKey,
    }
}

#[must_use]
pub fn find(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|provider| provider.id == id)
}

/// A scoped model's provider id and model id. Models of other providers
/// are written `provider:model`, such as `openai:gpt-6-luna`; a bare id is
/// `OpenRouter`'s. `OpenRouter` ids such as `qwen/qwen4:free` have a `/`
/// before any `:`, so they never read as a provider prefix.
#[must_use]
pub fn scoped_model(entry: &str) -> (&str, &str) {
    if let Some((prefix, model)) = entry.split_once(':')
        && !prefix.contains('/')
        && let Some(provider) = find(prefix)
    {
        return (provider.id, model);
    }
    (OPENROUTER, entry)
}

/// The scoped-model entry for `model` at `provider_id`; see [`scoped_model`].
#[must_use]
pub fn scoped_entry(provider_id: &str, model: &str) -> String {
    if provider_id == OPENROUTER {
        return model.to_string();
    }
    format!("{provider_id}:{model}")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn ids_and_key_variables_are_unique() {
        let ids: BTreeSet<_> = PROVIDERS.iter().map(|provider| provider.id).collect();
        let keys: BTreeSet<_> = PROVIDERS.iter().map(|provider| provider.key_env).collect();
        assert_eq!(ids.len(), PROVIDERS.len());
        assert_eq!(keys.len(), PROVIDERS.len());
    }

    #[test]
    fn scoped_models_name_their_provider_unless_they_are_openrouters() {
        assert_eq!(scoped_model("openai:gpt-6-luna"), (OPENAI, "gpt-6-luna"));
        assert_eq!(
            scoped_model("qwen/qwen4:free"),
            (OPENROUTER, "qwen/qwen4:free")
        );
        assert_eq!(
            scoped_model("openai/gpt-6-luna"),
            (OPENROUTER, "openai/gpt-6-luna")
        );
        assert_eq!(scoped_entry(OPENAI, "gpt-6-luna"), "openai:gpt-6-luna");
        assert_eq!(scoped_entry(OPENROUTER, "qwen/qwen4"), "qwen/qwen4");
    }

    #[test]
    fn openrouter_openai_and_claude_sign_in_in_the_browser() {
        let browser: Vec<_> = PROVIDERS
            .iter()
            .filter(|provider| provider.sign_in == SignIn::Browser)
            .map(|provider| provider.id)
            .collect();
        assert_eq!(browser, [OPENROUTER, OPENAI, CLAUDE]);
        assert_eq!(
            find(OPENAI).map(|provider| provider.api),
            Some(Api::Responses)
        );
        assert_eq!(
            find(CLAUDE).map(|provider| provider.api),
            Some(Api::Messages)
        );
    }
}
