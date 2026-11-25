//! Pi's model catalog: what the Pi coding agent offers as chat models, the
//! `enabledModels` scope and the saved default model.
//!
//! Sources, read the way Pi reads them:
//! - the bundled baseline of the installed Pi (pi-ai's
//!   `dist/providers/data/*.json`), found with [`Baseline::Discover`];
//! - `<agent dir>/models-store.json`: cached provider catalogs;
//! - `<agent dir>/models.json`: custom providers, models and `modelOverrides`
//!   (`//` comments and trailing commas allowed);
//! - `<agent dir>/settings.json`: `enabledModels`, `defaultProvider`,
//!   `defaultModel`, `defaultThinkingLevel`.
//!
//! [`load`] is a plain function, so a caller that needs no model can skip it,
//! or call it and treat [`LoadError::NotFound`] as "Pi is not set up".

mod braces;
mod catalog;
mod collation;
mod glob;
mod jsonc;
mod scope;
#[cfg(test)]
mod tests;

use catalog::{CatModel, FileText};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// Canonical Pi thinking levels, in display order.
pub const CANONICAL_LEVELS: [&str; 7] = scope::THINKING_LEVELS;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cost {
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelEntry {
    pub id: String,
    pub name: Option<String>,
    /// `None` = not specified, so an override can set `false`.
    pub reasoning: Option<bool>,
    /// Level -> provider value; `None` (JSON `null`) marks a level unsupported.
    pub thinking_level_map: Option<BTreeMap<String, Option<String>>>,
    pub cost: Option<Cost>,
    pub context_window: Option<u64>,
    pub max_tokens: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Built in (bundled baseline or stored catalog), unchanged.
    Catalog,
    /// Defined or overridden in `models.json`.
    UserFile,
}

#[derive(Clone, Debug)]
pub struct Model {
    pub entry: ModelEntry,
    pub source: Source,
}

impl Model {
    pub fn display_name(&self) -> &str {
        self.entry.name.as_deref().unwrap_or(&self.entry.id)
    }

    pub fn is_reasoning(&self) -> bool {
        self.entry.reasoning.unwrap_or(false)
    }

    /// Thinking levels this model supports, exactly as pi-ai's
    /// `getSupportedThinkingLevels`: a non-reasoning model has `["off"]`;
    /// `off`..`high` are on unless mapped to `null`; `xhigh` and `max` are on
    /// only when mapped to a value. Other keys of the map are ignored.
    pub fn thinking_levels(&self) -> Vec<&str> {
        if !self.is_reasoning() {
            return vec!["off"];
        }
        let map = self.entry.thinking_level_map.as_ref();
        CANONICAL_LEVELS
            .iter()
            .copied()
            .filter(|level| {
                let mapped = map.and_then(|m| m.get(*level));
                match mapped {
                    Some(None) => false,
                    Some(Some(_)) => true,
                    None => *level != "xhigh" && *level != "max",
                }
            })
            .collect()
    }
}

#[derive(Clone, Debug)]
pub struct Provider {
    pub name: String,
    pub models: Vec<Model>,
    /// The provider has an entry in `models.json`.
    pub user_defined: bool,
    /// Pi has the provider built in (its bundled or downloaded catalog),
    /// whatever models.json changes.
    pub builtin: bool,
}

/// A provider and model id pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelRef {
    pub provider: String,
    pub model_id: String,
}

/// A problem that did not stop the load: the file, the field (a dotted path
/// such as `providers.acme.models.0.api`) and what is wrong. Never holds a
/// value from the file.
#[derive(Clone, Debug, PartialEq)]
pub struct Warning {
    pub path: PathBuf,
    pub field: String,
    pub message: String,
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {}: {}",
            escape_text(&self.path.display().to_string()),
            escape_text(&self.field),
            escape_text(&self.message)
        )
    }
}

/// One invalid field of a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub field: String,
    pub message: String,
}

#[derive(Debug)]
pub enum LoadError {
    /// No Pi configuration at all: no Pi installation with a bundled catalog
    /// was found, and the agent dir has neither `models.json` nor
    /// `models-store.json`.
    NotFound { agent_dir: PathBuf },
    /// A file exists but is invalid. Messages name fields, never values.
    Invalid {
        path: PathBuf,
        problems: Vec<Problem>,
    },
    /// A file exists but cannot be read.
    Io { path: PathBuf, message: String },
    /// The sources are valid but offer no chat model.
    NoModels { agent_dir: PathBuf },
}

impl LoadError {
    /// True when Pi is simply not set up, as opposed to set up wrongly.
    pub fn is_not_found(&self) -> bool {
        matches!(self, LoadError::NotFound { .. })
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::NotFound { agent_dir } => write!(
                f,
                "no Pi configuration found: no Pi installation on PATH and no models.json or models-store.json in {}",
                agent_dir.display()
            ),
            LoadError::Invalid { path, problems } => {
                write!(f, "invalid {}:", path.display())?;
                for p in problems {
                    write!(f, "\n  - {}: {}", p.field, p.message)?;
                }
                Ok(())
            }
            LoadError::Io { path, message } => {
                write!(f, "cannot read {}: {message}", path.display())
            }
            LoadError::NoModels { agent_dir } => {
                write!(
                    f,
                    "no chat models available from the Pi configuration in {}",
                    agent_dir.display()
                )
            }
        }
    }
}

impl std::error::Error for LoadError {}

/// Where the bundled baseline catalog comes from.
#[derive(Clone, Debug)]
pub enum Baseline {
    /// The Pi found on `PATH` (see [`discover_baseline`]).
    Discover,
    /// A pi-ai `dist/providers/data` directory.
    Dir(PathBuf),
    /// No baseline: only `models-store.json` and `models.json`. Every
    /// provider in the store then counts as built in.
    None,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// The chat catalog, scoped by `enabledModels` when the patterns select
    /// at least one model (Pi ignores a scope that selects nothing).
    /// Providers sorted by name, models by id.
    pub providers: Vec<Provider>,
    pub default_thinking_level: Option<String>,
    /// `defaultProvider` and `defaultModel` as settings.json has them; the
    /// app reads the resolved default through `preselect`, the tests read these.
    pub default_provider: Option<String>,
    pub default_model: Option<String>,
    pub enabled_patterns: Option<Vec<String>>,
    /// Problems that did not stop the load, including `enabledModels`
    /// diagnostics and composition errors.
    pub warnings: Vec<Warning>,
    /// The bundled catalog directory that was used, if any. Not shown by the
    /// app; kept so a caller can tell which Pi copy the catalog came from.
    pub baseline_dir: Option<PathBuf>,
    preselect: Option<ModelRef>,
    /// Every (provider, id) of the chat catalog before the enabledModels
    /// scope: the catalog deepsec's Pi model registry resolves against.
    full: std::collections::BTreeSet<(String, String)>,
}

impl Config {
    /// The model to preselect: Pi's saved default (`defaultProvider` +
    /// `defaultModel`, exact ids) when it is in the shown catalog. Without
    /// `defaultProvider`, a `defaultModel` written by hand as `provider/id` or
    /// as a bare id that only one provider has is accepted too (an optional
    /// valid `:level` suffix is ignored); Pi itself never writes that form.
    /// Returns (provider index, model index) into `providers`.
    pub fn preselected(&self) -> Option<(usize, usize)> {
        let r = self.preselect.as_ref()?;
        let pi = self.providers.iter().position(|p| p.name == r.provider)?;
        let mi = self.providers[pi]
            .models
            .iter()
            .position(|m| m.entry.id == r.model_id)?;
        Some((pi, mi))
    }

    /// Whether the catalog has the model provider/id, whatever
    /// enabledModels hides: deepsec resolves models in Pi's whole
    /// registry, not in the scoped list the model step shows.
    pub fn in_full_catalog(&self, provider: &str, id: &str) -> bool {
        self.full.contains(&(provider.to_string(), id.to_string()))
    }
}

/// Pi's agent dir: `PI_CODING_AGENT_DIR` (with `~` expanded), else the older
/// `PI_AGENT_DIR` this tool used to read, else `~/.pi/agent`.
pub fn default_agent_dir() -> PathBuf {
    agent_dir_from(|k| std::env::var_os(k))
}

fn agent_dir_from(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    let home = var("HOME").map(PathBuf::from);
    if let Some(dir) = var("PI_CODING_AGENT_DIR").filter(|d| !d.is_empty()) {
        let dir = dir.to_string_lossy().into_owned();
        if let Some(home) = &home {
            if dir == "~" {
                return home.clone();
            }
            if let Some(rest) = dir.strip_prefix("~/") {
                return home.join(rest);
            }
        }
        return PathBuf::from(dir);
    }
    var("PI_AGENT_DIR")
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".pi/agent")))
        .unwrap_or_else(|| PathBuf::from("."))
}

const PI_PACKAGE: &str = "@earendil-works/pi-coding-agent";
const PI_AI_PACKAGE: &str = "@earendil-works/pi-ai";

/// The bundled catalog of the Pi copy that the npm package in `package`
/// (deepsec's package folder) loads: pi-coding-agent resolved from
/// `package`, then pi-ai resolved from pi-coding-agent, each the way Node
/// resolves a bare import (`node_modules/<name>` in the folder and in each
/// parent). Nested and hoisted installs therefore both work.
pub fn bundled_baseline(package: &Path) -> Option<PathBuf> {
    let pi = node_resolve(package, PI_PACKAGE)?;
    let ai = node_resolve(&pi, PI_AI_PACKAGE)?;
    Some(ai.join("dist/providers/data")).filter(|d| d.join(".manifest.json").is_file())
}

/// The first `<dir>/node_modules/<name>` folder for `from` and its
/// parents, skipping folders that are themselves named `node_modules`.
fn node_resolve(from: &Path, name: &str) -> Option<PathBuf> {
    from.ancestors()
        .filter(|d| d.file_name().is_none_or(|n| n != "node_modules"))
        .map(|d| d.join("node_modules").join(name))
        .find(|p| p.is_dir())
}

/// The bundled catalog of the first `pi` in an absolute entry of `path_var` (a `PATH` value):
/// follow the symlink to the pi-coding-agent package, then take pi-ai's
/// `dist/providers/data` from its `node_modules` or from next to it.
pub fn discover_baseline(path_var: &std::ffi::OsStr) -> Option<PathBuf> {
    // Only absolute entries: a relative or empty one points into whatever
    // folder deepsec-tui was started in (security audit finding 1).
    let exe = std::env::split_paths(path_var)
        .filter(|d| d.is_absolute())
        .map(|d| d.join("pi"))
        .find(|p| p.is_file())?;
    let real = std::fs::canonicalize(exe).ok()?;
    let package = real.ancestors().skip(1).find(|dir| {
        std::fs::read_to_string(dir.join("package.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(jsonc::strip_bom(&t)).ok())
            .is_some_and(|v| v.get("name").and_then(Value::as_str) == Some(PI_PACKAGE))
    })?;
    let candidates = [
        package.join("node_modules/@earendil-works/pi-ai/dist/providers/data"),
        package.parent()?.join("pi-ai/dist/providers/data"),
    ];
    candidates
        .into_iter()
        .find(|d| d.join(".manifest.json").is_file())
}

#[derive(Default)]
struct Settings {
    enabled_models: Option<Vec<String>>,
    default_provider: Option<String>,
    default_model: Option<String>,
    default_thinking_level: Option<String>,
}

/// `settings.json` as Pi reads it: `JSON.parse` after the BOM is stripped
/// (no comments), an empty file is `{}`.
fn read_settings(path: &Path) -> Result<Settings, LoadError> {
    let text = match catalog::read_text(path)? {
        FileText::Missing => return Ok(Settings::default()),
        FileText::Text(t) if t.is_empty() => return Ok(Settings::default()),
        FileText::Text(t) => t,
    };
    let value = catalog::parse_json(path, &text, false)?;
    let mut problems = Vec::new();
    let mut s = Settings::default();
    let Value::Object(o) = &value else {
        return Err(LoadError::Invalid {
            path: path.to_path_buf(),
            problems: vec![Problem {
                field: "root".into(),
                message: "expected an object".into(),
            }],
        });
    };
    let string = |key: &str, problems: &mut Vec<Problem>| match o.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(v)) => Some(v.clone()),
        Some(_) => {
            problems.push(Problem {
                field: key.into(),
                message: "expected a string".into(),
            });
            None
        }
    };
    s.default_provider = string("defaultProvider", &mut problems);
    s.default_model = string("defaultModel", &mut problems);
    s.default_thinking_level = string("defaultThinkingLevel", &mut problems);
    match o.get("enabledModels") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            let mut patterns = Vec::new();
            for (i, item) in items.iter().enumerate() {
                match item {
                    Value::String(p) => patterns.push(p.clone()),
                    _ => problems.push(Problem {
                        field: format!("enabledModels.{i}"),
                        message: "expected a string".into(),
                    }),
                }
            }
            s.enabled_models = Some(patterns);
        }
        Some(_) => problems.push(Problem {
            field: "enabledModels".into(),
            message: "expected an array".into(),
        }),
    }
    if problems.is_empty() {
        Ok(s)
    } else {
        Err(LoadError::Invalid {
            path: path.to_path_buf(),
            problems,
        })
    }
}

/// Load the effective Pi chat catalog for `agent_dir`.
///
/// Diagnostics (audit 2): every warning and error names the file and the field
/// path. Keys, ids and patterns from the files can appear in them, but only
/// through [`escape_text`]: a control or invisible formatting character is shown
/// as `\u{..}`, so a diagnostic printed to a terminal cannot carry an escape
/// sequence or reorder text.
pub fn load(agent_dir: &Path, baseline: &Baseline) -> Result<Config, LoadError> {
    match load_raw(agent_dir, baseline) {
        Ok(mut cfg) => {
            for w in &mut cfg.warnings {
                w.field = escape_text(&w.field);
                w.message = escape_text(&w.message);
            }
            Ok(cfg)
        }
        Err(LoadError::Invalid { path, problems }) => Err(LoadError::Invalid {
            path,
            problems: problems
                .into_iter()
                .map(|p| Problem {
                    field: escape_text(&p.field),
                    message: escape_text(&p.message),
                })
                .collect(),
        }),
        Err(LoadError::Io { path, message }) => Err(LoadError::Io {
            path,
            message: escape_text(&message),
        }),
        Err(e) => Err(e),
    }
}

/// Text from a Pi file made safe for a diagnostic: C0, DEL and C1 controls and
/// the invisible formatting characters (bidi controls, zero-width characters,
/// BOM, soft hyphen, tag characters) become `\u{..}`; everything else stays.
pub fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let n = c as u32;
        let hide = n < 0x20
            || (0x7F..=0x9F).contains(&n)
            || matches!(
                c,
                '\u{00AD}'
                    | '\u{061C}'
                    | '\u{180E}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FEFF}'
                    | '\u{FFF9}'..='\u{FFFB}'
                    | '\u{E0000}'..='\u{E007F}'
            );
        if hide {
            out.push_str(&format!("\\u{{{n:x}}}"));
        } else {
            out.push(c);
        }
    }
    out
}

fn load_raw(agent_dir: &Path, baseline: &Baseline) -> Result<Config, LoadError> {
    let mut warnings = Vec::new();
    let baseline_dir = match baseline {
        Baseline::Discover => {
            let found = std::env::var_os("PATH").and_then(|p| discover_baseline(&p));
            if found.is_none() {
                warnings.push(Warning {
                    path: PathBuf::from("pi"),
                    field: "PATH".into(),
                    message:
                        "no Pi installation found; built-in models come only from models-store.json"
                            .into(),
                });
            }
            found
        }
        Baseline::Dir(d) => Some(d.clone()),
        Baseline::None => None,
    };
    let base = match &baseline_dir {
        Some(dir) => Some(catalog::read_baseline(dir, &mut warnings)?),
        None => None,
    };

    let store_path = agent_dir.join("models-store.json");
    let models_path = agent_dir.join("models.json");
    let settings_path = agent_dir.join("settings.json");
    let store = catalog::read_store(&store_path, &mut warnings)?;
    let user = match catalog::read_text(&models_path)? {
        FileText::Missing => BTreeMap::new(),
        FileText::Text(text) => {
            let value = catalog::parse_json(&models_path, &text, true)?;
            catalog::parse_models_json(&models_path, &value)?
        }
    };
    let settings = read_settings(&settings_path)?;

    // built-in providers: the baseline's, or without one, the store's
    let (builtin, generated_at): (BTreeMap<String, Vec<CatModel>>, Option<i64>) = match base {
        Some(b) => (b.providers, b.generated_at),
        None => (
            store.keys().map(|k| (k.clone(), Vec::new())).collect(),
            None,
        ),
    };

    let mut names: Vec<&String> = builtin.keys().chain(user.keys()).collect();
    names.sort();
    names.dedup();
    let mut catalog: Vec<Provider> = Vec::new();
    for name in names {
        let base_models = builtin
            .get(name)
            .map(|b| catalog::apply_store(name, b.clone(), store.get(name), generated_at))
            .unwrap_or_default();
        let models = match user.get(name) {
            None => base_models,
            Some(cfg) => match catalog::compose(name, base_models.clone(), cfg) {
                Ok(m) => m,
                Err(e) => {
                    warnings.push(Warning {
                        path: models_path.clone(),
                        field: e.field,
                        message: e.message,
                    });
                    base_models
                }
            },
        };
        let mut models: Vec<Model> = models
            .into_iter()
            .map(|m| Model {
                entry: m.entry,
                source: m.source,
            })
            .collect();
        models.sort_by(|a, b| a.entry.id.cmp(&b.entry.id));
        if !models.is_empty() {
            catalog.push(Provider {
                name: name.clone(),
                models,
                user_defined: user.contains_key(name),
                builtin: builtin.contains_key(name),
            });
        }
    }

    if catalog.is_empty() {
        let nothing = baseline_dir.is_none() && !store_path.exists() && !models_path.exists();
        return Err(if nothing {
            LoadError::NotFound {
                agent_dir: agent_dir.to_path_buf(),
            }
        } else {
            LoadError::NoModels {
                agent_dir: agent_dir.to_path_buf(),
            }
        });
    }

    let full = catalog
        .iter()
        .flat_map(|p| {
            p.models
                .iter()
                .map(|m| (p.name.clone(), m.entry.id.clone()))
        })
        .collect();

    // enabledModels scope
    let flat: Vec<(usize, usize)> = catalog
        .iter()
        .enumerate()
        .flat_map(|(pi, p)| (0..p.models.len()).map(move |mi| (pi, mi)))
        .collect();
    let candidates: Vec<scope::Candidate> = flat
        .iter()
        .map(|&(pi, mi)| scope::Candidate {
            provider: &catalog[pi].name,
            id: &catalog[pi].models[mi].entry.id,
            name: catalog[pi].models[mi].entry.name.as_deref(),
        })
        .collect();
    let patterns = settings.enabled_models.clone().unwrap_or_default();
    let resolved = scope::resolve_scope(&patterns, &candidates);
    for d in &resolved.diagnostics {
        warnings.push(Warning {
            path: settings_path.clone(),
            field: "enabledModels".into(),
            message: d.message.clone(),
        });
    }
    let in_scope: Vec<(usize, usize)> = resolved.models.iter().map(|(i, _)| flat[*i]).collect();

    let preselect = preselect(&settings, &catalog, &candidates, &flat, &in_scope);

    let providers = if in_scope.is_empty() {
        catalog
    } else {
        catalog
            .into_iter()
            .enumerate()
            .filter_map(|(pi, mut p)| {
                let keep: Vec<bool> = (0..p.models.len())
                    .map(|mi| in_scope.contains(&(pi, mi)))
                    .collect();
                let mut k = keep.iter();
                p.models.retain(|_| *k.next().unwrap());
                (!p.models.is_empty()).then_some(p)
            })
            .collect()
    };

    Ok(Config {
        providers,
        default_thinking_level: settings.default_thinking_level,
        default_provider: settings.default_provider,
        default_model: settings.default_model,
        enabled_patterns: settings.enabled_models,
        warnings,
        baseline_dir,
        preselect,
        full,
    })
}

/// See [`Config::preselected`].
fn preselect(
    settings: &Settings,
    catalog: &[Provider],
    candidates: &[scope::Candidate],
    flat: &[(usize, usize)],
    in_scope: &[(usize, usize)],
) -> Option<ModelRef> {
    let visible = |pm: (usize, usize)| in_scope.is_empty() || in_scope.contains(&pm);
    let to_ref = |(pi, mi): (usize, usize)| ModelRef {
        provider: catalog[pi].name.clone(),
        model_id: catalog[pi].models[mi].entry.id.clone(),
    };
    let model = settings.default_model.as_deref()?;
    if let Some(provider) = settings.default_provider.as_deref() {
        // Pi: modelRuntime.getModel(defaultProvider, defaultModel)
        let pi = catalog.iter().position(|p| p.name == provider)?;
        let mi = catalog[pi]
            .models
            .iter()
            .position(|m| m.entry.id == model)?;
        return visible((pi, mi)).then(|| to_ref((pi, mi)));
    }
    let base = parse_default_model(model)?;
    let i = scope::find_exact_reference(base, candidates)?;
    visible(flat[i]).then(|| to_ref(flat[i]))
}

/// A hand-written `defaultModel` without `defaultProvider`: strip a valid
/// `:level` suffix; an invalid suffix means an unknown model.
fn parse_default_model(raw: &str) -> Option<&str> {
    match raw.rsplit_once(':') {
        Some((head, tail)) if scope::is_valid_thinking_level(tail) => Some(head),
        Some(_) => None,
        None => Some(raw),
    }
}
