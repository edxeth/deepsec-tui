//! Pi's model references and `enabledModels` scoping, ported from
//! `model-resolver.js` (`resolveModelReference`, `resolveModelScopeFromModels`).
//!
//! Pi resolves scope patterns against models that all count as usable, so the
//! `usable` tie-breaker of the original is always true here.

use super::collation::locale_compare_checked;
use super::glob::Glob;

pub use super::collation::locale_compare;

/// One model as the resolver sees it.
#[derive(Clone, Copy, Debug)]
pub struct Candidate<'a> {
    pub provider: &'a str,
    pub id: &'a str,
    pub name: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq)]
enum Res {
    NotFound,
    Resolved(usize),
    Ambiguous(Vec<usize>),
}

#[derive(Clone, Debug)]
struct Outcome {
    res: Res,
    thinking: Option<String>,
    warning: Option<String>,
    /// A fuzzy match was decided by a comparison the collation port is not
    /// sure of (non-ASCII; see collation.rs).
    uncertain: bool,
}

impl Outcome {
    fn not_found() -> Outcome {
        Outcome {
            res: Res::NotFound,
            thinking: None,
            warning: None,
            uncertain: false,
        }
    }
    fn of(res: Res) -> Outcome {
        Outcome {
            res,
            thinking: None,
            warning: None,
            uncertain: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Suffix {
    None,
    Lenient,
}

/// A warning about one `enabledModels` pattern, as Pi reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    /// `no-match`, `ambiguous` or `invalid-thinking-level`.
    pub code: &'static str,
    pub message: String,
    pub pattern: String,
}

/// The models a list of patterns selects, in Pi's order, with the thinking
/// level a pattern suffix (`zai/*:high`) sets.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub models: Vec<(usize, Option<String>)>,
    pub diagnostics: Vec<Diagnostic>,
}

pub const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

pub fn is_valid_thinking_level(s: &str) -> bool {
    THINKING_LEVELS.contains(&s)
}

/// Pi's `splitThinkingSuffix`: only a valid level after the last `:`.
pub fn split_thinking_suffix(text: &str) -> Option<(&str, &str)> {
    let (base, suffix) = text.rsplit_once(':')?;
    is_valid_thinking_level(suffix).then_some((base, suffix))
}

fn js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{FEFF}'
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(js_space)
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

struct Split {
    provider: String,
    model_text: String,
}

fn split_provider_prefix(text: &str, models: &[Candidate], pool: &[usize]) -> Option<Split> {
    let lower_text: Vec<char> = lower(text).chars().collect();
    let orig: Vec<char> = text.chars().collect();
    // index into the original by the position in the lowercased text; they
    // agree unless lowercasing changed the length (rare non-ASCII cases)
    let source = if orig.len() == lower_text.len() {
        &orig
    } else {
        &lower_text
    };
    let mut best: Option<Split> = None;
    for &i in pool {
        let provider = models[i].provider;
        let prefix: Vec<char> = lower(js_trim(provider)).chars().collect();
        if prefix.is_empty() {
            continue;
        }
        if let Some(b) = &best
            && b.provider.encode_utf16().count() >= provider.encode_utf16().count()
        {
            continue;
        }
        let Some(slash) = (prefix.len()..lower_text.len()).find(|&k| lower_text[k] == '/') else {
            continue;
        };
        let head: String = lower_text[..slash].iter().collect();
        if js_trim(&head).chars().ne(prefix.iter().copied()) {
            continue;
        }
        let rest: String = source[slash + 1..].iter().collect();
        let model_text = js_trim(&rest).to_string();
        if !model_text.is_empty() {
            best = Some(Split {
                provider: provider.to_string(),
                model_text,
            });
        }
    }
    best
}

fn fuzzy_matches(text: &str, models: &[Candidate], pool: &[usize]) -> Vec<usize> {
    let needle = lower(text);
    pool.iter()
        .copied()
        .filter(|&i| {
            lower(models[i].id).contains(&needle)
                || models[i].name.is_some_and(|n| lower(n).contains(&needle))
        })
        .collect()
}

/// Pi's `isAlias`: `-latest`, or no `-YYYYMMDD` date suffix.
fn is_alias(id: &str) -> bool {
    if id.ends_with("-latest") {
        return true;
    }
    let b = id.as_bytes();
    let dated = b.len() >= 9
        && b[b.len() - 9] == b'-'
        && b[b.len() - 8..].iter().all(|c| c.is_ascii_digit());
    !dated
}

/// Pi's `bestFuzzyMatch`: aliases first, then the greatest id by
/// `localeCompare`; the first in catalog order wins a tie. The flag is true
/// when a comparison the collation port is not sure of decided the result.
fn best_fuzzy_match(models: &[Candidate], matches: &[usize]) -> (Option<usize>, bool) {
    let aliases: Vec<usize> = matches
        .iter()
        .copied()
        .filter(|&i| is_alias(models[i].id))
        .collect();
    let pool = if aliases.is_empty() {
        matches.to_vec()
    } else {
        aliases
    };
    let mut best: Option<usize> = None;
    for &i in &pool {
        match best {
            None => best = Some(i),
            Some(b) => {
                if locale_compare(models[i].id, models[b].id) == std::cmp::Ordering::Greater {
                    best = Some(i);
                }
            }
        }
    }
    // Sure when every comparison of the winner with another id is exact.
    let uncertain = best.is_some_and(|b| {
        pool.iter().any(|&i| {
            models[i].id != models[b].id && !locale_compare_checked(models[i].id, models[b].id).1
        })
    });
    (best, uncertain)
}

fn select_fuzzy(models: &[Candidate], matches: &[usize]) -> Option<(Res, bool)> {
    let (best, uncertain) = best_fuzzy_match(models, matches);
    let best = best?;
    Some((select_fuzzy_res(models, matches, best), uncertain))
}

fn select_fuzzy_res(models: &[Candidate], matches: &[usize], best: usize) -> Res {
    let tied: Vec<usize> = matches
        .iter()
        .copied()
        .filter(|&i| models[i].id == models[best].id)
        .collect();
    if distinct_providers(models, &tied) == 1 {
        Res::Resolved(best)
    } else {
        Res::Ambiguous(tied)
    }
}

fn distinct_providers(models: &[Candidate], set: &[usize]) -> usize {
    let mut seen: Vec<&str> = Vec::new();
    for &i in set {
        if !seen.contains(&models[i].provider) {
            seen.push(models[i].provider);
        }
    }
    seen.len()
}

/// The flag: a fuzzy pick decided by a comparison the collation port is not
/// sure of.
fn select_reference(
    text: &str,
    models: &[Candidate],
    pool: &[usize],
    fuzzy: bool,
) -> Option<(Res, bool)> {
    let mut uncertain = false;
    let res = select_reference_res(text, models, pool, fuzzy, &mut uncertain)?;
    Some((res, uncertain))
}

fn select_reference_res(
    text: &str,
    models: &[Candidate],
    pool: &[usize],
    fuzzy: bool,
    uncertain: &mut bool,
) -> Option<Res> {
    let lower_text = lower(text);
    let raw: Vec<usize> = pool
        .iter()
        .copied()
        .filter(|&i| lower(models[i].id) == lower_text)
        .collect();
    let mut named: Option<usize> = None;
    if let Some(split) = split_provider_prefix(text, models, pool) {
        let provider_models: Vec<usize> = pool
            .iter()
            .copied()
            .filter(|&i| models[i].provider == split.provider)
            .collect();
        let lower_model_text = lower(&split.model_text);
        named = provider_models
            .iter()
            .copied()
            .find(|&i| lower(models[i].id) == lower_model_text)
            .or_else(|| {
                raw.iter()
                    .copied()
                    .find(|&i| models[i].provider == split.provider)
            })
            .or_else(|| {
                if fuzzy {
                    let (pick, unsure) = best_fuzzy_match(
                        models,
                        &fuzzy_matches(&split.model_text, models, &provider_models),
                    );
                    *uncertain = unsure;
                    pick
                } else {
                    None
                }
            });
    }
    let others: Vec<usize> = raw.iter().copied().filter(|&i| Some(i) != named).collect();
    let mut candidates: Vec<usize> = named.into_iter().collect();
    candidates.extend(&others);
    if candidates.is_empty() {
        return None;
    }
    if distinct_providers(models, &candidates) == 1 {
        return Some(Res::Resolved(candidates[0]));
    }
    if let Some(n) = named {
        return Some(Res::Resolved(n));
    }
    if others.len() == 1 {
        return Some(Res::Resolved(others[0]));
    }
    Some(Res::Ambiguous(candidates))
}

fn resolve_text(
    text: &str,
    suffix: Suffix,
    fuzzy: bool,
    models: &[Candidate],
    pool: &[usize],
) -> Outcome {
    if let Some((res, uncertain)) = select_reference(text, models, pool, fuzzy) {
        return Outcome {
            uncertain,
            ..Outcome::of(res)
        };
    }
    if fuzzy
        && let Some((res, uncertain)) = select_fuzzy(models, &fuzzy_matches(text, models, pool))
    {
        return Outcome {
            uncertain,
            ..Outcome::of(res)
        };
    }
    if suffix == Suffix::None {
        return Outcome::not_found();
    }
    if let Some((base, level)) = split_thinking_suffix(text) {
        let inner = resolve_text(base, suffix, fuzzy, models, pool);
        if inner.res == Res::NotFound {
            return inner;
        }
        let thinking = if inner.warning.is_some() {
            None
        } else {
            Some(level.to_string())
        };
        return Outcome {
            res: inner.res,
            thinking,
            warning: inner.warning,
            uncertain: inner.uncertain,
        };
    }
    let Some((head, bad)) = text.rsplit_once(':') else {
        return Outcome::not_found();
    };
    let inner = resolve_text(head, suffix, fuzzy, models, pool);
    if inner.res == Res::NotFound {
        return inner;
    }
    Outcome {
        res: inner.res,
        thinking: None,
        uncertain: inner.uncertain,
        warning: Some(format!(
            "Invalid thinking level \"{bad}\" in pattern \"{text}\". Using default instead."
        )),
    }
}

fn resolve_reference(text: &str, suffix: Suffix, fuzzy: bool, models: &[Candidate]) -> Outcome {
    let text = js_trim(text);
    if text.is_empty() {
        return Outcome::not_found();
    }
    let pool: Vec<usize> = (0..models.len()).collect();
    resolve_text(text, suffix, fuzzy, models, &pool)
}

/// Pi's `findExactModelReferenceMatch`: exact `provider/id` or bare id, no
/// suffix, no fuzzy match; `None` when absent or ambiguous.
pub fn find_exact_reference(text: &str, models: &[Candidate]) -> Option<usize> {
    match resolve_reference(text, Suffix::None, false, models).res {
        Res::Resolved(i) => Some(i),
        _ => None,
    }
}

fn has_glob_chars(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?') || pattern.contains('[')
}

/// Pi's `resolveModelScopeFromModels`.
pub fn resolve_scope(patterns: &[String], models: &[Candidate]) -> Scope {
    let mut scope = Scope::default();
    let add = |scope: &mut Scope, i: usize, thinking: &Option<String>| {
        if !scope.models.iter().any(|(j, _)| *j == i) {
            scope.models.push((i, thinking.clone()));
        }
    };
    for pattern in patterns {
        if has_glob_chars(pattern) {
            let (glob_pattern, thinking) = match split_thinking_suffix(pattern) {
                Some((base, level)) => (base, Some(level.to_string())),
                None => (pattern.as_str(), None),
            };
            // ids such as `bracketed-model[1m]` are not globs
            let exact = resolve_reference(glob_pattern, Suffix::None, false, models);
            let matches: Vec<usize> = match exact.res {
                Res::Resolved(i) => vec![i],
                Res::Ambiguous(c) => {
                    scope.diagnostics.push(ambiguous(pattern, models, &c));
                    c
                }
                Res::NotFound => {
                    let glob = Glob::new(glob_pattern);
                    (0..models.len())
                        .filter(|&i| {
                            let m = &models[i];
                            glob.is_match(&format!("{}/{}", m.provider, m.id))
                                || glob.is_match(m.id)
                        })
                        .collect()
                }
            };
            if matches.is_empty() {
                scope.diagnostics.push(no_match(pattern));
            }
            for i in matches {
                add(&mut scope, i, &thinking);
            }
            continue;
        }
        let result = resolve_reference(pattern, Suffix::Lenient, true, models);
        if result.res == Res::NotFound {
            scope.diagnostics.push(no_match(pattern));
            continue;
        }
        if result.uncertain
            && let Res::Resolved(i) = result.res
        {
            // The port of localeCompare is not sure here (review F11).
            scope.diagnostics.push(Diagnostic {
                code: "collation-uncertain",
                message: format!(
                    "Pattern \"{pattern}\" picked {}/{} by comparing characters outside ASCII and Latin letters; Pi may pick another model. Use provider/id to choose one.",
                    models[i].provider, models[i].id
                ),
                pattern: pattern.clone(),
            });
        }
        if let Some(w) = &result.warning {
            scope.diagnostics.push(Diagnostic {
                code: "invalid-thinking-level",
                message: w.clone(),
                pattern: pattern.clone(),
            });
        }
        let matches = match result.res {
            Res::Resolved(i) => vec![i],
            Res::Ambiguous(c) => {
                scope.diagnostics.push(ambiguous(pattern, models, &c));
                c
            }
            Res::NotFound => unreachable!(),
        };
        for i in matches {
            add(&mut scope, i, &result.thinking);
        }
    }
    scope
}

fn no_match(pattern: &str) -> Diagnostic {
    Diagnostic {
        code: "no-match",
        message: format!("No models match pattern \"{pattern}\""),
        pattern: pattern.to_string(),
    }
}

fn ambiguous(pattern: &str, models: &[Candidate], candidates: &[usize]) -> Diagnostic {
    let mut providers: Vec<&str> = Vec::new();
    for &i in candidates {
        if !providers.contains(&models[i].provider) {
            providers.push(models[i].provider);
        }
    }
    providers.sort_by(|a, b| locale_compare(a, b));
    Diagnostic {
        code: "ambiguous",
        message: format!(
            "Pattern \"{pattern}\" matches several providers: {}. Use provider/id to choose one.",
            providers.join(", ")
        ),
        pattern: pattern.to_string(),
    }
}
