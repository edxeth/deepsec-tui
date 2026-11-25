//! Matcher slugs for slug pickers.
//!
//! No screen uses this yet: the slug settings are typed text (DESIGN.md §9).
//! It is kept, with its tests, for a later slug picker.
//!
//! deepsec has no command that lists slugs. The built-in list is the set of
//! matchers registered by `createDefaultRegistry()` in the installed
//! `dist/config.mjs`. Each matcher object is bundled with a line
//! `  slug: "<slug>",` at two-space indent; for deepsec 2.3.16 the 198 slugs
//! read that way equal `createDefaultRegistry().slugs()` at runtime. The read
//! is accepted only when the number of such lines equals the number of
//! `registry.register(` calls in `createDefaultRegistry`, so a changed bundle
//! layout falls back to the slugs seen in the data instead of a wrong list.
//! Plugin matchers of a workspace are not in the built-in list; they show up
//! in [`FindingsLoad::candidate_slugs`] once a scan has used them.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use super::findings::FindingsLoad;

/// Where a slug list came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlugSource {
    /// The built-in matchers of the installed deepsec bundle.
    Builtin { bundle: PathBuf },
    /// The built-in list could not be read; these are the slugs seen in the
    /// project's candidates and findings. `reason` says why.
    SeenInData { reason: String },
}

/// A sorted, de-duplicated slug list with its origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlugList {
    pub slugs: Vec<String>,
    pub source: SlugSource,
}

/// The `dist` directory of a `deepsec` program: the program followed
/// through its symlinks, when that folder holds `config.mjs`.
fn deepsec_dist(program: &Path) -> Option<PathBuf> {
    fs::canonicalize(program)
        .ok()
        .and_then(|real| real.parent().map(Path::to_path_buf))
        .filter(|dist| dist.join("config.mjs").is_file())
}

/// Finds the `dist` directory of the `deepsec` found first in an absolute
/// entry of `path_env` (a `PATH`-style list; relative and empty entries are
/// skipped: the system resolves them against the child's working folder,
/// the workspace, where a planted `deepsec` could sit), following symlinks.
/// To locate the dist of one resolved program, pass its folder alone. Returns `None` when
/// there is no `deepsec` or it does not resolve into a directory with
/// `config.mjs`.
pub fn locate_deepsec_dist(path_env: Option<&OsStr>) -> Option<PathBuf> {
    let path_env = path_env?;
    std::env::split_paths(path_env)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("deepsec"))
        .find(|bin| bin.is_file())
        .and_then(|bin| deepsec_dist(&bin))
}

/// Reads the built-in slugs from `<dist_dir>/config.mjs`.
pub fn builtin_slugs(dist_dir: &Path) -> Result<Vec<String>, String> {
    let bundle = dist_dir.join("config.mjs");
    let text = fs::read_to_string(&bundle)
        .map_err(|e| format!("cannot read {}: {e}", bundle.display()))?;
    let mut slugs = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("  slug: \"")
            && let Some(slug) = rest.strip_suffix("\",")
        {
            slugs.push(slug.to_string());
        }
    }
    let registered = count_registrations(&text)
        .ok_or_else(|| format!("no createDefaultRegistry function in {}", bundle.display()))?;
    let unique: BTreeSet<&String> = slugs.iter().collect();
    if slugs.is_empty() || slugs.len() != registered || unique.len() != slugs.len() {
        return Err(format!(
            "bundle layout not recognised in {}: {} slug lines ({} unique), {} registered matchers",
            bundle.display(),
            slugs.len(),
            unique.len(),
            registered
        ));
    }
    slugs.sort();
    Ok(slugs)
}

fn count_registrations(text: &str) -> Option<usize> {
    let start = text.find("\nfunction createDefaultRegistry() {\n")?;
    let body = &text[start + 1..];
    let end = body.find("\n}\n")?;
    Some(body[..end].matches("registry.register(").count())
}

/// The built-in slug list when `dist_dir` is given and readable; otherwise the
/// slugs seen in `seen` (candidate slugs and finding slugs), labelled so.
pub fn matcher_slugs(dist_dir: Option<&Path>, seen: &FindingsLoad) -> SlugList {
    let reason = match dist_dir {
        None => "deepsec installation not found".to_string(),
        Some(dir) => match builtin_slugs(dir) {
            Ok(slugs) => {
                return SlugList {
                    slugs,
                    source: SlugSource::Builtin {
                        bundle: dir.join("config.mjs"),
                    },
                };
            }
            Err(reason) => reason,
        },
    };
    let mut set: BTreeSet<String> = seen.candidate_slugs.clone();
    set.extend(
        seen.findings
            .iter()
            .filter(|f| !f.vuln_slug.is_empty())
            .map(|f| f.vuln_slug.clone()),
    );
    SlugList {
        slugs: set.into_iter().collect(),
        source: SlugSource::SeenInData { reason },
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A PATH entry that names `dir` relative to the test's working folder.
    fn relative_entry(dir: &Path) -> PathBuf {
        let cwd = std::env::current_dir().unwrap();
        let mut rel = PathBuf::new();
        for _ in 1..cwd.components().count() {
            rel.push("..");
        }
        rel.join(dir.strip_prefix("/").unwrap())
    }

    // A relative PATH entry (resolved against the child's
    // folder, the workspace) never supplies the deepsec bundle (audit finding 1).
    #[test]
    fn locate_skips_relative_path_entries() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dist = tmp.path().join("pkg/dist");
        fs::create_dir_all(&dist).unwrap();
        fs::write(dist.join("cli.mjs"), "#!/usr/bin/env node\n").unwrap();
        fs::write(dist.join("config.mjs"), "").unwrap();
        std::os::unix::fs::symlink(dist.join("cli.mjs"), tmp.path().join("deepsec")).unwrap();
        let rel = relative_entry(tmp.path());
        assert!(rel.is_relative() && rel.join("deepsec").is_file());
        assert_eq!(locate_deepsec_dist(Some(rel.as_os_str())), None);
        let abs = tmp.path().as_os_str();
        assert_eq!(
            locate_deepsec_dist(Some(abs)),
            Some(fs::canonicalize(&dist).unwrap())
        );
    }
}
