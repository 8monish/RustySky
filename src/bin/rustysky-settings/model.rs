//! What the window edits: which provider serves the model and the voice.
use std::{io, path::Path};

use rustysky::{
    config::{
        AppConfig, CredentialsStore, EnvFileStore, ModelEdit, ProviderConfig, RoleRoute,
        SecretSource, SecretValue, effective_model_id,
        persist::{PreferencesPatch, save_model_edit, save_preferences},
    },
    models::{Catalog, ModelError},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Brain,
    Voice,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Self::Brain => "brain",
            Self::Voice => "speech",
        }
    }

    pub fn route(self, app: &AppConfig) -> &RoleRoute {
        match self {
            Self::Brain => &app.routing.brain,
            Self::Voice => &app.routing.speech,
        }
    }
}

struct Preset {
    name: &'static str,
    label: &'static str,
    kind: &'static str,
    endpoint: Option<&'static str>,
    key_env: Option<&'static str>,
    model: Option<&'static str>,
}

const fn preset(name: &'static str, label: &'static str, kind: &'static str) -> Preset {
    Preset {
        name,
        label,
        kind,
        endpoint: None,
        key_env: None,
        model: None,
    }
}

const fn compatible(
    name: &'static str,
    label: &'static str,
    endpoint: &'static str,
    key_env: Option<&'static str>,
) -> Preset {
    Preset {
        endpoint: Some(endpoint),
        key_env,
        ..preset(name, label, "openai-compat")
    }
}

const BRAINS: [Preset; 15] = [
    preset("ollama", "Ollama (this computer)", "ollama"),
    compatible(
        "lmstudio",
        "LM Studio (this computer)",
        "http://127.0.0.1:1234/v1",
        None,
    ),
    compatible(
        "llamacpp",
        "llama.cpp server (this computer)",
        "http://127.0.0.1:8080/v1",
        None,
    ),
    compatible("vllm", "vLLM", "http://127.0.0.1:8000/v1", None),
    preset("openai", "OpenAI", "openai-responses"),
    preset("anthropic", "Anthropic", "anthropic"),
    preset("gemini", "Google Gemini", "gemini-http"),
    preset(
        "gemini_live",
        "Google Gemini Live (with voice)",
        "gemini-live",
    ),
    preset("deepseek", "DeepSeek", "deepseek-chat"),
    preset("cerebras", "Cerebras", "cerebras"),
    compatible(
        "openrouter",
        "OpenRouter",
        "https://openrouter.ai/api/v1",
        Some("OPENROUTER_API_KEY"),
    ),
    compatible(
        "groq",
        "Groq",
        "https://api.groq.com/openai/v1",
        Some("GROQ_API_KEY"),
    ),
    compatible(
        "mistral",
        "Mistral",
        "https://api.mistral.ai/v1",
        Some("MISTRAL_API_KEY"),
    ),
    compatible("xai", "xAI", "https://api.x.ai/v1", Some("XAI_API_KEY")),
    preset("custom", "Other OpenAI-compatible server", "openai-compat"),
];

const VOICES: [Preset; 3] = [
    Preset {
        endpoint: Some("http://127.0.0.1:8080/v1"),
        model: Some("whisper-1"),
        ..preset(
            "whisper_local",
            "Whisper server (this computer)",
            "openai-transcribe",
        )
    },
    Preset {
        model: Some("gpt-4o-mini-transcribe"),
        ..preset("openai_voice", "OpenAI", "openai-transcribe")
    },
    Preset {
        endpoint: Some("https://api.groq.com/openai/v1"),
        key_env: Some("GROQ_API_KEY"),
        model: Some("whisper-large-v3-turbo"),
        ..preset("groq_voice", "Groq", "openai-transcribe")
    },
];

/// One entry of the provider menu. `None` turns the role off.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub label: String,
    pub provider: Option<(String, ProviderConfig)>,
}

/// Presets first, then providers the user configured elsewhere. A saved
/// provider replaces the preset of the same name.
pub fn choices(app: &AppConfig, role: Role) -> Vec<Choice> {
    let presets: &[Preset] = match role {
        Role::Brain => &BRAINS,
        Role::Voice => &VOICES,
    };
    let off = Choice {
        label: match role {
            Role::Brain => "Not set".into(),
            Role::Voice => "Off".into(),
        },
        provider: None,
    };
    let mut list = vec![off];
    list.extend(presets.iter().map(|p| {
        let saved = app.providers.get(p.name).cloned();
        let provider = saved.unwrap_or_else(|| ProviderConfig {
            kind: p.kind.into(),
            endpoint: p.endpoint.map(Into::into),
            api_key_env: p.key_env.map(Into::into),
            model: p.model.map(Into::into),
            ..Default::default()
        });
        Choice {
            label: p.label.into(),
            provider: Some((p.name.into(), provider)),
        }
    }));
    list.extend(
        app.providers
            .iter()
            .filter(|(name, provider)| {
                presets.iter().all(|p| p.name != name.as_str())
                    && provider.supports_role(role.name())
                    // A transcription service named above belongs to voice only.
                    && VOICES.iter().chain(&BRAINS).all(|p| p.name != name.as_str())
            })
            .map(|(name, provider)| Choice {
                label: format!("{name} ({})", provider.kind),
                provider: Some((name.clone(), provider.clone())),
            }),
    );
    list
}

pub fn selected(app: &AppConfig, role: Role, choices: &[Choice]) -> usize {
    let current = role.route(app).provider();
    choices
        .iter()
        .position(|c| c.provider.as_ref().is_some_and(|(name, _)| name == current))
        .unwrap_or(0)
}

/// These models hear the microphone themselves.
pub fn hears(provider: &ProviderConfig) -> bool {
    matches!(
        provider.profile().adapter.as_str(),
        "gemini-live" | "openai-realtime" | "qwen-omni-realtime"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Automatic,
    Fastest,
    Thorough,
}

impl Speed {
    pub const ALL: [Self; 3] = [Self::Fastest, Self::Automatic, Self::Thorough];

    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::Fastest => "Fastest",
            Self::Thorough => "Thorough",
        }
    }

    /// How a provider spells the setting, or None when it has no such control.
    fn fields(self, provider: &ProviderConfig) -> Option<(Option<bool>, Option<&'static str>)> {
        Some(match (provider.profile().adapter.as_str(), self) {
            (_, Self::Automatic) => (None, None),
            ("ollama" | "deepseek-chat", Self::Fastest) => (Some(false), None),
            ("ollama" | "deepseek-chat", Self::Thorough) => (Some(true), None),
            ("openai-responses" | "openai-compat", Self::Fastest) => (None, Some("low")),
            ("openai-responses" | "openai-compat", Self::Thorough) => (None, Some("high")),
            _ => return None,
        })
    }

    pub fn adjustable(provider: &ProviderConfig) -> bool {
        Self::Fastest.fields(provider).is_some()
    }

    /// None when the file holds a finer setting than this menu offers.
    pub fn of(provider: &ProviderConfig) -> Option<Self> {
        let now = (provider.thinking, provider.reasoning_effort.as_deref());
        Self::ALL
            .into_iter()
            .find(|speed| speed.fields(provider) == Some(now))
    }

    pub fn apply(self, provider: &mut ProviderConfig) {
        if let Some((thinking, effort)) = self.fields(provider) {
            provider.thinking = thinking;
            provider.reasoning_effort = effort.map(Into::into);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyStatus {
    NotNeeded,
    Saved,
    Environment,
    Missing,
    Unreadable,
}

pub fn key_status(store: &EnvFileStore, provider: &ProviderConfig) -> KeyStatus {
    match store.resolve(provider) {
        Ok((_, SecretSource::Keyless)) => KeyStatus::NotNeeded,
        Ok((_, SecretSource::CredentialsFile)) => KeyStatus::Saved,
        Ok((_, SecretSource::EnvVar)) => KeyStatus::Environment,
        Err(ModelError::MissingEnv { .. }) => KeyStatus::Missing,
        Err(_) => KeyStatus::Unreadable,
    }
}

/// Write the key first: a provider must never be active without it.
pub fn save(
    path: &Path,
    store: &EnvFileStore,
    role: Role,
    choice: Option<(String, ProviderConfig)>,
    key: &str,
) -> Result<AppConfig, String> {
    let app = load(path)?;
    let text = |e: io::Error| e.to_string();
    let Some((name, mut provider)) = choice else {
        return save_model_edit(path, bind(role, "disabled".into())).map_err(text);
    };
    let model = provider.model.take().map(|m| m.trim().to_owned());
    provider.model = model.filter(|m| !m.is_empty());
    provider.endpoint = provider
        .endpoint
        .map(|e| e.trim().trim_end_matches('/').to_owned())
        .filter(|e| !e.is_empty());
    if name == "custom" && provider.endpoint.is_none() {
        return Err("Enter the address of the server".into());
    }
    if key.trim().is_empty()
        && let Some(original) = choices(&app, role)
            .into_iter()
            .filter_map(|c| c.provider)
            .find(|(id, _)| id == &name)
        && changed_address(&provider, &original.1)
        && key_status(store, &original.1) != KeyStatus::NotNeeded
    {
        return Err("Enter a new key for the changed address".into());
    }
    if provider.model.is_none() && Catalog::builtin().effective_model(&provider).is_none() {
        return Err("Choose a model first".into());
    }
    if !key.trim().is_empty() {
        let reference = provider
            .credential_name
            .clone()
            .or_else(|| provider.profile().credential_env().map(Into::into))
            .unwrap_or_else(|| format!("{name}_key"));
        // Keep the reference explicit unless the engine already implies it.
        if provider.credential_name.is_none() && provider.profile().credential_env().is_none() {
            provider.credential_name = Some(reference.clone());
        }
        store
            .store(&reference, &SecretValue::new(key.trim()))
            .map_err(|e| e.to_string())?;
    }
    // A role can override the model of a provider that other roles share.
    let route = match role.route(&app) {
        RoleRoute::WithModel { provider: old, .. } if *old == name => {
            let model = provider.model.clone().unwrap_or_default();
            provider.model = app.providers.get(&name).and_then(|p| p.model.clone());
            RoleRoute::WithModel {
                provider: name.clone(),
                model,
            }
        }
        _ => RoleRoute::Named(name.clone()),
    };
    let live = role == Role::Brain && hears(&provider);
    let edit = if app.providers.contains_key(&name) {
        ModelEdit::Edit {
            original: name.clone(),
            name,
            provider,
        }
    } else {
        ModelEdit::Add { name, provider }
    };
    save_model_edit(path, edit).map_err(text)?;
    let mut saved = save_model_edit(path, bind(role, route)).map_err(text)?;
    if role == Role::Brain {
        // A model that hears needs the raw microphone, and no other can use it.
        let passthrough = saved.routing.speech.provider() == "passthrough";
        if live != passthrough && (live || passthrough) {
            let speech = if live { "passthrough" } else { "disabled" };
            saved = save_model_edit(path, bind(Role::Voice, speech.into())).map_err(text)?;
        }
    }
    Ok(saved)
}

pub fn changed_address(provider: &ProviderConfig, original: &ProviderConfig) -> bool {
    fn address(p: &ProviderConfig) -> Option<&str> {
        p.endpoint
            .as_deref()
            .map(|s| s.trim().trim_end_matches('/'))
            .filter(|s| !s.is_empty())
    }
    address(provider) != address(original)
}

/// Pin the selected model without changing the active provider. A new key
/// always gets a separate reference, including its environment override.
pub fn save_fallback(
    path: &Path,
    store: &EnvFileStore,
    mut name: String,
    mut provider: ProviderConfig,
    key: &str,
) -> Result<AppConfig, String> {
    let mut app = load(path)?;
    let key = key.trim();
    let model = effective_model_id(&provider)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Choose a model first")?
        .to_owned();
    provider.model = Some(model.clone());
    provider.endpoint = provider
        .endpoint
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty());
    if name == "custom" && provider.endpoint.is_none() {
        return Err("Enter the address of the server".into());
    }
    let text = |e: ModelError| e.to_string();
    let mut new_key = None;
    if !key.is_empty() {
        let names = store.names().map_err(text)?;
        for i in 1.. {
            let candidate = if i == 1 {
                name.clone()
            } else {
                format!("{name}-{i}")
            };
            let reference = format!("RUSTYSKY_FALLBACK_{i}_KEY");
            if !app.providers.contains_key(&candidate)
                && !names.contains(&reference)
                && std::env::var_os(&reference).is_none()
                && !app.providers.values().any(|p| {
                    p.credential_name.as_ref() == Some(&reference)
                        || p.api_key_env.as_ref() == Some(&reference)
                })
            {
                name = candidate;
                provider.credential_name = Some(reference.clone());
                provider.api_key_env = Some(reference.clone());
                new_key = Some(reference);
                break;
            }
        }
    } else {
        let original = choices(&app, Role::Brain)
            .into_iter()
            .filter_map(|c| c.provider)
            .find(|(id, _)| id == &name)
            .ok_or("Choose a provider first")?
            .1;
        if changed_address(&provider, &original)
            && key_status(store, &original) != KeyStatus::NotNeeded
        {
            return Err("Enter a new key for the changed address".into());
        }
        if app.providers.contains_key(&name) && changed_address(&provider, &original) {
            return Err("Add the new address as a separate provider".into());
        }
        store
            .resolve(&provider)
            .map_err(|_| "Enter a valid key for this provider")?;
    }
    let add = !app.providers.contains_key(&name);
    if add {
        app.providers.insert(name.clone(), provider.clone());
    }
    for route in std::iter::once(&app.routing.brain).chain(&app.control.freefall_fallbacks) {
        if route.provider() == name
            && app
                .active_provider("brain", route)
                .map_err(text)?
                .is_some_and(|p| effective_model_id(&p) == Some(model.as_str()))
        {
            return Err("This model is already in the list or active".into());
        }
    }
    app.control.freefall_fallbacks.push(RoleRoute::WithModel {
        provider: name.clone(),
        model,
    });
    app.validate().map_err(text)?;
    if let Some(reference) = new_key {
        store
            .store(&reference, &SecretValue::new(key))
            .map_err(text)?;
    }
    if add {
        save_model_edit(path, ModelEdit::Add { name, provider }).map_err(|e| e.to_string())?;
    }
    save_preferences(
        path,
        &PreferencesPatch {
            freefall_fallbacks: Some(app.control.freefall_fallbacks),
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())
}

fn bind(role: Role, route: RoleRoute) -> ModelEdit {
    ModelEdit::Bind {
        role: role.name().into(),
        route,
    }
}

pub fn load(path: &Path) -> Result<AppConfig, String> {
    if path.exists() {
        AppConfig::from_file(path).map_err(|e| e.to_string())
    } else {
        Ok(AppConfig::default())
    }
}

/// Where a provider lists its models, and which header carries the key.
#[derive(Debug, PartialEq, Eq)]
pub struct Listing {
    pub url: String,
    pub header: &'static str,
}

pub fn listing(provider: &ProviderConfig) -> Result<Listing, String> {
    let profile = provider.profile();
    let base = profile.endpoint_url().map_err(|e| e.to_string())?;
    let base = base.trim_end_matches('/');
    Ok(match profile.adapter.as_str() {
        "ollama" => {
            let root = base.strip_suffix("/api/chat").unwrap_or(base);
            let root = root.strip_suffix("/api").unwrap_or(root);
            Listing {
                url: format!("{root}/api/tags"),
                header: "authorization",
            }
        }
        "anthropic" => Listing {
            url: format!("{base}/models?limit=100"),
            header: "x-api-key",
        },
        "gemini-live" | "gemini-http" => {
            let base = base.replacen("wss://", "https://", 1);
            let version = if base.ends_with("/v1beta") || base.ends_with("/v1") {
                ""
            } else {
                "/v1beta"
            };
            Listing {
                url: format!("{base}{version}/models?pageSize=200"),
                header: "x-goog-api-key",
            }
        }
        _ if base.starts_with("ws") => {
            return Err("This service does not list its models. Type the model name.".into());
        }
        _ => Listing {
            url: format!("{base}/models"),
            header: "authorization",
        },
    })
}

/// Model names from any of the supported list formats.
pub fn model_names(provider: &ProviderConfig, body: &serde_json::Value) -> Vec<String> {
    let live = provider.profile().adapter == "gemini-live";
    let entries = body["data"]
        .as_array()
        .or_else(|| body["models"].as_array());
    let mut names: Vec<String> = entries
        .into_iter()
        .flatten()
        .filter(|entry| {
            // Gemini lists what each model can do. Others do not say.
            entry["supportedGenerationMethods"]
                .as_array()
                .is_none_or(|methods| {
                    let wanted = if live {
                        "bidiGenerateContent"
                    } else {
                        "generateContent"
                    };
                    methods.iter().any(|m| m == wanted)
                })
        })
        .filter_map(|entry| entry["id"].as_str().or_else(|| entry["name"].as_str()))
        .map(|name| name.strip_prefix("models/").unwrap_or(name).to_owned())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// The `[mcp]` entry another application holds for this one.
pub fn host_connected(config: &str) -> bool {
    config.contains("\"rustysky\"") || config.contains("mcp_servers.rustysky")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pick(app: &AppConfig, role: Role, name: &str) -> (String, ProviderConfig) {
        choices(app, role)
            .into_iter()
            .filter_map(|c| c.provider)
            .find(|(n, _)| n == name)
            .unwrap()
    }

    fn files() -> (tempfile::TempDir, std::path::PathBuf, EnvFileStore) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rustysky.toml");
        let store = EnvFileStore::new(dir.path().join("env"));
        (dir, path, store)
    }

    #[test]
    fn every_preset_is_accepted_by_the_engine_and_lists_models() {
        let app = AppConfig::default();
        for role in [Role::Brain, Role::Voice] {
            for (name, provider) in choices(&app, role).into_iter().filter_map(|c| c.provider) {
                assert!(provider.supports_role(role.name()), "{name}");
                let url = listing(&provider).unwrap().url;
                assert!(
                    url.contains("/models") || url.ends_with("/api/tags"),
                    "{url}"
                );
            }
        }
    }

    #[test]
    fn saving_binds_the_role_and_keeps_the_key_out_of_the_file() {
        let (_dir, path, store) = files();
        let (name, mut provider) = pick(&AppConfig::default(), Role::Brain, "openrouter");
        provider.model = Some(" vendor/model ".into());
        // Assembled so the source holds nothing that looks like a credential.
        let key = ["not", "a", "real", "key"].join("-");
        let app = save(&path, &store, Role::Brain, Some((name, provider)), &key).unwrap();
        assert_eq!(app.routing.brain.provider(), "openrouter");
        let saved = &app.providers["openrouter"];
        assert_eq!(saved.model.as_deref(), Some("vendor/model"));
        assert_eq!(key_status(&store, saved), KeyStatus::Saved);
        assert!(!std::fs::read_to_string(&path).unwrap().contains(&key));
        assert_eq!(selected(&app, Role::Brain, &choices(&app, Role::Brain)), 11);

        let app = save(&path, &store, Role::Brain, None, "").unwrap();
        assert_eq!(app.routing.brain.provider(), "disabled");
        assert!(app.providers.contains_key("openrouter"));
    }

    #[test]
    fn fallbacks_pin_their_model_and_keep_each_key_separate() {
        let (_dir, path, store) = files();
        let (name, mut primary) = pick(&AppConfig::default(), Role::Brain, "openrouter");
        primary.model = Some("first".into());
        let app = save(
            &path,
            &store,
            Role::Brain,
            Some((name.clone(), primary)),
            "primary-test-value",
        )
        .unwrap();
        let mut backup = app.providers[&name].clone();
        backup.model = Some("second".into());
        let saved = save_fallback(&path, &store, name.clone(), backup.clone(), "").unwrap();
        assert!(save_fallback(&path, &store, name.clone(), backup.clone(), "").is_err());
        assert_eq!(saved.control.freefall_fallbacks.len(), 1);
        let saved = save_fallback(
            &path,
            &store,
            name.clone(),
            backup.clone(),
            "extra-test-value",
        )
        .unwrap();
        assert_eq!(saved.routing.brain.provider(), name);
        assert_eq!(saved.providers[&name].model.as_deref(), Some("first"));
        let fallbacks = &saved.control.freefall_fallbacks;
        assert_eq!(fallbacks.len(), 2);
        assert_eq!(fallbacks[0].provider(), name);
        assert_ne!(fallbacks[1].provider(), name);
        let key_for = |route| {
            store
                .resolve(&saved.active_provider("brain", route).unwrap().unwrap())
                .unwrap()
                .0
                .unwrap()
                .expose()
                .to_owned()
        };
        assert_eq!(key_for(&fallbacks[0]), "primary-test-value");
        assert_eq!(key_for(&fallbacks[1]), "extra-test-value");
        let source = std::fs::read_to_string(&path).unwrap();
        assert!(!source.contains("test-value"));
        backup.endpoint = Some("https://other.example".into());
        assert!(save_fallback(&path, &store, name, backup, "").is_err());
        let result = save_preferences(
            &path,
            &PreferencesPatch {
                freefall_fallbacks: Some(vec![]),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(result.control.freefall_fallbacks.is_empty());
        assert_eq!(store.names().unwrap().len(), 2);
    }

    #[test]
    fn a_model_that_hears_takes_the_microphone_and_gives_it_back() {
        let (_dir, path, store) = files();
        let live = pick(&AppConfig::default(), Role::Brain, "gemini_live");
        let app = save(&path, &store, Role::Brain, Some(live), "").unwrap();
        assert_eq!(app.routing.speech.provider(), "passthrough");
        let (name, mut local) = pick(&app, Role::Brain, "ollama");
        local.model = Some("some-model".into());
        let app = save(&path, &store, Role::Brain, Some((name, local)), "").unwrap();
        assert_eq!(app.routing.speech.provider(), "disabled");
        assert_eq!(
            key_status(&store, &app.providers["ollama"]),
            KeyStatus::NotNeeded
        );
    }

    #[test]
    fn incomplete_forms_are_refused_before_anything_is_written() {
        let (_dir, path, store) = files();
        let app = AppConfig::default();
        for name in ["ollama", "custom"] {
            let choice = Some(pick(&app, Role::Brain, name));
            assert!(save(&path, &store, Role::Brain, choice, "").is_err());
        }
        assert!(!path.exists());
    }

    #[test]
    fn a_shared_provider_keeps_its_own_model() {
        let (_dir, path, store) = files();
        std::fs::write(
            &path,
            "version = 1\n[providers.shared]\nkind = \"deepseek-chat\"\nmodel = \"base\"\n\
             [routing]\nbrain = { provider = \"shared\", model = \"mine\" }\nverify = \"shared\"\n",
        )
        .unwrap();
        let app = load(&path).unwrap();
        let (name, mut provider) = pick(&app, Role::Brain, "shared");
        provider.model = Some("newer".into());
        let app = save(&path, &store, Role::Brain, Some((name, provider)), "").unwrap();
        assert_eq!(app.providers["shared"].model.as_deref(), Some("base"));
        assert!(matches!(&app.routing.brain,
            RoleRoute::WithModel { model, .. } if model == "newer"));
    }

    #[test]
    fn speed_round_trips_where_the_provider_has_it() {
        let app = AppConfig::default();
        for name in ["ollama", "deepseek", "openai", "openrouter"] {
            let (_, mut provider) = pick(&app, Role::Brain, name);
            assert!(Speed::adjustable(&provider));
            for speed in Speed::ALL {
                speed.apply(&mut provider);
                assert_eq!(Speed::of(&provider), Some(speed), "{name}");
            }
            provider.reasoning_effort = Some("medium".into());
            assert_eq!(Speed::of(&provider), None);
        }
        assert!(!Speed::adjustable(&pick(&app, Role::Brain, "anthropic").1));
    }

    #[test]
    fn model_lists_of_every_format_are_read() {
        let app = AppConfig::default();
        let read = |name, body| model_names(&pick(&app, Role::Brain, name).1, &body);
        assert_eq!(
            read("openai", json!({"data":[{"id":"b"},{"id":"a"},{"id":"a"}]})),
            ["a", "b"]
        );
        assert_eq!(
            read("ollama", json!({"models":[{"name":"x:latest"}]})),
            ["x:latest"]
        );
        let gemini = json!({"models":[
            {"name":"models/text","supportedGenerationMethods":["generateContent"]},
            {"name":"models/live","supportedGenerationMethods":["bidiGenerateContent"]},
        ]});
        assert_eq!(read("gemini", gemini.clone()), ["text"]);
        assert_eq!(read("gemini_live", gemini), ["live"]);
        assert!(read("openai", json!({"error":"no"})).is_empty());
    }
}
