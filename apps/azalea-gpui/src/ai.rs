//! lib/ai.ts: providers, the stored AI preferences and the on/off switch.
//! Chats and memory live in `ai_chats`.

use std::collections::{BTreeMap, BTreeSet};

use gpui::App;
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::{bridge, kv};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    OpenAi,
    Anthropic,
}

impl Dialect {
    pub fn as_str(self) -> &'static str {
        match self {
            Dialect::OpenAi => "openai",
            Dialect::Anthropic => "anthropic",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RegionKind {
    None,
    BedrockRuntime,
    BedrockMantle,
}

pub struct ModelOption {
    pub id: &'static str,
    pub label: &'static str,
}

pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub dialect: Dialect,
    pub base_url: Option<&'static str>,
    pub needs_region: bool,
    pub region_kind: RegionKind,
    pub allow_custom_url: bool,
    pub default_model: &'static str,
    pub supports_model_list: bool,
    pub models: &'static [ModelOption],
}

pub const BEDROCK_RUNTIME_REGIONS: &[&str] = &[
    "us-east-1",
    "us-east-2",
    "us-west-1",
    "us-west-2",
    "ca-central-1",
    "eu-central-1",
    "eu-west-1",
    "eu-west-2",
    "eu-west-3",
    "eu-north-1",
    "eu-south-1",
    "ap-northeast-1",
    "ap-northeast-2",
    "ap-northeast-3",
    "ap-south-1",
    "ap-southeast-1",
    "ap-southeast-2",
    "sa-east-1",
    "me-south-1",
    "af-south-1",
    "us-gov-west-1",
    "us-gov-east-1",
];

pub const BEDROCK_MANTLE_REGIONS: &[&str] = &[
    "us-east-1",
    "us-east-2",
    "us-west-2",
    "ap-northeast-1",
    "ap-south-1",
    "ap-southeast-2",
    "ap-southeast-3",
    "eu-central-1",
    "eu-west-1",
    "eu-west-2",
    "eu-south-1",
    "eu-north-1",
    "sa-east-1",
    "us-gov-west-1",
];

macro_rules! models {
    ($($id:literal => $label:literal),* $(,)?) => { &[$(ModelOption { id: $id, label: $label }),*] };
}

pub const AI_PROVIDERS: &[Provider] = &[
    Provider {
        id: "selfhost_server",
        name: "Self-hosted server",
        description:
            "Providers and models from your active self-hosted server. Keys stay on the server.",
        dialect: Dialect::OpenAi,
        base_url: None,
        needs_region: false,
        region_kind: RegionKind::None,
        allow_custom_url: false,
        default_model: "",
        supports_model_list: true,
        models: &[],
    },
    Provider {
        id: "openai",
        name: "OpenAI",
        description: "Official OpenAI API.",
        dialect: Dialect::OpenAi,
        base_url: Some("https://api.openai.com/v1"),
        needs_region: false,
        region_kind: RegionKind::None,
        allow_custom_url: false,
        default_model: "gpt-6.1-terra",
        supports_model_list: true,
        models: models![
            "gpt-6-astra" => "GPT-6 Astra",
            "gpt-6.1-sol" => "GPT-6.1 Sol",
            "gpt-6.1-terra" => "GPT-6.1 Terra",
            "gpt-6-luna" => "GPT-6 Luna",
        ],
    },
    Provider {
        id: "anthropic",
        name: "Anthropic",
        description: "Claude via Anthropic Messages API.",
        dialect: Dialect::Anthropic,
        base_url: Some("https://api.anthropic.com"),
        needs_region: false,
        region_kind: RegionKind::None,
        allow_custom_url: false,
        default_model: "claude-sonnet-5-5",
        supports_model_list: true,
        models: models![
            "claude-fable-5-2" => "Claude Fable 5.2",
            "claude-opus-5-5" => "Claude Opus 5.5",
            "claude-sonnet-5-5" => "Claude Sonnet 5.5",
            "claude-haiku-5-5" => "Claude Haiku 5.5",
        ],
    },
    Provider {
        id: "deepseek",
        name: "DeepSeek",
        description: "DeepSeek OpenAI-compatible API.",
        dialect: Dialect::OpenAi,
        base_url: Some("https://api.deepseek.com/v1"),
        needs_region: false,
        region_kind: RegionKind::None,
        allow_custom_url: false,
        default_model: "deepseek-flash",
        supports_model_list: true,
        models: models![
            "deepseek-v4-pro" => "DeepSeek V4 Pro",
            "deepseek-flash" => "DeepSeek V4.1 Flash",
        ],
    },
    Provider {
        id: "groq",
        name: "Groq",
        description: "OpenAI-compatible API on Groq.",
        dialect: Dialect::OpenAi,
        base_url: Some("https://api.groq.com/openai/v1"),
        needs_region: false,
        region_kind: RegionKind::None,
        allow_custom_url: false,
        default_model: "llama-3.3-70b-versatile",
        supports_model_list: true,
        models: models![
            "openai/gpt-oss-120b" => "GPT-OSS 120B",
            "openai/gpt-oss-20b" => "GPT-OSS 20B",
            "llama-3.3-70b-versatile" => "Llama 3.3 70B",
            "llama-3.1-8b-instant" => "Llama 3.1 8B",
        ],
    },
    Provider {
        id: "openrouter",
        name: "OpenRouter",
        description: "OpenAI-compatible gateway for many models.",
        dialect: Dialect::OpenAi,
        base_url: Some("https://openrouter.ai/api/v1"),
        needs_region: false,
        region_kind: RegionKind::None,
        allow_custom_url: false,
        default_model: "anthropic/claude-sonnet-5.5",
        supports_model_list: true,
        models: models![
            "anthropic/claude-fable-5.2" => "Claude Fable 5.2",
            "anthropic/claude-opus-5.5" => "Claude Opus 5.5",
            "anthropic/claude-sonnet-5.5" => "Claude Sonnet 5.5",
            "anthropic/claude-haiku-5.5" => "Claude Haiku 5.5",
            "openai/gpt-6-astra" => "GPT-6 Astra",
            "openai/gpt-6.1-sol" => "GPT-6.1 Sol",
            "openai/gpt-6.1-terra" => "GPT-6.1 Terra",
            "openai/gpt-6-luna" => "GPT-6 Luna",
            "deepseek/deepseek-v4-pro" => "DeepSeek V4 Pro",
            "deepseek/deepseek-v4.1-flash" => "DeepSeek V4.1 Flash",
        ],
    },
    Provider {
        id: "ollama",
        name: "Ollama",
        description: "Local OpenAI-compatible endpoint (default 11434).",
        dialect: Dialect::OpenAi,
        base_url: Some("http://127.0.0.1:11434/v1"),
        needs_region: false,
        region_kind: RegionKind::None,
        allow_custom_url: true,
        default_model: "",
        supports_model_list: true,
        models: &[],
    },
    Provider {
        id: "amazon_bedrock",
        name: "Amazon Bedrock",
        description: "Bedrock Runtime OpenAI-compatible endpoint. Paste a Bedrock API key.",
        dialect: Dialect::OpenAi,
        base_url: None,
        needs_region: true,
        region_kind: RegionKind::BedrockRuntime,
        allow_custom_url: false,
        default_model: "openai.gpt-oss-120b-1:0",
        supports_model_list: false,
        models: models![
            "openai.gpt-oss-120b-1:0" => "GPT-OSS 120B",
            "openai.gpt-oss-20b-1:0" => "GPT-OSS 20B",
        ],
    },
    Provider {
        id: "amazon_bedrock_mantle",
        name: "Amazon Bedrock Mantle",
        description:
            "Bedrock Mantle endpoint (bedrock-mantle.{region}.api.aws). Separate from Runtime.",
        dialect: Dialect::OpenAi,
        base_url: None,
        needs_region: true,
        region_kind: RegionKind::BedrockMantle,
        allow_custom_url: false,
        default_model: "openai.gpt-oss-120b",
        supports_model_list: true,
        models: models![
            "anthropic.claude-opus-5-5" => "Claude Opus 5.5",
            "anthropic.claude-sonnet-5-5" => "Claude Sonnet 5.5",
            "anthropic.claude-haiku-5-5" => "Claude Haiku 5.5",
            "openai.gpt-oss-120b" => "GPT-OSS 120B",
        ],
    },
    Provider {
        id: "custom_openai",
        name: "Custom (OpenAI-compatible)",
        description: "Any OpenAI chat-completions compatible base URL.",
        dialect: Dialect::OpenAi,
        base_url: None,
        needs_region: false,
        region_kind: RegionKind::None,
        allow_custom_url: true,
        default_model: "",
        supports_model_list: true,
        models: &[],
    },
    Provider {
        id: "custom_anthropic",
        name: "Custom (Anthropic-compatible)",
        description: "Any Anthropic Messages-compatible base URL.",
        dialect: Dialect::Anthropic,
        base_url: None,
        needs_region: false,
        region_kind: RegionKind::None,
        allow_custom_url: true,
        default_model: "",
        supports_model_list: true,
        models: &[],
    },
];

pub fn provider(id: &str) -> &'static Provider {
    AI_PROVIDERS
        .iter()
        .find(|p| p.id == id)
        .unwrap_or_else(|| AI_PROVIDERS.iter().find(|p| p.id == "openai").unwrap())
}

pub fn bedrock_runtime_base_url(region: &str) -> String {
    format!("https://bedrock-runtime.{region}.amazonaws.com/openai/v1")
}

pub fn bedrock_mantle_base_url(region: &str) -> String {
    format!("https://bedrock-mantle.{region}.api.aws/v1")
}

fn trim_trailing_slashes(s: &str) -> String {
    s.trim_end_matches('/').to_string()
}

pub fn resolve_provider_base_url(provider_id: &str, region: &str, custom_base_url: &str) -> String {
    let p = provider(provider_id);
    let region = if region.is_empty() {
        "us-east-1"
    } else {
        region
    };
    if provider_id == "amazon_bedrock" {
        return bedrock_runtime_base_url(region);
    }
    if provider_id == "amazon_bedrock_mantle" {
        return bedrock_mantle_base_url(region);
    }
    if p.allow_custom_url && !custom_base_url.trim().is_empty() {
        return trim_trailing_slashes(custom_base_url.trim());
    }
    trim_trailing_slashes(p.base_url.unwrap_or(custom_base_url))
}

const ASKED_KEY: &str = "azalea-ai-asked";
const ENABLED_KEY: &str = "azalea-ai-enabled";
const PREFS_KEY: &str = "azalea-ai-prefs";

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AiPrefs {
    pub provider_id: String,
    pub model: String,
    pub custom_base_url: String,
    pub region: String,
    /// "ask" | "agent"
    pub mode: String,
    /// "confirm" | "full"
    pub access: String,
    pub include_terminal_context: bool,
    pub web_search_enabled: bool,
    /// "mwmbl" | "duckduckgo" | "tavily" | "brave" | "searxng"
    pub web_search_provider: String,
    pub web_search_url: String,
    pub custom_models: BTreeMap<String, Vec<String>>,
    /// Kept as stored: the web keeps whatever object it finds here.
    pub provider_settings: Map<String, Value>,
}

impl AiPrefs {
    pub fn provider(&self) -> &'static Provider {
        provider(&self.provider_id)
    }
    pub fn base_url(&self) -> String {
        resolve_provider_base_url(&self.provider_id, &self.region, &self.custom_base_url)
    }
    pub fn custom_models_for(&self, provider_id: &str) -> &[String] {
        self.custom_models
            .get(provider_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

fn default_prefs() -> AiPrefs {
    AiPrefs {
        provider_id: "openai".into(),
        model: "gpt-6.1-terra".into(),
        custom_base_url: String::new(),
        region: "us-east-1".into(),
        mode: "ask".into(),
        access: "confirm".into(),
        include_terminal_context: true,
        web_search_enabled: true,
        // DuckDuckGo covers niche product docs better than Mwmbl's sparse index.
        web_search_provider: "duckduckgo".into(),
        web_search_url: String::new(),
        custom_models: BTreeMap::new(),
        provider_settings: Map::new(),
    }
}

pub fn asked() -> bool {
    kv::get(ASKED_KEY).as_deref() == Some("1")
}

pub fn set_asked() {
    kv::set(ASKED_KEY, "1");
}

/// Someone was asked about AI, or used the switch, and it is off.
pub fn was_turned_off() -> bool {
    kv::get(ENABLED_KEY).as_deref() == Some("0")
}

pub fn is_enabled() -> bool {
    kv::get(ENABLED_KEY).as_deref() == Some("1")
}

/// `setAiEnabled`: the "azalea-ai-enabled" event becomes a window refresh.
pub fn set_enabled(enabled: bool, cx: &mut App) {
    kv::set(ENABLED_KEY, if enabled { "1" } else { "0" });
    set_asked();
    bridge::dispatch("azalea-ai-enabled", &json!(enabled), cx);
    sync_voice_config(cx);
    cx.refresh_windows();
}

fn sanitize_custom_models(value: Option<&Value>) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    let Some(obj) = value.and_then(Value::as_object) else {
        return out;
    };
    for p in AI_PROVIDERS {
        if let Some(ids) = obj.get(p.id).and_then(Value::as_array) {
            let mut seen = BTreeSet::new();
            let mut list = Vec::new();
            for id in ids.iter().filter_map(Value::as_str) {
                let id = id.trim();
                if !id.is_empty() && seen.insert(id.to_string()) {
                    list.push(id.to_string());
                }
            }
            out.insert(p.id.to_string(), list);
        }
    }
    out
}

/// `getAiPrefs`.
pub fn prefs() -> AiPrefs {
    let Some(parsed) = kv::get(PREFS_KEY) else {
        return default_prefs();
    };
    // JSON.parse failures and non-objects fall back to the defaults.
    let Some(parsed) = serde_json::from_str::<Value>(&parsed).ok() else {
        return default_prefs();
    };
    let Some(parsed) = parsed.as_object() else {
        // `null` / numbers parse but then throw on property access only for null.
        return if parsed.is_null() {
            default_prefs()
        } else {
            from_object(&Map::new())
        };
    };
    from_object(parsed)
}

fn from_object(parsed: &Map<String, Value>) -> AiPrefs {
    let str_of = |k: &str| parsed.get(k).and_then(Value::as_str);
    let provider_id = match str_of("providerId") {
        Some(id) if AI_PROVIDERS.iter().any(|p| p.id == id) => id.to_string(),
        _ => "openai".to_string(),
    };
    let model = match str_of("model") {
        Some(m) => m.to_string(),
        None => provider(&provider_id).default_model.to_string(),
    };
    let web = match str_of("webSearchProvider") {
        Some(p @ ("duckduckgo" | "tavily" | "brave" | "searxng")) => p.to_string(),
        _ => "mwmbl".to_string(),
    };
    AiPrefs {
        provider_id,
        model,
        custom_base_url: str_of("customBaseUrl").unwrap_or("").to_string(),
        region: str_of("region")
            .filter(|r| !r.is_empty())
            .unwrap_or("us-east-1")
            .to_string(),
        mode: if str_of("mode") == Some("agent") {
            "agent"
        } else {
            "ask"
        }
        .into(),
        access: if str_of("access") == Some("full") {
            "full"
        } else {
            "confirm"
        }
        .into(),
        include_terminal_context: parsed.get("includeTerminalContext") != Some(&Value::Bool(false)),
        web_search_enabled: parsed.get("webSearchEnabled") != Some(&Value::Bool(false)),
        web_search_provider: web,
        web_search_url: str_of("webSearchUrl").unwrap_or("").to_string(),
        custom_models: sanitize_custom_models(parsed.get("customModels")),
        provider_settings: parsed
            .get("providerSettings")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
    }
}

/// `setAiPrefs(patch)`: a shallow merge over the current prefs. Switching the
/// provider stashes the old provider's model, URL and region and restores the
/// new one's.
pub fn set_prefs(patch: Value, cx: &mut App) {
    let current = prefs();
    let mut next = match serde_json::to_value(&current) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    let patch = patch.as_object().cloned().unwrap_or_default();
    for (k, v) in &patch {
        next.insert(k.clone(), v.clone());
    }
    if let Some(new_id) = patch
        .get("providerId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if new_id != current.provider_id {
            let mut settings = current.provider_settings.clone();
            settings.insert(
                current.provider_id.clone(),
                json!({ "model": current.model, "customBaseUrl": current.custom_base_url, "region": current.region }),
            );
            next.insert("providerSettings".into(), Value::Object(settings));
            let saved = current
                .provider_settings
                .get(new_id)
                .and_then(Value::as_object);
            let saved_str = |k: &str| {
                saved
                    .and_then(|s| s.get(k))
                    .filter(|v| !v.is_null())
                    .cloned()
            };
            next.insert(
                "model".into(),
                saved_str("model").unwrap_or_else(|| json!(provider(new_id).default_model)),
            );
            next.insert(
                "customBaseUrl".into(),
                saved_str("customBaseUrl").unwrap_or_else(|| json!("")),
            );
            next.insert(
                "region".into(),
                saved_str("region").unwrap_or_else(|| json!("us-east-1")),
            );
        }
    }
    kv::set(PREFS_KEY, Value::Object(next.clone()).to_string());
    bridge::dispatch("azalea-ai-prefs", &Value::Object(next), cx);
    sync_voice_config(cx);
    cx.refresh_windows();
}

/// `addCustomAiModels`.
pub fn add_custom_models(provider_id: &str, text: &str, cx: &mut App) {
    let prefs = prefs();
    let added: Vec<String> = text
        .split(['\n', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    if added.is_empty() {
        return;
    }
    let mut ids: Vec<String> = Vec::new();
    for id in prefs
        .custom_models_for(provider_id)
        .iter()
        .chain(added.iter())
    {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let mut custom = prefs.custom_models.clone();
    custom.insert(provider_id.to_string(), ids);
    set_prefs(json!({ "customModels": custom, "model": added[0] }), cx);
}

/// `syncVoiceAiConfig`: push the resolved prefs to the voice worker.
pub fn sync_voice_config(cx: &App) {
    let prefs = prefs();
    let p = prefs.provider();
    let config = json!({
        "enabled": is_enabled(),
        "providerId": prefs.provider_id,
        "dialect": p.dialect.as_str(),
        "baseUrl": prefs.base_url(),
        "model": prefs.model,
    });
    let core = bridge::core(cx);
    if let Ok(config) = serde_json::from_value(config) {
        let _ = azalea_core::commands::ai::ai_sync_voice_config(
            config,
            core.state::<azalea_core::commands::ai::SharedVoiceAiConfig>(),
        );
    }
}

/// `collectAiSettings`.
pub fn collect_settings() -> Value {
    json!({ "enabled": is_enabled(), "prefs": prefs() })
}

/// `applyAiSettings`.
pub fn apply_settings(settings: Option<&Value>, cx: &mut App) {
    let Some(settings) = settings.and_then(Value::as_object) else {
        return;
    };
    if let Some(enabled) = settings.get("enabled").and_then(Value::as_bool) {
        set_enabled(enabled, cx);
    }
    if let Some(p) = settings.get("prefs").filter(|p| p.is_object()) {
        set_prefs(p.clone(), cx);
    }
}
