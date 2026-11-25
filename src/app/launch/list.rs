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
//! paths relative to the project's code folder.
//!
//! Which folder: the list is written against the same folder deepsec
//! resolves it against. [list_root] names it (the project's code folder as
//! the guidance reads it, canonical), and [with_recipe_list] always passes
//! it as `--root`: with `--root`, deepsec takes that folder for a declared
//! project too (74070-74079), so it can never pick another one (a config
//! `root` that differs from project.json's rootPath).
//!
//! The set is listed once, off the interface thread, when Run is pressed
//! on the Review ([check_job]); the result travels with the draft it
//! launches (`Draft::files_checked`). The launch never lists on the
//! interface thread: without that result, or with one older than
//! [CHECK_FRESH], it refuses and says to press Run again (the Review's focus is back on
//! its safe button); a result that
//! reaches the Review too old is asked for again in the background.
//!
//! Before the write, every name is checked once more against that folder
//! ([eligible], a last line of defence behind the recipes' own filter):
//! plain relative parts only, no symbolic link on the way, a regular file
//! at the end within the content check's size limit, type and size taken
//! from the opened file. A name that fails is left out, counted
//! ([ListFile::left_out]) and the count shown; nothing eligible left
//! refuses the launch. deepsec opens the names again itself after the
//! hand-over (following links); only deepsec can hold them from then on.
//!
//! The file: created exclusively (never over an existing name), mode 0600,
//! never through a symbolic link, in `<cache>/lists` (0700, this user's,
//! not a link) inside a cache folder that must be absolute, this user's and
//! not writable by others. A link to such a folder is resolved once
//! ([lists_dir]) and that one resolved path is used everywhere: the name
//! the Review shows and `--files-from` passes, the folder the file is
//! created in (opened once, the file made with `openat` in it), and the
//! removal (`unlinkat` in that same open folder, only when the entry is
//! still the file this process made). A link retargeted after the Review
//! refuses the launch; one retargeted during the run changes nothing for
//! the list. It holds an `flock` while its owner lives; the
//! startup sweep ([sweep_lists]) checks the folders the same way and
//! removes only a list whose writer process is gone and whose lock nobody
//! holds. A pull-request comment asked for without a path gets a name new
//! for each run ([comment_path]); a file already there is never removed.
//!
//! The parts: [set] computes the set and checks it in the background
//! before the launch, [comment] names the pull-request comment file, and
//! [mod@write] makes the lists folder, writes the list file and sweeps what a
//! crashed copy left behind. The private-file checks they share are in
//! [crate::privfile].

use std::collections::BTreeSet;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use super::{Ctx, Draft, LaunchError};
use crate::deepsec::{FileSet, parse_list_file_name};
use crate::ui::clean::clean_line;

pub mod comment;
pub mod set;
pub mod write;

pub use comment::{clear_old_comment, comment_path, generated_comment, is_comment_name};
#[cfg(test)]
pub use set::checked_now;
pub use set::{CHECK_FRESH, FilesChecked, check_job, fit_names, list_root};
use write::write_list;
pub use write::{LISTS, ListFile, eligible, lists_dir, new_list_path, sweep_lists};

/// The recipe's file set, when the draft passes one.
pub fn file_set(draft: &Draft) -> Option<FileSet> {
    draft.recipe.as_ref().and_then(|r| r.file_set)
}

/// The draft of a file-set recipe as the Review shows it and the launch
/// runs it: `files-from` names the list file it will write (a new name
/// when the draft has none), and `root` is the folder the list is written
/// against ([list_root]), so deepsec resolves it against the same folder.
/// Any other draft is returned as it is.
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
    if let Ok(root) = list_root(&d, ctx) {
        d.values.insert("root".into(), root.display().to_string());
    }
    d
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
    // The lists folder resolved now; the draft's name must be in it (a
    // cache link retargeted since the Review named it is refused).
    let dir = match lists_dir(ctx) {
        Ok(d) => d,
        Err(e) => {
            return refuse(format!(
                "deepsec-tui cannot use its cache folder for the list of files: {e}. Nothing was started."
            ));
        }
    };
    let Some(path) = draft.values.get("files-from").map(PathBuf::from) else {
        return refuse("The check has no list file to write. Nothing was started.".into());
    };
    let recipe = draft.recipe.as_ref().map_or("", |r| r.id.as_str());
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if path.parent() != Some(dir.as_path())
        || parse_list_file_name(name).is_none_or(|(r, _)| r.id != recipe)
    {
        return refuse(format!(
            "The list of files must be written by deepsec-tui in {}; files-from names another file. Nothing was started.",
            dir.display()
        ));
    }
    // The set now, for the project and the folder the list is written
    // against: the Review's background check carried with the draft
    // (no git on the interface thread). Without one, or with
    // one too old or made for another list or folder, nothing is listed
    // here: the user presses Run again, which checks in the background.
    let root = match list_root(draft, ctx) {
        Ok(r) => r,
        Err(e) => {
            return refuse(format!(
                "The files of {} cannot be listed now: {e}. Nothing was started.",
                words(set)
            ));
        }
    };
    let now = match draft.files_checked.as_deref() {
        Some(c) if c.path == path && c.root == root && c.at.elapsed() < CHECK_FRESH => {
            c.set.clone()
        }
        Some(c) if c.path == path && c.root == root => {
            return refuse(format!(
                "The files of {} were checked {} s before this start, too long ago to pass on; move to Run and press enter to check them again. Nothing was started.",
                words(set),
                c.at.elapsed().as_secs()
            ));
        }
        _ => {
            return refuse(format!(
                "The files of {} were not checked just before this start; move to Run and press enter to check them. Nothing was started.",
                words(set)
            ));
        }
    };
    let now = match now {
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
    let (seen, _) = fit_names(shown.names.iter().map(Vec::as_slice));
    let fresh_set: BTreeSet<&[u8]> = fresh.iter().map(Vec::as_slice).collect();
    let seen_set: BTreeSet<&[u8]> = seen.iter().map(Vec::as_slice).collect();
    let added = fresh_set.difference(&seen_set).count();
    let gone = seen_set.difference(&fresh_set).count();
    if added > 0 || gone > 0 {
        return Err(LaunchError::FilesChanged {
            added,
            gone,
            files: crate::app::draft::RecipeFiles::of(&now),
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
    // The last check, against the folder deepsec reads from.
    let (names, left_out) = eligible(&root, &fresh);
    if names.is_empty() {
        return refuse(format!(
            "None of the {} files of {} is a plain file inside the code folder now (a link, a folder, gone or larger than {} bytes). Nothing was started.",
            fresh.len(),
            words(set),
            crate::workspace::DEFAULT_MAX_FILE_BYTES
        ));
    }
    write_list(&dir, &path, &names)
        .map(|mut l| {
            l.left_out = left_out;
            Some(l)
        })
        .map_err(|e| {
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

#[cfg(test)]
mod tests;
