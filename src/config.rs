//! Load and merge Pi agent model configuration.
//!
//! Sources (all under the agent dir, default `~/.pi/agent`):
//! - `models-store.json` — cached catalog of builtin provider models (the base layer)
//! - `models.json` — user config: custom providers and per-provider overrides
//! - `settings.json` — `enabledModels` filter patterns + `defaultThinkingLevel`
//!
//! Precedence for a model: a same-id entry in the provider's `models` list in
//! models.json replaces the catalog entry; otherwise the catalog entry is
//! patched field-by-field by `modelOverrides[id]` from models.json.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Canonical Pi thinking levels, in display order.
pub const CANONICAL_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Cost {
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    /// `None` = not specified (serde default), so overrides can explicitly
    /// set `false` — a bare `bool` cannot distinguish absent from false.
    #[serde(default)]
    pub reasoning: Option<bool>,
    #[serde(default)]
    pub thinking_level_map: Option<BTreeMap<String, Option<String>>>,
    #[serde(default)]
    pub cost: Option<Cost>,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub max_tokens: Option<u64>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
enum ModelSpec {
    Full(ModelEntry),
    Id(String),
}

impl ModelSpec {
    fn into_entry(self) -> ModelEntry {
        match self {
            ModelSpec::Full(entry) => entry,
            ModelSpec::Id(id) => ModelEntry {
                id,
                ..Default::default()
            },
        }
    }
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
struct UserProvider {
    #[serde(default)]
    models: Vec<ModelSpec>,
    #[serde(default)]
    model_overrides: BTreeMap<String, ModelEntry>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
struct UserFile {
    #[serde(default)]
    providers: BTreeMap<String, UserProvider>,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
struct StoreProvider {
    models: Vec<ModelEntry>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
struct SettingsFile {
    #[serde(default)]
    enabled_models: Option<Vec<String>>,
    #[serde(default)]
    default_thinking_level: Option<String>,
    #[serde(default)]
    default_model: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Catalog,
    UserFile,
}

#[derive(Clone, Debug)]
pub struct Model {
    pub entry: ModelEntry,
    pub source: Source,
}

impl Model {
    pub fn id(&self) -> &str {
        &self.entry.id
    }

    pub fn slug(&self, provider: &str) -> String {
        format!("{provider}/{}", self.entry.id)
    }

    pub fn display_name(&self) -> &str {
        self.entry.name.as_deref().unwrap_or(&self.entry.id)
    }

    pub fn is_reasoning(&self) -> bool {
        self.entry.reasoning.unwrap_or(false)
    }

    /// Thinking levels this model supports, mirroring pi-ai's
    /// getSupportedThinkingLevels exactly:
    /// - non-reasoning model: ["off"]
    /// - base levels (off..high) are supported by default; an explicit
    ///   null in thinkingLevelMap excludes them
    /// - xhigh/max are opt-in: supported only when mapped non-null
    /// - unknown non-null keys are appended after the canonical ones
    pub fn thinking_levels(&self) -> Vec<&str> {
        if !self.is_reasoning() {
            return vec!["off"];
        }
        let map = self.entry.thinking_level_map.as_ref();
        let mut levels = CANONICAL_LEVELS
            .iter()
            .filter(|level| {
                let entry = map.and_then(|m| m.get(**level));
                if **level == "xhigh" || **level == "max" {
                    entry.is_some_and(|v| v.is_some())
                } else {
                    !matches!(entry, Some(None))
                }
            })
            .copied()
            .collect::<Vec<_>>();
        if let Some(m) = map {
            let mut extras: Vec<&String> = m
                .iter()
                .filter(|(k, v)| v.is_some() && !CANONICAL_LEVELS.contains(&k.as_str()))
                .map(|(k, _)| k)
                .collect();
            extras.sort();
            levels.extend(extras.iter().map(|k| k.as_str()));
        }
        levels
    }
}

#[derive(Clone, Debug)]
pub struct Provider {
    pub name: String,
    pub models: Vec<Model>,
    /// Defined (not just overridden) in the user's models.json.
    pub user_defined: bool,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub providers: Vec<Provider>,
    pub default_thinking_level: Option<String>,
    pub default_model: Option<String>,
    pub enabled_patterns: Option<Vec<String>>,
}

pub fn default_agent_dir() -> PathBuf {
    std::env::var_os("PI_AGENT_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".pi/agent")))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> Result<T, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(err) => Err(format!("{}: {err}", path.display())),
    }
}

/// Field-level patch: `Some` fields of `patch` overwrite `base`; costs merge key-wise.
fn apply_patch(base: &mut ModelEntry, patch: &ModelEntry) {
    if !patch.id.is_empty() {
        base.id = patch.id.clone();
    }
    if patch.name.is_some() {
        base.name = patch.name.clone();
    }
    if patch.reasoning.is_some() {
        base.reasoning = patch.reasoning;
    }
    if patch.thinking_level_map.is_some() {
        base.thinking_level_map = patch.thinking_level_map.clone();
    }
    if patch.cost.is_some() {
        let mut cost = base.cost.clone().unwrap_or_default();
        let p = patch.cost.clone().unwrap();
        if p.input.is_some() {
            cost.input = p.input;
        }
        if p.output.is_some() {
            cost.output = p.output;
        }
        if p.cache_read.is_some() {
            cost.cache_read = p.cache_read;
        }
        if p.cache_write.is_some() {
            cost.cache_write = p.cache_write;
        }
        base.cost = Some(cost);
    }
    if patch.context_window.is_some() {
        base.context_window = patch.context_window;
    }
    if patch.max_tokens.is_some() {
        base.max_tokens = patch.max_tokens;
    }
}

fn is_glob(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?') || pattern.contains('[')
}

fn is_valid_thinking_level(s: &str) -> bool {
    CANONICAL_LEVELS.contains(&s)
}

/// Strip an optional `:<suffix>` at the last colon, mirroring pi's
/// model-resolver fallback (an invalid thinking suffix still matches the
/// model, with a warning we have no channel for).
fn strip_thinking_suffix(pattern: &str) -> &str {
    if let Some((head, _tail)) = pattern.rsplit_once(':') {
        return head;
    }
    pattern
}

/// Parse a settings.json `defaultModel` value into its model slug.
/// Returns `None` when the value carries an invalid `:suffix` — an unknown
/// default must not preselect anything.
pub fn parse_default_model(raw: &str) -> Option<&str> {
    match raw.rsplit_once(':') {
        Some((head, tail)) if is_valid_thinking_level(tail) => Some(head),
        Some(_) => None,
        None => Some(raw),
    }
}

/// Does `pattern` from enabledModels select provider/model?
/// Mirrors pi's resolveModelScopeFromModels: globs match the full
/// `provider/model` slug or the bare model id (case-insensitive); non-globs
/// match exactly (case-insensitive) on slug or bare id.
pub fn pattern_matches(pattern: &str, provider: &str, model_id: &str) -> bool {
    let pattern = strip_thinking_suffix(pattern);
    let slug = format!("{provider}/{model_id}");
    if is_glob(pattern) {
        match globset::GlobBuilder::new(pattern)
            .case_insensitive(true)
            .build()
        {
            Ok(glob) => {
                let matcher = glob.compile_matcher();
                matcher.is_match(&slug) || matcher.is_match(model_id)
            }
            Err(_) => pattern.eq_ignore_ascii_case(&slug) || pattern.eq_ignore_ascii_case(model_id),
        }
    } else {
        pattern.eq_ignore_ascii_case(&slug) || pattern.eq_ignore_ascii_case(model_id)
    }
}

pub fn load(agent_dir: &Path) -> Result<Config, String> {
    let store: BTreeMap<String, StoreProvider> = read_json(&agent_dir.join("models-store.json"))?;
    let user: UserFile = read_json(&agent_dir.join("models.json"))?;
    let settings: SettingsFile = read_json(&agent_dir.join("settings.json"))?;

    let mut names: Vec<&String> = store.keys().chain(user.providers.keys()).collect();
    names.sort();
    names.dedup();

    let patterns = settings.enabled_models.clone();
    let mut providers = Vec::new();
    for name in names {
        let mut models: BTreeMap<String, Model> = BTreeMap::new();
        if let Some(sp) = store.get(name) {
            for entry in &sp.models {
                if !entry.id.is_empty() {
                    models.insert(
                        entry.id.clone(),
                        Model {
                            entry: entry.clone(),
                            source: Source::Catalog,
                        },
                    );
                }
            }
        }
        let user_defined = user.providers.contains_key(name);
        if let Some(up) = user.providers.get(name) {
            for (id, patch) in &up.model_overrides {
                match models.get_mut(id) {
                    Some(existing) => {
                        apply_patch(&mut existing.entry, patch);
                        existing.source = Source::UserFile;
                    }
                    None => {
                        let mut entry = patch.clone();
                        if entry.id.is_empty() {
                            entry.id = id.clone();
                        }
                        models.insert(
                            id.clone(),
                            Model {
                                entry,
                                source: Source::UserFile,
                            },
                        );
                    }
                }
            }
            for spec in &up.models {
                let entry = spec.clone().into_entry();
                if entry.id.is_empty() {
                    continue;
                }
                models.insert(
                    entry.id.clone(),
                    Model {
                        entry,
                        source: Source::UserFile,
                    },
                );
            }
        }

        let models: Vec<Model> = models
            .into_values()
            .filter(|m| match &patterns {
                Some(p) if !p.is_empty() => {
                    p.iter().any(|pat| pattern_matches(pat, name, &m.entry.id))
                }
                _ => true,
            })
            .collect();
        if models.is_empty() {
            continue;
        }
        providers.push(Provider {
            name: name.clone(),
            models,
            user_defined,
        });
    }

    if providers.is_empty() {
        return Err(format!(
            "no models available in {} (check enabledModels in settings.json)",
            agent_dir.display()
        ));
    }

    Ok(Config {
        providers,
        default_thinking_level: settings.default_thinking_level,
        default_model: settings.default_model,
        enabled_patterns: settings.enabled_models,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in files {
            std::fs::write(dir.path().join(name), body).unwrap();
        }
        let path = dir.path().to_path_buf();
        (dir, path)
    }

    #[test]
    fn precedence_models_entry_replaces_catalog() {
        let (_t, dir) = fixture(&[
            (
                "models-store.json",
                r#"{"prov": {"models": [{"id": "m1", "name": "Catalog M1", "reasoning": true,
                    "thinkingLevelMap": {"low": null, "high": "high"}}]}}"#,
            ),
            (
                "models.json",
                r#"{"providers": {"prov": {"models": [{"id": "m1", "name": "User M1"}]}}}"#,
            ),
        ]);
        let cfg = load(&dir).unwrap();
        let m = &cfg.providers[0].models[0];
        assert_eq!(m.entry.name.as_deref(), Some("User M1"));
        assert!(!m.is_reasoning(), "full entry replaces catalog wholesale");
        // full-entry replacement dropped reasoning → non-reasoning → ["off"]
        assert_eq!(m.thinking_levels(), vec!["off"]);
    }

    #[test]
    fn precedence_override_patches_catalog() {
        let (_t, dir) = fixture(&[
            (
                "models-store.json",
                r#"{"prov": {"models": [{"id": "m1", "name": "Catalog M1", "reasoning": true,
                    "cost": {"input": 1, "output": 2},
                    "thinkingLevelMap": {"low": null, "high": "high"}}]}}"#,
            ),
            (
                "models.json",
                r#"{"providers": {"prov": {"modelOverrides": {"m1": {"cost": {"input": 9}}}}}}"#,
            ),
        ]);
        let cfg = load(&dir).unwrap();
        let m = &cfg.providers[0].models[0];
        assert_eq!(m.entry.name.as_deref(), Some("Catalog M1"));
        assert!(m.is_reasoning(), "override keeps other fields");
        let cost = m.entry.cost.as_ref().unwrap();
        assert_eq!(cost.input, Some(9.0), "override patches cost.input");
        assert_eq!(cost.output, Some(2.0), "cost.output survives merge");
        // pi semantics: base levels default-on; only explicit null excludes
        assert_eq!(
            m.thinking_levels(),
            vec!["off", "minimal", "medium", "high"]
        );
    }

    #[test]
    fn custom_provider_models_appear() {
        let (_t, dir) = fixture(&[(
            "models.json",
            r#"{"providers": {"custom": {"baseUrl": "https://x", "apiKey": "k",
                    "models": [{"id": "big-model", "reasoning": true,
                      "thinkingLevelMap": {"minimal": null, "high": "H", "max": "M"}}]}}}"#,
        )]);
        let cfg = load(&dir).unwrap();
        let p = &cfg.providers[0];
        assert_eq!(p.name, "custom");
        assert!(p.user_defined);
        let m = &p.models[0];
        assert_eq!(
            m.thinking_levels(),
            vec!["off", "low", "medium", "high", "max"],
            "minimal excluded by null; xhigh opt-in absent; base defaults on"
        );
    }

    #[test]
    fn enabled_models_filter_semantics() {
        let (_t, dir) = fixture(&[
            (
                "models-store.json",
                r#"{"anthropic": {"models": [{"id": "claude-opus-5"}, {"id": "claude-haiku-4"}]},
                    "zai": {"models": [{"id": "glm-5.2"}]}}"#,
            ),
            (
                "settings.json",
                r#"{"enabledModels": ["anthropic/CLAUDE-OPUS-5", "glm-5.2", "zai/glm-9*"]}"#,
            ),
        ]);
        let cfg = load(&dir).unwrap();
        let ids: Vec<String> = cfg
            .providers
            .iter()
            .flat_map(|p| p.models.iter().map(|m| m.slug(&p.name)))
            .collect();
        assert_eq!(
            ids,
            vec!["anthropic/claude-opus-5", "zai/glm-5.2"],
            "exact nocase slug + bare id + unmatched glob"
        );
    }

    #[test]
    fn enabled_models_empty_or_absent_shows_all() {
        let (_t, dir) = fixture(&[
            (
                "models-store.json",
                r#"{"zai": {"models": [{"id": "glm-5.2"}]}}"#,
            ),
            ("settings.json", r#"{"enabledModels": []}"#),
        ]);
        assert_eq!(load(&dir).unwrap().providers[0].models.len(), 1);

        let (_t, dir) = fixture(&[(
            "models-store.json",
            r#"{"zai": {"models": [{"id": "glm-5.2"}]}}"#,
        )]);
        assert_eq!(load(&dir).unwrap().providers[0].models.len(), 1);
    }

    #[test]
    fn thinking_suffix_stripped_in_patterns() {
        assert!(pattern_matches("zai/*:high", "zai", "glm-5.2"));
        assert!(pattern_matches("glm-5.2:max", "zai", "glm-5.2"));
        assert!(
            pattern_matches("glm-5.2:notalevel", "zai", "glm-5.2"),
            "invalid suffix falls back to the model, like pi"
        );
    }

    #[test]
    fn unknown_thinking_levels_sorted_after_canonical() {
        let m = Model {
            entry: ModelEntry {
                id: "x".into(),
                reasoning: Some(true),
                thinking_level_map: Some(BTreeMap::from([
                    ("zzz".to_string(), Some("Z".to_string())),
                    ("max".to_string(), Some("M".to_string())),
                    ("low".to_string(), Some("L".to_string())),
                ])),
                ..Default::default()
            },
            source: Source::Catalog,
        };
        assert_eq!(
            m.thinking_levels(),
            vec!["off", "minimal", "low", "medium", "high", "max", "zzz"]
        );
    }

    #[test]
    fn override_false_reasoning_applies() {
        let (_t, dir) = fixture(&[
            (
                "models-store.json",
                r#"{"prov": {"models": [{"id": "m1", "reasoning": true}]}}"#,
            ),
            (
                "models.json",
                r#"{"providers": {"prov": {"modelOverrides": {"m1": {"reasoning": false}}}}}"#,
            ),
        ]);
        let cfg = load(&dir).unwrap();
        assert!(!cfg.providers[0].models[0].is_reasoning());
    }

    #[test]
    fn parse_default_model_suffix_rules() {
        assert_eq!(parse_default_model("zai/glm-5.3:max"), Some("zai/glm-5.3"));
        assert_eq!(parse_default_model("glm-5.3"), Some("glm-5.3"));
        assert_eq!(
            parse_default_model("m1:notalevel"),
            None,
            "invalid suffix means unknown default — no preselect"
        );
    }
}
