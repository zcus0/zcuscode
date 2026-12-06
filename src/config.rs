use serde_json::Value;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Provider {
    pub kind: String, // "anthropic" | "openai"
    pub base_url: String,
    pub api_key: String,
    /// Local servers (ollama, LM Studio) need no key.
    pub no_key: bool,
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
    p_opt(name, kind, base_url, false)
}

fn p_opt(name: &str, kind: &str, base_url: &str, no_key: bool) -> (String, Provider) {
    (
        name.into(),
        Provider {
            kind: kind.into(),
            base_url: base_url.into(),
            api_key: String::new(),
            no_key,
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
            p_opt("ollama", "openai", "http://localhost:11434/v1", true),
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
                cfg.multi = arr
                    .iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect();
            }
            if let Some(map) = v.get("providers").and_then(|x| x.as_object()) {
                for (name, pv) in map {
                    let entry = Provider {
                        no_key: pv.get("noKey").and_then(|x| x.as_bool()).unwrap_or(false),
                        kind: pv
                            .get("type")
                            .and_then(|x| x.as_str())
                            .unwrap_or("openai")
                            .into(),
                        base_url: pv
                            .get("baseUrl")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .into(),
                        api_key: pv
                            .get("apiKey")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .into(),
                    };
                    match cfg.providers.iter_mut().find(|(n, _)| n == name) {
                        Some(slot) => {
                            if !entry.base_url.is_empty() {
                                slot.1.base_url = entry.base_url.clone();
                            }
                            slot.1.kind = entry.kind.clone();
                            slot.1.api_key = entry.api_key.clone();
                            slot.1.no_key = slot.1.no_key || entry.no_key;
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
        if key.is_empty() {
            let var = if p.kind == "anthropic" {
                "ANTHROPIC_API_KEY"
            } else {
                "OPENAI_API_KEY"
            };
            key = std::env::var(var).unwrap_or_default();
        }
        p.api_key = key;
    }

    cfg
}

#[derive(Clone, Debug)]
pub struct Resolved {
    pub name: String,
    pub provider: Provider,
    pub model: String,
}

pub fn resolve(model_ref: &str, cfg: &Config) -> Result<Resolved, String> {
    let (name, model) = match model_ref.split_once(':') {
        Some((n, m)) => (n.to_string(), m.to_string()),
        None => (String::new(), model_ref.to_string()),
    };
    let want = if name.is_empty() {
        cfg.provider.clone()
    } else {
        name
    };
    let provider = cfg
        .providers
        .iter()
        .find(|(n, _)| *n == want)
        .map(|(_, p)| p.clone())
        .ok_or_else(|| {
            format!(
                "Unknown provider \"{}\". Configured: {}",
                want,
                cfg.providers
                    .iter()
                    .map(|(n, _)| n.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
    Ok(Resolved {
        name: want,
        provider,
        model: if model.is_empty() {
            cfg.model.clone()
        } else {
            model
        },
    })
}
