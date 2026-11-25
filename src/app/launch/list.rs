//! The file list of a change-check recipe (DESIGN.md §8.6): computed again
//! at launch, compared with what the Review showed, written to a private
//! file in the tool's cache folder and passed as `--files-from`, removed
//! when the child has exited.
//!
//! deepsec 2.3.16 (cli.mjs) reads the list with
//! `readFileSync(p, "utf-8").split("\n")` (readLinesFromFile 78912-78928)
//! and resolves every line against the project root of direct mode
//! (resolveFiles 78849 `absRoot = path.resolve(opts.rootPath)`, the root
//! from resolveProjectIdForDirect 74063-74099: a declared project's config
//! root, else `--root`, else the workspace config folder). So the lines are
//! paths relative to the project's code folder, and a project that is not
//! declared in the config needs `--root` ([with_recipe_list] fills it).

use std::collections::BTreeSet;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Ctx, Draft, LaunchError, RunLife, run_life};
use crate::app::guidance;
use crate::deepsec::{FileSet, list_file_name, list_line_unfit, parse_list_file_name};
use crate::ui::clean::clean_line;

/// The folder of the list files inside the cache folder.
pub const LISTS: &str = "lists";

/// A list file this process wrote; removed when the last owner drops it
/// (the launch plan, which lives until the child has exited or the start
/// failed).
#[derive(Debug)]
pub struct ListFile {
    pub path: PathBuf,
}

impl Drop for ListFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The recipe's file set, when the draft passes one.
pub fn file_set(draft: &Draft) -> Option<FileSet> {
    draft.recipe.as_ref().and_then(|r| r.file_set)
}

/// A fresh path for a list file of recipe: `<cache>/lists/<name>`, the
/// name from [crate::deepsec::list_file_name]. Nothing is created.
pub fn new_list_path(ctx: &Ctx, recipe: &str) -> Result<PathBuf, String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let name = list_file_name(
        recipe,
        std::process::id(),
        stamp,
        SEQ.fetch_add(1, Ordering::SeqCst),
    );
    Ok(ctx.cache_dir()?.join(LISTS).join(name))
}

/// The draft of a file-set recipe as the Review shows it and the launch
/// runs it: `files-from` names the list file it will write (a new name
/// when the draft has none), and a project that is not declared in the
/// workspace config gets its code folder as `root` (deepsec otherwise
/// resolves the list against the workspace folder, 74076-74077). Any other
/// draft is returned as it is.
pub fn with_recipe_list(draft: &Draft, ctx: &Ctx) -> Draft {
    let mut d = draft.clone();
    let Some(recipe) = d.recipe.as_ref().filter(|r| r.file_set.is_some()) else {
        return d;
    };
    if !d.values.get("files-from").is_some_and(|v| !v.is_empty())
        && let Ok(p) = new_list_path(ctx, &recipe.id)
    {
        d.values
            .insert("files-from".into(), p.display().to_string());
    }
    let project = d
        .values
        .get("project-id")
        .cloned()
        .or_else(|| ctx.project.clone());
    // The pull-request comment asked for without a path: one in the cache.
    if d.values.get("comment-out").is_some_and(|v| v.is_empty()) {
        match ctx.cache_dir() {
            Ok(c) => {
                let p = comment_path(&c, project.as_deref().unwrap_or("project"));
                d.values
                    .insert("comment-out".into(), p.display().to_string());
            }
            Err(_) => {
                d.values.remove("comment-out");
            }
        }
    }
    if !d.values.contains_key("root")
        && let Some(p) = ctx
            .projects
            .iter()
            .find(|p| Some(&p.id) == project.as_ref())
        && !p.declared_in_config
        && let Some(root) = &p.root_path
    {
        let root = match (&ctx.workspace, root.is_absolute()) {
            (Some(ws), false) => ws.dir.join(root),
            _ => root.clone(),
        };
        d.values.insert("root".into(), root.display().to_string());
    }
    d
}

/// The pull-request comment of a project in the cache folder:
/// `<cache>/pr-comment-<project>.md`, the project id with every character
/// other than A-Z, a-z, 0-9, '.', '_' and '-' made '-'.
pub fn comment_path(cache: &Path, project: &str) -> PathBuf {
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
    cache.join(format!("pr-comment-{safe}.md"))
}

/// Before a recipe run that writes the pull-request comment into the cache
/// folder: remove the comment an earlier run left there. deepsec writes the
/// file only when the run found something (cli.mjs 79353-79364) and never
/// removes an old one, so a stale comment would read as this run's. A path
/// outside the cache folder is the user's own file and is left alone.
pub fn clear_old_comment(draft: &Draft, ctx: &Ctx) -> Result<(), LaunchError> {
    if draft.recipe.is_none() {
        return Ok(());
    }
    let Some(p) = draft.values.get("comment-out").filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    let p = Path::new(p);
    let Ok(cache) = ctx.cache_dir() else {
        return Ok(());
    };
    if p.parent() != Some(cache.as_path()) {
        return Ok(());
    }
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(LaunchError::ListRefused(
            clean_line(
                &format!(
                    "The old pull-request comment {} could not be removed ({e}). Nothing was started.",
                    p.display()
                ),
                ctx.theme.ascii,
            )
            .into_string(),
        )),
    }
}

/// The names deepsec reads back as the same path, in order, without
/// repeats; and how many were left out.
pub fn fit_names<'a>(names: impl IntoIterator<Item = &'a [u8]>) -> (Vec<Vec<u8>>, usize) {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut left_out = 0;
    for n in names {
        if !seen.insert(n) {
            continue;
        }
        if list_line_unfit(n).is_some() {
            left_out += 1;
        } else {
            out.push(n.to_vec());
        }
    }
    (out, left_out)
}

fn words(set: FileSet) -> &'static str {
    match set {
        FileSet::Uncommitted => "your uncommitted changes",
        FileSet::Staged => "your staged files",
        FileSet::Unpushed => "what you are about to push",
        FileSet::Branch => "this branch",
        FileSet::Failed => "the files that failed",
    }
}

/// Compute the set again, compare it with the one the Review showed, and
/// write the list file. Returns the guard that removes the file.
pub fn prepare_list(draft: &Draft, ctx: &Ctx) -> Result<Option<ListFile>, LaunchError> {
    let Some(set) = file_set(draft) else {
        return Ok(None);
    };
    let a = ctx.theme.ascii;
    let refuse = |why: String| Err(LaunchError::ListRefused(clean_line(&why, a).into_string()));
    let Some(shown) = &draft.recipe_files else {
        return refuse(
            "This check starts only from its review, which shows its files. Nothing was started."
                .into(),
        );
    };
    let Some(path) = draft.values.get("files-from").map(PathBuf::from) else {
        return refuse("The check has no list file to write. Nothing was started.".into());
    };
    let recipe = draft.recipe.as_ref().map_or("", |r| r.id.as_str());
    let dir = match ctx.cache_dir() {
        Ok(c) => c.join(LISTS),
        Err(e) => {
            return refuse(format!(
                "deepsec-tui has no cache folder for the list of files: {e}. Nothing was started."
            ));
        }
    };
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if path.parent() != Some(dir.as_path())
        || parse_list_file_name(name).is_none_or(|(r, _)| r.id != recipe)
    {
        return refuse(format!(
            "The list of files must be written by deepsec-tui in {}; files-from names another file. Nothing was started.",
            dir.display()
        ));
    }
    // The set now, for the project and code folder the draft runs on.
    let project = super::project_of(draft, ctx);
    let root = ctx
        .projects
        .iter()
        .find(|p| Some(&p.id) == project.as_ref())
        .and_then(|p| p.root_path.clone());
    let req = guidance::Request::for_project(ctx, 0, project, root);
    let now = match guidance::set_now(&req, set) {
        Ok(s) => s,
        Err(e) => {
            return refuse(format!(
                "The files of {} cannot be listed now: {e}. Nothing was started.",
                words(set)
            ));
        }
    };
    if !now.complete() {
        return refuse(format!(
            "git listed only part of {} ({} more files than deepsec-tui reads), so the check cannot pass them all. Nothing was started.",
            words(set),
            now.more
        ));
    }
    let (fresh, _) = fit_names(now.to_check.iter().map(|p| p.as_os_str().as_bytes()));
    let (seen, _) = fit_names(shown.iter().map(Vec::as_slice));
    let fresh_set: BTreeSet<&[u8]> = fresh.iter().map(Vec::as_slice).collect();
    let seen_set: BTreeSet<&[u8]> = seen.iter().map(Vec::as_slice).collect();
    let added = fresh_set.difference(&seen_set).count();
    let gone = seen_set.difference(&fresh_set).count();
    if added > 0 || gone > 0 {
        return Err(LaunchError::FilesChanged {
            added,
            gone,
            files: now
                .to_check
                .iter()
                .map(|p| p.as_os_str().as_bytes().to_vec())
                .collect(),
        });
    }
    if fresh.is_empty() {
        let why = if now.to_check.is_empty() {
            format!("There is nothing to check in {}", words(set))
        } else {
            format!(
                "deepsec cannot read any of the {} names of {} from a list",
                now.to_check.len(),
                words(set)
            )
        };
        return refuse(format!("{why}. Nothing was started."));
    }
    write_list(&dir, &path, &fresh).map(Some).map_err(|e| {
        LaunchError::ListRefused(
            clean_line(
                &format!(
                    "The list of files could not be written to {} ({e}). Nothing was started.",
                    path.display()
                ),
                a,
            )
            .into_string(),
        )
    })
}

/// The lists folder: created 0700 (and its parents), never a symlink, owned
/// by this user, no access for others.
fn lists_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let m = std::fs::symlink_metadata(dir)?;
    // SAFETY: geteuid has no failure mode.
    let me = unsafe { libc::geteuid() };
    if !m.is_dir() || m.uid() != me {
        return Err(std::io::Error::other(
            "the folder is not a folder of this user",
        ));
    }
    if m.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// One name per line, a newline after each (deepsec splits on newlines
/// and skips the empty last piece). Created exclusively, 0600, never
/// through a symlink.
fn write_list(dir: &Path, path: &Path, names: &[Vec<u8>]) -> std::io::Result<ListFile> {
    lists_dir(dir)?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let guard = ListFile {
        path: path.to_path_buf(),
    };
    let mut text = Vec::new();
    for n in names {
        text.extend_from_slice(n);
        text.push(b'\n');
    }
    f.write_all(&text)?;
    f.sync_all()?;
    Ok(guard)
}

/// At start: remove list files a crashed copy of the tool left behind.
/// Only names [crate::deepsec::parse_list_file_name] accepts, only regular
/// files of this user (never through a symlink), and only when the process
/// that wrote it is gone (another running copy keeps its lists). Returns
/// how many were removed.
pub fn sweep_lists(cache: &Path) -> usize {
    let dir = cache.join(LISTS);
    let Ok(m) = std::fs::symlink_metadata(&dir) else {
        return 0;
    };
    // SAFETY: geteuid has no failure mode.
    let me = unsafe { libc::geteuid() };
    if !m.is_dir() || m.uid() != me {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let mut removed = 0;
    for e in entries.flatten() {
        let name = e.file_name();
        let Some((_, pid)) = name.to_str().and_then(parse_list_file_name) else {
            continue;
        };
        let path = e.path();
        let Ok(m) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !m.file_type().is_file() || m.uid() != me {
            continue;
        }
        if pid == std::process::id() || run_life(Some(u64::from(pid)), None) != RunLife::Dead {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}
