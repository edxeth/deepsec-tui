//! The effective chat model catalog, composed the way Pi's `ModelRuntime`
//! does it offline:
//!
//! 1. the bundled baseline: the chat models in pi-ai's
//!    `dist/providers/data/<provider>.json` files;
//! 2. `models-store.json` overlays: a pi.dev catalog newer than the baseline
//!    is merged over it per (type, id); OpenRouter's personalized catalog
//!    replaces the baseline when it is not empty; Radius's stored catalog
//!    replaces it; entries for providers that are not built in are ignored;
//! 3. `models.json` per provider (`applyModelsJson`): base URL, custom model
//!    upserts, then `modelOverrides` on the existing chat models only.
//!
//! A provider whose `models.json` entry cannot be composed keeps its built-in
//! models (or disappears when it has none), with a warning, as in Pi.

use super::jsonc::{strip_bom, strip_json_comments};
use super::{Cost, LoadError, ModelEntry, Problem, Source, Warning};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const OPENROUTER: &str = "openrouter";
const RADIUS: &str = "radius";

/// A chat model while the catalog is composed.
#[derive(Clone, Debug)]
pub(super) struct CatModel {
    pub entry: ModelEntry,
    pub api: Option<String>,
    pub base_url: Option<String>,
    pub source: Source,
}

// ---------------------------------------------------------------------------
// files

pub(super) enum FileText {
    Missing,
    Text(String),
}

/// Read a file as Pi does (`readFile(path, "utf-8")`): invalid UTF-8 becomes
/// U+FFFD, a missing file is not an error.
pub(super) fn read_text(path: &Path) -> Result<FileText, LoadError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(FileText::Text(String::from_utf8_lossy(&bytes).into_owned())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(FileText::Missing),
        Err(err) => Err(LoadError::Io {
            path: path.to_path_buf(),
            message: err.to_string(),
        }),
    }
}

/// Parse JSON text into a value. serde_json's syntax errors carry a line and
/// column but never the text, so they cannot echo a credential.
pub(super) fn parse_json(path: &Path, text: &str, comments: bool) -> Result<Value, LoadError> {
    let text = strip_bom(text);
    let cleaned;
    let text = if comments {
        cleaned = strip_json_comments(text);
        cleaned.as_str()
    } else {
        text
    };
    serde_json::from_str(text).map_err(|e| LoadError::Invalid {
        path: path.to_path_buf(),
        problems: vec![Problem {
            field: "root".into(),
            message: format!("not valid JSON ({e})"),
        }],
    })
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

// ---------------------------------------------------------------------------
// baseline

/// The bundled catalog of one Pi installation.
#[derive(Debug, Default)]
pub(super) struct BaselineData {
    /// provider id -> chat models, in catalog order
    pub providers: BTreeMap<String, Vec<CatModel>>,
    /// `.manifest.json` `generatedAt`, in ms since the epoch
    pub generated_at: Option<i64>,
}

pub(super) fn read_baseline(
    dir: &Path,
    warnings: &mut Vec<Warning>,
) -> Result<BaselineData, LoadError> {
    let entries = std::fs::read_dir(dir).map_err(|e| LoadError::Io {
        path: dir.to_path_buf(),
        message: e.to_string(),
    })?;
    let mut data = BaselineData::default();
    let manifest = dir.join(".manifest.json");
    if let FileText::Text(text) = read_text(&manifest)? {
        let value = parse_json(&manifest, &text, false)?;
        data.generated_at = value
            .get("generatedAt")
            .and_then(Value::as_str)
            .and_then(parse_iso_millis);
    }
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension().is_some_and(|x| x == "json")
                && !p
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect();
    files.sort();
    for path in files {
        let provider = path.file_stem().unwrap().to_string_lossy().into_owned();
        let FileText::Text(text) = read_text(&path)? else {
            continue;
        };
        let value = parse_json(&path, &text, false)?;
        let mut models: Vec<CatModel> = Vec::new();
        if let Value::Object(groups) = &value {
            for group in groups.values() {
                let Value::Object(group) = group else {
                    continue;
                };
                for (key, model) in group {
                    // flattenChatModelCatalog keeps `type === "chat"` only
                    if model.get("type").and_then(Value::as_str) != Some("chat") {
                        continue;
                    }
                    let field = key.to_string();
                    let Some(m) = lenient_model(&path, &field, model, warnings) else {
                        continue;
                    };
                    // Object.fromEntries: a later duplicate id wins, in place
                    match models.iter_mut().find(|x| x.entry.id == m.entry.id) {
                        Some(slot) => *slot = m,
                        None => models.push(m),
                    }
                }
            }
        }
        data.providers.insert(provider, models);
    }
    Ok(data)
}

/// `Date.parse` for the ISO form the manifest uses
/// (`YYYY-MM-DDTHH:MM:SS(.fff)Z`); `None` for anything else.
pub(super) fn parse_iso_millis(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let mut rest = &s[19..];
    let mut ms = 0i64;
    if let Some(frac) = rest.strip_prefix('.') {
        let digits: String = frac.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return None;
        }
        let padded = format!("{digits:0<3}");
        ms = padded[..3].parse().ok()?;
        rest = &frac[digits.len()..];
    }
    if rest != "Z"
        || !(1..=12).contains(&mo)
        || !(1..=31).contains(&d)
        || h > 23
        || mi > 59
        || sec > 59
    {
        return None;
    }
    // days from civil (Howard Hinnant)
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + sec * 1000 + ms)
}

/// A model from the baseline or the store. Pi trusts these files, so a bad
/// field is dropped with a warning instead of failing the load; an entry
/// without a string `id` is skipped.
fn lenient_model(
    path: &Path,
    field: &str,
    v: &Value,
    warnings: &mut Vec<Warning>,
) -> Option<CatModel> {
    let warn = |warnings: &mut Vec<Warning>, f: String, message: String| {
        warnings.push(Warning {
            path: path.to_path_buf(),
            field: f,
            message,
        })
    };
    let Value::Object(o) = v else {
        warn(
            warnings,
            field.to_string(),
            format!("expected an object, found {}; entry skipped", type_name(v)),
        );
        return None;
    };
    let id = match o.get("id") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        _ => {
            warn(
                warnings,
                format!("{field}.id"),
                "missing or not a non-empty string; entry skipped".into(),
            );
            return None;
        }
    };
    let mut entry = ModelEntry {
        id,
        ..Default::default()
    };
    let mut problems = Vec::new();
    read_model_fields(o, field, &mut entry, &mut problems, false);
    for p in problems {
        warn(warnings, p.field, format!("{}; field ignored", p.message));
    }
    Some(CatModel {
        entry,
        api: o.get("api").and_then(Value::as_str).map(str::to_string),
        base_url: o.get("baseUrl").and_then(Value::as_str).map(str::to_string),
        source: Source::Catalog,
    })
}

/// Read the model fields this crate uses. Wrong types become problems; the
/// field is then left unset. `partial_cost` allows a cost without all rates.
fn read_model_fields(
    o: &Map<String, Value>,
    field: &str,
    entry: &mut ModelEntry,
    problems: &mut Vec<Problem>,
    partial_cost: bool,
) {
    let mut bad = |f: &str, message: String| {
        problems.push(Problem {
            field: format!("{field}.{f}"),
            message,
        })
    };
    if let Some(v) = o.get("name") {
        match v {
            Value::String(s) if !s.is_empty() => entry.name = Some(s.clone()),
            Value::String(_) => bad("name", "must not be empty".into()),
            _ => bad("name", format!("expected a string, found {}", type_name(v))),
        }
    }
    if let Some(v) = o.get("reasoning") {
        match v {
            Value::Bool(b) => entry.reasoning = Some(*b),
            _ => bad(
                "reasoning",
                format!("expected a boolean, found {}", type_name(v)),
            ),
        }
    }
    if let Some(v) = o.get("thinkingLevelMap") {
        match v {
            Value::Object(m) => {
                let mut map = BTreeMap::new();
                let mut ok = true;
                for (k, val) in m {
                    match val {
                        Value::String(s) => {
                            map.insert(k.clone(), Some(s.clone()));
                        }
                        Value::Null => {
                            map.insert(k.clone(), None);
                        }
                        // unknown keys are not checked by Pi's schema
                        _ if !super::CANONICAL_LEVELS.contains(&k.as_str()) => {}
                        _ => {
                            ok = false;
                            bad(
                                &format!("thinkingLevelMap.{k}"),
                                format!("expected a string or null, found {}", type_name(val)),
                            );
                        }
                    }
                }
                if ok {
                    entry.thinking_level_map = Some(map);
                }
            }
            _ => bad(
                "thinkingLevelMap",
                format!("expected an object, found {}", type_name(v)),
            ),
        }
    }
    if let Some(v) = o.get("cost") {
        match v {
            Value::Object(c) => {
                let mut cost = Cost::default();
                let mut ok = true;
                for (key, slot) in [
                    ("input", &mut cost.input),
                    ("output", &mut cost.output),
                    ("cacheRead", &mut cost.cache_read),
                    ("cacheWrite", &mut cost.cache_write),
                ] {
                    match c.get(key) {
                        Some(Value::Number(n)) => *slot = n.as_f64(),
                        Some(other) => {
                            ok = false;
                            bad(
                                &format!("cost.{key}"),
                                format!("expected a number, found {}", type_name(other)),
                            );
                        }
                        None if !partial_cost => {
                            ok = false;
                            bad(&format!("cost.{key}"), "is required".into());
                        }
                        None => {}
                    }
                }
                if ok {
                    entry.cost = Some(cost);
                }
            }
            _ => bad(
                "cost",
                format!("expected an object, found {}", type_name(v)),
            ),
        }
    }
    for (key, slot) in [
        ("contextWindow", &mut entry.context_window),
        ("maxTokens", &mut entry.max_tokens),
    ] {
        if let Some(v) = o.get(key) {
            match v.as_f64() {
                Some(n) if n > 0.0 => *slot = Some(n as u64),
                Some(_) => bad(key, "must be greater than 0".into()),
                None => bad(key, format!("expected a number, found {}", type_name(v))),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// models-store.json

/// One provider's stored catalog.
pub(super) struct StoreEntry {
    pub models: Vec<CatModel>,
    pub last_modified: Option<f64>,
}

/// Read `models-store.json`. Pi parses it with `JSON.parse` (BOM stripped, no
/// comments). A file that does not parse makes every refresh fail, so Pi then
/// shows only the baseline: here that is a warning and no overlay. A provider
/// entry without a `models` array fails only that provider's refresh.
pub(super) fn read_store(
    path: &Path,
    warnings: &mut Vec<Warning>,
) -> Result<BTreeMap<String, StoreEntry>, LoadError> {
    let mut out = BTreeMap::new();
    let text = match read_text(path)? {
        FileText::Missing => return Ok(out),
        FileText::Text(t) if t.is_empty() => return Ok(out),
        FileText::Text(t) => t,
    };
    let value = match parse_json(path, &text, false) {
        Ok(v) => v,
        Err(LoadError::Invalid { problems, .. }) => {
            for p in problems {
                warnings.push(Warning {
                    path: path.to_path_buf(),
                    field: p.field,
                    message: format!("{}; stored catalogs ignored", p.message),
                });
            }
            return Ok(out);
        }
        Err(e) => return Err(e),
    };
    let Value::Object(providers) = value else {
        warnings.push(Warning {
            path: path.to_path_buf(),
            field: "root".into(),
            message: "expected an object; stored catalogs ignored".into(),
        });
        return Ok(out);
    };
    for (provider, entry) in providers {
        let models = match entry.get("models") {
            Some(Value::Array(models)) => models,
            _ => {
                warnings.push(Warning {
                    path: path.to_path_buf(),
                    field: format!("{provider}.models"),
                    message: "missing or not an array; this provider's stored catalog is ignored"
                        .into(),
                });
                continue;
            }
        };
        let mut chat = Vec::new();
        for (i, m) in models.iter().enumerate() {
            // Pi keeps the models of known types whose `provider` is this one,
            // and shows the chat ones (a missing or null type is chat)
            let kind = match m.get("type") {
                None | Some(Value::Null) => "chat",
                Some(Value::String(s)) => s.as_str(),
                Some(_) => continue,
            };
            if kind != "chat"
                || m.get("provider").and_then(Value::as_str) != Some(provider.as_str())
            {
                continue;
            }
            if let Some(cm) = lenient_model(path, &format!("{provider}.models.{i}"), m, warnings) {
                chat.push(cm);
            }
        }
        out.insert(
            provider,
            StoreEntry {
                models: chat,
                last_modified: entry.get("lastModified").and_then(Value::as_f64),
            },
        );
    }
    Ok(out)
}

/// The built-in models of one provider after its stored catalog.
pub(super) fn apply_store(
    provider: &str,
    baseline: Vec<CatModel>,
    stored: Option<&StoreEntry>,
    generated_at: Option<i64>,
) -> Vec<CatModel> {
    let Some(stored) = stored else {
        return baseline;
    };
    match provider {
        // radiusProvider: a stored catalog replaces the shipped baseline
        RADIUS => stored.models.clone(),
        // withPersonalizedCatalog: a non-empty stored list replaces the baseline
        OPENROUTER => {
            if stored.models.is_empty() {
                baseline
            } else {
                stored.models.clone()
            }
        }
        // withRemoteCatalog: overlay only a catalog newer than the baseline
        _ => {
            let newer = match generated_at {
                None => true,
                Some(g) => stored.last_modified.is_some_and(|lm| lm > g as f64),
            };
            if !newer {
                return baseline;
            }
            let mut merged = baseline;
            for m in &stored.models {
                match merged.iter_mut().find(|x| x.entry.id == m.entry.id) {
                    Some(slot) => *slot = m.clone(),
                    None => merged.push(m.clone()),
                }
            }
            merged
        }
    }
}

// ---------------------------------------------------------------------------
// models.json

#[derive(Clone, Debug, Default)]
pub(super) struct UserProvider {
    base_url: Option<String>,
    api: Option<String>,
    oauth: bool,
    /// apiKey, headers, compat or authHeader is set
    has_auth_or_transport: bool,
    models: Vec<UserModel>,
    overrides: BTreeMap<String, ModelEntry>,
}

#[derive(Clone, Debug)]
struct UserModel {
    entry: ModelEntry,
    api: Option<String>,
    base_url: Option<String>,
}

/// Validate `models.json` against the parts of Pi's schema that decide the
/// catalog and build the provider configs. Pi rejects the whole file on any
/// schema error, so this returns every problem at once. Messages name the
/// field and the expected type, never the value.
pub(super) fn parse_models_json(
    path: &Path,
    value: &Value,
) -> Result<BTreeMap<String, UserProvider>, LoadError> {
    let mut problems = Vec::new();
    let mut out = BTreeMap::new();
    let bad = |problems: &mut Vec<Problem>, field: String, message: String| {
        problems.push(Problem { field, message })
    };
    let Value::Object(root) = value else {
        return Err(invalid(
            path,
            "root",
            format!("expected an object, found {}", type_name(value)),
        ));
    };
    if let Some(v) = root.get("$schema")
        && !v.is_string()
    {
        bad(
            &mut problems,
            "$schema".into(),
            format!("expected a string, found {}", type_name(v)),
        );
    }
    let providers = match root.get("providers") {
        Some(Value::Object(p)) => p,
        Some(v) => {
            return Err(invalid(
                path,
                "providers",
                format!("expected an object, found {}", type_name(v)),
            ));
        }
        None => return Err(invalid(path, "providers", "is required".into())),
    };
    for (id, pv) in providers {
        let pf = format!("providers.{id}");
        let Value::Object(p) = pv else {
            bad(
                &mut problems,
                pf,
                format!("expected an object, found {}", type_name(pv)),
            );
            continue;
        };
        let mut up = UserProvider::default();
        for key in ["name", "baseUrl", "apiKey", "api"] {
            match p.get(key) {
                None => {}
                Some(Value::String(s)) if !s.is_empty() => match key {
                    "baseUrl" => up.base_url = Some(s.clone()),
                    "api" => up.api = Some(s.clone()),
                    "apiKey" => up.has_auth_or_transport = true,
                    _ => {}
                },
                Some(Value::String(_)) => bad(
                    &mut problems,
                    format!("{pf}.{key}"),
                    "must not be empty".into(),
                ),
                Some(v) => bad(
                    &mut problems,
                    format!("{pf}.{key}"),
                    format!("expected a string, found {}", type_name(v)),
                ),
            }
        }
        match p.get("oauth") {
            None => {}
            Some(Value::String(s)) if s == "radius" => up.oauth = true,
            Some(_) => bad(
                &mut problems,
                format!("{pf}.oauth"),
                "expected \"radius\"".into(),
            ),
        }
        for key in ["headers", "compat"] {
            match p.get(key) {
                None => {}
                Some(Value::Object(o)) => {
                    up.has_auth_or_transport = true;
                    if key == "headers" {
                        for (h, hv) in o {
                            if !hv.is_string() {
                                bad(
                                    &mut problems,
                                    format!("{pf}.headers.{h}"),
                                    format!("expected a string, found {}", type_name(hv)),
                                );
                            }
                        }
                    }
                }
                Some(v) => bad(
                    &mut problems,
                    format!("{pf}.{key}"),
                    format!("expected an object, found {}", type_name(v)),
                ),
            }
        }
        match p.get("authHeader") {
            None => {}
            Some(Value::Bool(_)) => up.has_auth_or_transport = true,
            Some(v) => bad(
                &mut problems,
                format!("{pf}.authHeader"),
                format!("expected a boolean, found {}", type_name(v)),
            ),
        }
        match p.get("models") {
            None => {}
            Some(Value::Array(models)) => {
                for (i, mv) in models.iter().enumerate() {
                    let mf = format!("{pf}.models.{i}");
                    let Value::Object(m) = mv else {
                        bad(
                            &mut problems,
                            mf,
                            format!("expected an object, found {}", type_name(mv)),
                        );
                        continue;
                    };
                    let id = match m.get("id") {
                        Some(Value::String(s)) if !s.is_empty() => s.clone(),
                        Some(Value::String(_)) => {
                            bad(
                                &mut problems,
                                format!("{mf}.id"),
                                "must not be empty".into(),
                            );
                            continue;
                        }
                        Some(v) => {
                            bad(
                                &mut problems,
                                format!("{mf}.id"),
                                format!("expected a string, found {}", type_name(v)),
                            );
                            continue;
                        }
                        None => {
                            bad(&mut problems, format!("{mf}.id"), "is required".into());
                            continue;
                        }
                    };
                    let mut strings = BTreeMap::new();
                    for key in ["api", "baseUrl"] {
                        match m.get(key) {
                            None => {}
                            Some(Value::String(s)) if !s.is_empty() => {
                                strings.insert(key, s.clone());
                            }
                            Some(Value::String(_)) => bad(
                                &mut problems,
                                format!("{mf}.{key}"),
                                "must not be empty".into(),
                            ),
                            Some(v) => bad(
                                &mut problems,
                                format!("{mf}.{key}"),
                                format!("expected a string, found {}", type_name(v)),
                            ),
                        }
                    }
                    let mut entry = ModelEntry {
                        id,
                        ..Default::default()
                    };
                    read_model_fields(m, &mf, &mut entry, &mut problems, false);
                    up.models.push(UserModel {
                        entry,
                        api: strings.remove("api"),
                        base_url: strings.remove("baseUrl"),
                    });
                }
            }
            Some(v) => bad(
                &mut problems,
                format!("{pf}.models"),
                format!("expected an array, found {}", type_name(v)),
            ),
        }
        match p.get("modelOverrides") {
            None => {}
            Some(Value::Object(ov)) => {
                for (mid, v) in ov {
                    let of = format!("{pf}.modelOverrides.{mid}");
                    let Value::Object(o) = v else {
                        bad(
                            &mut problems,
                            of,
                            format!("expected an object, found {}", type_name(v)),
                        );
                        continue;
                    };
                    let mut entry = ModelEntry::default();
                    read_model_fields(o, &of, &mut entry, &mut problems, true);
                    up.overrides.insert(mid.clone(), entry);
                }
            }
            Some(v) => bad(
                &mut problems,
                format!("{pf}.modelOverrides"),
                format!("expected an object, found {}", type_name(v)),
            ),
        }
        out.insert(id.clone(), up);
    }
    if problems.is_empty() {
        Ok(out)
    } else {
        Err(LoadError::Invalid {
            path: path.to_path_buf(),
            problems,
        })
    }
}

fn invalid(path: &Path, field: &str, message: String) -> LoadError {
    LoadError::Invalid {
        path: path.to_path_buf(),
        problems: vec![Problem {
            field: field.into(),
            message,
        }],
    }
}

/// Pi's `applyModelOverride` for the fields this crate keeps.
fn apply_override(base: &mut ModelEntry, o: &ModelEntry) {
    if o.name.is_some() {
        base.name = o.name.clone();
    }
    if o.reasoning.is_some() {
        base.reasoning = o.reasoning;
    }
    if let Some(over) = &o.thinking_level_map {
        // merged per key: { ...model.thinkingLevelMap, ...override.thinkingLevelMap }
        let mut map = base.thinking_level_map.clone().unwrap_or_default();
        map.extend(over.iter().map(|(k, v)| (k.clone(), v.clone())));
        base.thinking_level_map = Some(map);
    }
    if let Some(p) = &o.cost {
        let mut cost = base.cost.clone().unwrap_or_default();
        cost.input = p.input.or(cost.input);
        cost.output = p.output.or(cost.output);
        cost.cache_read = p.cache_read.or(cost.cache_read);
        cost.cache_write = p.cache_write.or(cost.cache_write);
        base.cost = Some(cost);
    }
    if o.context_window.is_some() {
        base.context_window = o.context_window;
    }
    if o.max_tokens.is_some() {
        base.max_tokens = o.max_tokens;
    }
}

/// A composition error: the field it concerns and Pi's message.
pub(super) struct ComposeError {
    pub field: String,
    pub message: String,
}

/// Pi's `applyModelsJson` followed by the `modelOverrides` pass of
/// `composeModelProvider`.
pub(super) fn compose(
    id: &str,
    base: Vec<CatModel>,
    cfg: &UserProvider,
) -> Result<Vec<CatModel>, ComposeError> {
    let pf = format!("providers.{id}");
    if cfg.oauth && cfg.base_url.is_none() {
        return Err(ComposeError {
            field: format!("{pf}.baseUrl"),
            message: format!("Provider {id}: \"baseUrl\" is required when \"oauth\" is set."),
        });
    }
    if cfg.models.is_empty()
        && cfg.base_url.is_none()
        && cfg.overrides.is_empty()
        && !cfg.oauth
        && !cfg.has_auth_or_transport
    {
        return Err(ComposeError {
            field: pf,
            message: format!(
                "Provider {id}: must specify \"baseUrl\", \"headers\", \"compat\", \"modelOverrides\", or \"models\"."
            ),
        });
    }
    let mut models: Vec<CatModel> = base
        .into_iter()
        .map(|mut m| {
            if let Some(url) = &cfg.base_url {
                m.base_url = Some(url.clone());
            }
            m
        })
        .collect();
    for (i, def) in cfg.models.iter().enumerate() {
        let want_api = def.api.as_ref().or(cfg.api.as_ref());
        let defaults = models
            .iter()
            .find(|m| m.entry.id == def.entry.id)
            .or_else(|| want_api.and_then(|a| models.iter().find(|m| m.api.as_ref() == Some(a))))
            .or_else(|| {
                models
                    .iter()
                    .find(|m| m.api.as_deref() == Some("openai-completions"))
            })
            .or_else(|| models.first());
        let api = def
            .api
            .clone()
            .or_else(|| cfg.api.clone())
            .or_else(|| defaults.and_then(|d| d.api.clone()));
        let Some(api) = api else {
            return Err(ComposeError {
                field: format!("{pf}.models.{i}.api"),
                message: format!(
                    "Provider {id}, model {}: no \"api\" specified. Set at provider or model level.",
                    def.entry.id
                ),
            });
        };
        let base_url = def
            .base_url
            .clone()
            .or_else(|| cfg.base_url.clone())
            .or_else(|| defaults.and_then(|d| d.base_url.clone()));
        if base_url.is_none() {
            return Err(ComposeError {
                field: format!("{pf}.baseUrl"),
                message: format!(
                    "Provider {id}: \"baseUrl\" is required when defining custom models."
                ),
            });
        }
        // modelFromJson defaults
        let mut entry = def.entry.clone();
        entry.name.get_or_insert_with(|| entry.id.clone());
        entry.reasoning.get_or_insert(false);
        entry.cost.get_or_insert(Cost {
            input: Some(0.0),
            output: Some(0.0),
            cache_read: Some(0.0),
            cache_write: Some(0.0),
        });
        entry.context_window.get_or_insert(128_000);
        entry.max_tokens.get_or_insert(16_384);
        let model = CatModel {
            entry,
            api: Some(api),
            base_url,
            source: Source::UserFile,
        };
        match models.iter_mut().find(|m| m.entry.id == model.entry.id) {
            Some(slot) => *slot = model,
            None => models.push(model),
        }
    }
    // overrides are the topmost layer: after the upserts, existing models only
    for m in &mut models {
        if let Some(o) = cfg.overrides.get(&m.entry.id) {
            apply_override(&mut m.entry, o);
            m.source = Source::UserFile;
        }
    }
    Ok(models)
}
