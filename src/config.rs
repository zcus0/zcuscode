use serde_json::Value;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Provider {
    pub kind: String, // "anthropic" | "openai"
    pub base_url: String,
    pub api_key: String,
    /// Local servers (ollama, LM Studio) need no key.
    pub no_key: bool,
    /// Models offered in the /model picker for this provider.
    pub models: Vec<String>,
    /// User-added or user-edited: always written back to the config file.
    pub custom: bool,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub provider: String,
    pub model: String,
    pub max_tokens: u32,
    pub providers: Vec<(String, Provider)>,
    pub multi: Vec<String>,
}

pub fn home() -> PathBuf {
    std::env::var_os("ZCUSCODE_HOME")
        .or_else(|| std::env::var_os("ZEROCODE_HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let base = std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(PathBuf::from)
                .unwrap_or_default();
            base.join(".zcuscode")
        })
}

pub fn config_path() -> PathBuf {
    home().join("config.json")
}

fn p(name: &str, kind: &str, base_url: &str) -> (String, Provider) {
    (
        name.into(),
        Provider {
            kind: kind.into(),
            base_url: base_url.into(),
            api_key: String::new(),
            no_key: false,
            models: vec![],
            custom: false,
        },
    )
}

fn env_key(name: &str) -> String {
    format!(
        "ZCUSCODE_{}_API_KEY",
        name.to_uppercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect::<String>()
    )
}

impl Provider {
    pub fn custom(kind: &str, base_url: &str, api_key: &str, models: Vec<String>) -> Self {
        Provider {
            kind: kind.into(),
            base_url: base_url.into(),
            api_key: api_key.into(),
            no_key: api_key.is_empty(),
            models,
            custom: true,
        }
    }
}

pub fn load() -> Config {
    let mut cfg = Config {
        provider: "anthropic".into(),
        model: "claude-sonnet-5-5".into(),
        max_tokens: 8192,
        providers: vec![
            p("anthropic", "anthropic", "https://api.anthropic.com"),
            p("openai", "openai", "https://api.openai.com/v1"),
            p("openrouter", "openai", "https://openrouter.ai/api/v1"),
            p("deepseek", "openai", "https://api.deepseek.com/v1"),
            p("groq", "openai", "https://api.groq.com/openai/v1"),
            p("mistral", "openai", "https://api.mistral.ai/v1"),
            p("together", "openai", "https://api.together.xyz/v1"),
            p("xai", "openai", "https://api.x.ai/v1"),
            (
                "ollama".into(),
                Provider {
                    kind: "openai".into(),
                    base_url: "http://localhost:11434/v1".into(),
                    api_key: String::new(),
                    no_key: true,
                    models: vec![],
                    custom: false,
                },
            ),
        ],
        multi: vec![],
    };

    if let Ok(text) = std::fs::read_to_string(config_path()) {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            if let Some(s) = v.get("provider").and_then(|x| x.as_str()) {
                cfg.provider = s.into();
            }
            if let Some(s) = v.get("model").and_then(|x| x.as_str()) {
                cfg.model = s.into();
            }
            if let Some(n) = v.get("maxTokens").and_then(|x| x.as_u64()) {
                cfg.max_tokens = n as u32;
            }
            if let Some(arr) = v.get("multi").and_then(|x| x.as_array()) {
                cfg.multi = arr.iter().filter_map(|x| x.as_str().map(String::from)).collect();
            }
            if let Some(map) = v.get("providers").and_then(|x| x.as_object()) {
                for (name, pv) in map {
                    let entry = Provider {
                        kind: pv.get("type").and_then(|x| x.as_str()).unwrap_or("openai").into(),
                        base_url: pv.get("baseUrl").and_then(|x| x.as_str()).unwrap_or("").into(),
                        api_key: pv.get("apiKey").and_then(|x| x.as_str()).unwrap_or("").into(),
                        no_key: pv.get("noKey").and_then(|x| x.as_bool()).unwrap_or(false),
                        models: pv
                            .get("models")
                            .and_then(|x| x.as_array())
                            .map(|a| a.iter().filter_map(|m| m.as_str().map(String::from)).collect())
                            .unwrap_or_default(),
                        custom: true,
                    };
                    match cfg.providers.iter_mut().find(|(n, _)| n == name) {
                        Some(slot) => {
                            if !entry.base_url.is_empty() {
                                slot.1.base_url = entry.base_url.clone();
                            }
                            slot.1.kind = entry.kind.clone();
                            slot.1.api_key = entry.api_key.clone();
                            slot.1.no_key = slot.1.no_key || entry.no_key;
                            if !entry.models.is_empty() {
                                slot.1.models = entry.models.clone();
                            }
                            slot.1.custom = true;
                        }
                        None => cfg.providers.push((name.clone(), entry)),
                    }
                }
            }
        }
    }

    for (name, p) in cfg.providers.iter_mut() {
        let mut key = p.api_key.clone();
        if let Some(rest) = key.strip_prefix("env:") {
            key = std::env::var(rest).unwrap_or_default();
        }
        if key.is_empty() {
            key = std::env::var(env_key(name)).unwrap_or_default();
        }
        if key.is_empty() && !p.custom {
            let var = if p.kind == "anthropic" { "ANTHROPIC_API_KEY" } else { "OPENAI_API_KEY" };
            key = std::env::var(var).unwrap_or_default();
        }
        p.api_key = key;
    }

    cfg
}

/// Persist the config. Only user-touched providers are written, so the file stays
/// small and built-in endpoints keep tracking the binary.
pub fn save(cfg: &Config) -> Result<PathBuf, String> {
    let mut providers = serde_json::Map::new();
    for (name, pv) in &cfg.providers {
        if !pv.custom {
            continue;
        }
        let mut o = serde_json::Map::new();
        o.insert("type".into(), Value::String(pv.kind.clone()));
        o.insert("baseUrl".into(), Value::String(pv.base_url.clone()));
        if pv.no_key {
            o.insert("noKey".into(), Value::Bool(true));
        } else {
            o.insert("apiKey".into(), Value::String(pv.api_key.clone()));
        }
        if !pv.models.is_empty() {
            o.insert(
                "models".into(),
                Value::Array(pv.models.iter().cloned().map(Value::String).collect()),
            );
        }
        providers.insert(name.clone(), Value::Object(o));
    }

    let body = serde_json::json!({
        "provider": cfg.provider,
        "model": cfg.model,
        "maxTokens": cfg.max_tokens,
        "providers": providers,
        "multi": cfg.multi,
    });

    let dir = home();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = config_path();
    let text = serde_json::to_string_pretty(&body).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

#[derive(Clone, Debug)]
pub struct Resolved {
    pub name: String,
    pub provider: Provider,
    pub model: String,
}

/// Model names to offer for a provider: its configured list, else the active model.
pub fn model_items(cfg: &Config, provider: &str) -> Vec<String> {
    match cfg.providers.iter().find(|(n, _)| n == provider) {
        Some((_, pv)) if !pv.models.is_empty() => pv.models.clone(),
        _ => vec![cfg.model.clone()],
    }
}

pub fn resolve(model_ref: &str, cfg: &Config) -> Result<Resolved, String> {
    let (name, model) = match model_ref.split_once(':') {
        Some((n, m)) => (n.to_string(), m.to_string()),
        None => (String::new(), model_ref.to_string()),
    };
    let want = if name.is_empty() { cfg.provider.clone() } else { name };
    let provider = cfg
        .providers
        .iter()
        .find(|(n, _)| *n == want)
        .map(|(_, p)| p.clone())
        .ok_or_else(|| {
            format!(
                "Unknown provider \"{}\". Configured: {}",
                want,
                cfg.providers.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")
            )
        })?;
    Ok(Resolved {
        name: want,
        provider,
        model: if model.is_empty() { cfg.model.clone() } else { model },
    })
}
