//! The pull-request comment file of a recipe run: a name new for each
//! run in the cache folder, and the launch's refusal of a generated name
//! a file already holds (never removed).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::app::ctx::Ctx;
use crate::app::draft::Draft;
use crate::app::launch::LaunchError;
use crate::ui::clean::clean_line;

/// A fresh pull-request comment path of a project in the cache folder:
/// `<cache>/pr-comment-<project>.<pid>.<time>.<seq>.md`, the project id
/// with every character other than A-Z, a-z, 0-9, '.', '_' and '-' made
/// '-'. The process id, the time in nanoseconds and a counter make it
/// unique per run, so two projects whose ids clean to the same text, or
/// two runs of one project, never share a file.
pub fn comment_path(cache: &Path, project: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let safe: String = project
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    cache.join(format!(
        "pr-comment-{safe}.{}.{stamp}.{}.md",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ))
}

/// Whether name is one [comment_path] makes.
pub fn is_comment_name(name: &str) -> bool {
    let Some(stem) = name
        .strip_prefix("pr-comment-")
        .and_then(|n| n.strip_suffix(".md"))
    else {
        return false;
    };
    let mut parts = stem.rsplitn(4, '.');
    let digits =
        |s: Option<&str>| s.is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
    digits(parts.next()) && digits(parts.next()) && digits(parts.next()) && parts.next().is_some()
}

/// The pull-request comment path of a recipe draft when it is a name
/// [comment_path] made in the cache folder ([is_comment_name]); None for
/// a path the user chose, none, or a draft without a recipe.
pub fn generated_comment<'a>(draft: &'a Draft, ctx: &Ctx) -> Option<&'a Path> {
    draft.recipe.as_ref()?;
    let p = Path::new(draft.values.get("comment-out").filter(|v| !v.is_empty())?);
    let cache = ctx.cache_dir().ok()?;
    let generated = p.parent() == Some(cache.as_path())
        && p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_comment_name);
    generated.then_some(p)
}

/// Before a recipe run that writes the pull-request comment into the cache
/// folder under a generated name ([comment_path], new for each run):
/// nothing may be there yet. deepsec writes the file only when the run
/// found something (cli.mjs 79353-79364), so a file already there would
/// read as this run's; it is never removed (it is not the tool's to
/// remove): the launch is refused. Any other path (the user's
/// own, in the cache folder or not) is left alone and not checked.
pub fn clear_old_comment(draft: &Draft, ctx: &Ctx) -> Result<(), LaunchError> {
    let Some(p) = generated_comment(draft, ctx) else {
        return Ok(());
    };
    match std::fs::symlink_metadata(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(LaunchError::ListRefused(
            clean_line(
                &format!(
                    "The pull-request comment file {} already exists, so this run's comment could not be told from it; it was left as it is. Open the Review again for a new name. Nothing was started.",
                    p.display()
                ),
                ctx.theme.ascii,
            )
            .into_string(),
        )),
        Err(e) => Err(LaunchError::ListRefused(
            clean_line(
                &format!(
                    "The pull-request comment file {} cannot be checked ({e}). Nothing was started.",
                    p.display()
                ),
                ctx.theme.ascii,
            )
            .into_string(),
        )),
    }
}
