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
//! `root` that differs from project.json's rootPath, review F2).
//!
//! Before the write, every name is checked once more against that folder
//! ([eligible], a last line of defence behind the recipes' own filter):
//! plain relative parts only, no symbolic link on the way, a regular file
//! at the end. A name that fails is left out, counted ([ListFile::left_out])
//! and the count shown; nothing eligible left refuses the launch.
//!
//! The file: created exclusively (never over an existing name), mode 0600,
//! never through a symbolic link, in `<cache>/lists` (0700, this user's,
//! not a link) inside a cache folder that must be absolute, this user's and
//! not writable by others. It holds an `flock` while its owner lives; the
//! startup sweep ([sweep_lists]) removes only a list whose writer process
//! is gone and whose lock nobody holds.

use std::collections::BTreeSet;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Ctx, Draft, LaunchError};
use crate::app::guidance;
use crate::deepsec::{FileSet, list_file_name, list_line_unfit, parse_list_file_name};
use crate::ui::clean::clean_line;

/// The folder of the list files inside the cache folder.
pub const LISTS: &str = "lists";

/// A list file this process wrote; removed when the last owner drops it
/// (the launch plan, which lives until the child has exited or the start
/// failed). Holds the file open with an exclusive `flock`, so the startup
/// sweep of another copy of the tool never removes it while it is in use.
#[derive(Debug)]
pub struct ListFile {
    pub path: PathBuf,
    /// Names the last check left out ([eligible]); shown after the start.
    pub left_out: usize,
    _lock: std::fs::File,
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

/// The folder a file list is computed and written against, and passed as
/// `--root`; the one function that decides it for a draft (the Review,
/// the launch and the re-runs of Past runs and the run view use it): the
/// draft's own `root` when it has one (resolved against the workspace
/// folder, deepsec's working folder), else the folder deepsec reads the
/// project in ([guidance::list_root]: the config's declared root, else
/// project.json's rootPath); canonical. The list is written against the
/// same folder deepsec resolves it against, because [with_recipe_list]
/// always passes this folder as `--root`.
pub fn list_root(draft: &Draft, ctx: &Ctx) -> Result<PathBuf, String> {
    let given = match draft.values.get("root").filter(|v| !v.is_empty()) {
        Some(r) => PathBuf::from(r),
        None => {
            let ws = ctx
                .workspace
                .as_ref()
                .ok_or("there is no deepsec workspace")?;
            let project = super::project_of(draft, ctx).ok_or("no project is chosen")?;
            guidance::list_root(ws, &project)?
        }
    };
    let abs = match (&ctx.workspace, given.is_absolute()) {
        (Some(ws), false) => ws.dir.join(&given),
        _ => given,
    };
    std::fs::canonicalize(&abs)
        .map_err(|e| format!("the code folder {} cannot be resolved ({e})", abs.display()))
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
/// removes an old one, so a stale comment would read as this run's. Only
/// the name the tool chose itself ([comment_path] of the draft's project)
/// is removed, and only a regular file of this user; any other path (the
/// user's own, in the cache folder or not) is left alone.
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
    let project = super::project_of(draft, ctx);
    if p != comment_path(&cache, project.as_deref().unwrap_or("project")) {
        return Ok(());
    }
    // SAFETY: geteuid has no failure mode.
    let me = unsafe { libc::geteuid() };
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.file_type().is_file() && m.uid() == me => {}
        _ => return Ok(()),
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
    // The set now, for the project and the folder the list is written
    // against: from the Review's background check when it made one for
    // this list moments ago (no git on the interface thread), else here.
    let root = match list_root(draft, ctx) {
        Ok(r) => r,
        Err(e) => {
            return refuse(format!(
                "The files of {} cannot be listed now: {e}. Nothing was started.",
                words(set)
            ));
        }
    };
    let now = match take_checked(&path, &root) {
        Some(r) => r,
        None => fresh_set(draft, ctx, &root, set),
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
            "None of the {} files of {} is a plain file inside the code folder now (a link, a folder or gone). Nothing was started.",
            fresh.len(),
            words(set)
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

/// The set of a draft now, read against root. Blocking (trust, git, the
/// content check): the Review runs it in a background job
/// ([check_job]); [prepare_list] only when no such check was made.
fn fresh_set(
    draft: &Draft,
    ctx: &Ctx,
    root: &Path,
    set: FileSet,
) -> Result<guidance::SetList, String> {
    let req = request(draft, ctx, root);
    guidance::set_now(&req, set)
}

fn request(draft: &Draft, ctx: &Ctx, root: &Path) -> guidance::Request {
    let project = super::project_of(draft, ctx);
    guidance::Request::for_project(ctx, 0, project, Some(root.to_path_buf()))
}

/// How long a background check stays good for the launch that follows it.
const CHECK_FRESH: std::time::Duration = std::time::Duration::from_secs(20);

struct Checked {
    path: PathBuf,
    root: PathBuf,
    at: std::time::Instant,
    set: Result<guidance::SetList, String>,
}

/// Sets checked in the background, by list path; taken once by the launch.
static CHECKED: std::sync::Mutex<Vec<Checked>> = std::sync::Mutex::new(Vec::new());

/// The message of a finished [check_job].
pub struct FilesChecked {
    /// The list path the check was made for.
    pub path: PathBuf,
}

/// The background check of a file-set draft before its launch (GLM F4):
/// trust, git and the content check run off the interface thread; the
/// result waits for the launch under the draft's list path, and the job
/// answers [FilesChecked]. None for a draft without a file set or list.
pub fn check_job(
    draft: &Draft,
    ctx: &Ctx,
) -> Option<impl FnOnce() -> FilesChecked + Send + 'static> {
    let set = file_set(draft)?;
    let path = PathBuf::from(draft.values.get("files-from")?);
    let prepared = list_root(draft, ctx).map(|r| {
        let req = request(draft, ctx, &r);
        (r, req)
    });
    Some(move || {
        let (root, result) = match prepared {
            Ok((root, req)) => {
                let r = guidance::set_now(&req, set);
                (root, r)
            }
            Err(e) => (PathBuf::new(), Err(e)),
        };
        let mut all = CHECKED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        all.retain(|c| c.path != path && c.at.elapsed() < CHECK_FRESH);
        all.push(Checked {
            path: path.clone(),
            root,
            at: std::time::Instant::now(),
            set: result,
        });
        FilesChecked { path }
    })
}

/// The background result for this list path and root, when fresh.
fn take_checked(path: &Path, root: &Path) -> Option<Result<guidance::SetList, String>> {
    let mut all = CHECKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let i = all.iter().position(|c| c.path == path)?;
    let c = all.remove(i);
    (c.root == root && c.at.elapsed() < CHECK_FRESH).then_some(c.set)
}

/// The names that are, now, plain files inside root reached without a
/// symbolic link: every part a plain name (no `..`, no `.`, not absolute,
/// not empty), each folder opened with O_NOFOLLOW from the one before, the
/// last a regular file (opened non-blocking, never read). Returns them in
/// order and how many were left out.
pub fn eligible(root: &Path, names: &[Vec<u8>]) -> (Vec<Vec<u8>>, usize) {
    let mut out = Vec::new();
    let mut left_out = 0;
    for n in names {
        if plain_file_under(root, n) {
            out.push(n.clone());
        } else {
            left_out += 1;
        }
    }
    (out, left_out)
}

fn plain_file_under(root: &Path, name: &[u8]) -> bool {
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
    let parts: Vec<&[u8]> = name.split(|b| *b == b'/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == b"." || *p == b".." || p.contains(&0))
    {
        return false;
    }
    let Ok(dir) = std::fs::File::open(root) else {
        return false;
    };
    let mut fd: OwnedFd = dir.into();
    for (i, part) in parts.iter().enumerate() {
        let last = i + 1 == parts.len();
        let Ok(c) = std::ffi::CString::new(*part) else {
            return false;
        };
        let flags = libc::O_RDONLY
            | libc::O_NOFOLLOW
            | libc::O_CLOEXEC
            | libc::O_NONBLOCK
            | if last { 0 } else { libc::O_DIRECTORY };
        // SAFETY: openat reads the NUL-terminated name, which outlives the
        // call; fd is an open descriptor this function owns.
        let next = unsafe { libc::openat(fd.as_raw_fd(), c.as_ptr(), flags) };
        if next < 0 {
            return false;
        }
        // SAFETY: next is a descriptor openat just returned, owned by
        // nobody else.
        fd = unsafe { OwnedFd::from_raw_fd(next) };
    }
    let f = std::fs::File::from(fd);
    f.metadata().is_ok_and(|m| m.file_type().is_file())
}

/// A folder this user owns that nobody else can write to and that is not
/// a symbolic link.
fn owned_private(dir: &Path, m: &std::fs::Metadata) -> std::io::Result<()> {
    // SAFETY: geteuid has no failure mode.
    let me = unsafe { libc::geteuid() };
    if !m.is_dir() || m.uid() != me {
        return Err(std::io::Error::other(format!(
            "{} is not a folder of this user",
            dir.display()
        )));
    }
    if m.mode() & 0o022 != 0 {
        return Err(std::io::Error::other(format!(
            "{} can be written by other users",
            dir.display()
        )));
    }
    Ok(())
}

/// The lists folder: created 0700 (and its parents), never a symlink, owned
/// by this user, no access for others; its parent (the tool's cache
/// folder) must be absolute, this user's, not a link and not writable by
/// others, so the folder cannot be swapped under the tool. The folders
/// above the cache folder are not checked.
fn lists_dir(dir: &Path) -> std::io::Result<()> {
    if !dir.is_absolute() {
        return Err(std::io::Error::other(format!(
            "the cache folder {} is not an absolute path",
            dir.display()
        )));
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    if let Some(cache) = dir.parent() {
        owned_private(cache, &std::fs::symlink_metadata(cache)?)?;
    }
    let m = std::fs::symlink_metadata(dir)?;
    owned_private(dir, &m)?;
    if m.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// An exclusive flock on f without waiting; false when another open file
/// holds one.
fn try_lock(f: &std::fs::File) -> bool {
    use std::os::unix::io::AsRawFd;
    loop {
        // SAFETY: flock on a descriptor f owns; no memory is passed.
        let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if r == 0 {
            return true;
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return false;
        }
    }
}

/// One name per line, a newline after each (deepsec splits on newlines
/// and skips the empty last piece). Created exclusively, 0600, never
/// through a symlink, and locked while the guard lives.
fn write_list(dir: &Path, path: &Path, names: &[Vec<u8>]) -> std::io::Result<ListFile> {
    lists_dir(dir)?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let lock = f.try_clone()?;
    let guard = ListFile {
        path: path.to_path_buf(),
        left_out: 0,
        _lock: lock,
    };
    if !try_lock(&guard._lock) {
        return Err(std::io::Error::other(
            "the new list file is locked by someone else",
        ));
    }
    let mut text = Vec::new();
    for n in names {
        text.extend_from_slice(n);
        text.push(b'\n');
    }
    f.write_all(&text)?;
    f.sync_all()?;
    Ok(guard)
}

/// Whether a process with this id exists (any user, any name). EPERM means
/// it exists but is another user's.
fn process_exists(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    // SAFETY: kill with signal 0 only checks for the process; nothing is sent.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// At start: remove list files a crashed copy of the tool left behind.
/// Only names [crate::deepsec::parse_list_file_name] accepts, only regular
/// files of this user (never through a symlink), only when no process with
/// the writer's id exists (whatever its name: a renamed or unreadable
/// process counts as alive, review F9) and nobody holds the file's lock.
/// Returns how many were removed.
pub fn sweep_lists(cache: &Path) -> usize {
    let dir = cache.join(LISTS);
    let Ok(m) = std::fs::symlink_metadata(&dir) else {
        return 0;
    };
    if owned_private(&dir, &m).is_err() {
        return 0;
    }
    // SAFETY: geteuid has no failure mode.
    let me = unsafe { libc::geteuid() };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let mut removed = 0;
    for e in entries.flatten() {
        let name = e.file_name();
        let Some((_, pid)) = name.to_str().and_then(parse_list_file_name) else {
            continue;
        };
        if pid == std::process::id() || process_exists(pid) {
            continue;
        }
        let path = e.path();
        let Ok(f) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&path)
        else {
            continue;
        };
        let Ok(m) = f.metadata() else {
            continue;
        };
        if !m.file_type().is_file() || m.uid() != me || !try_lock(&f) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    //! Item 5: the folder the list is written against, the last check at
    //! the write, the comment path, the folder modes and the sweep.
    use super::*;
    use crate::app::recipe_tests::{check_draft, fixture};
    use crate::deepsec::recipe_ids;

    fn change(repo: &Path) {
        std::fs::write(repo.join("a.js"), "a2\n").unwrap();
        std::fs::write(repo.join("c.js"), "c\n").unwrap();
    }

    // The list is written against the folder deepsec reads it from: a
    // declared project gets --root too (deepsec would otherwise take the
    // config's root, which can differ from project.json's rootPath).
    #[test]
    fn a_declared_project_gets_the_list_root_as_root() {
        if crate::gitfacts::testgit::git_or_skip("a_declared_project_gets_the_list_root_as_root")
            .is_none()
        {
            return;
        }
        let (fx, ctx) = fixture();
        let d = check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js"],
        );
        let d = with_recipe_list(&d, &ctx);
        assert_eq!(d.values.get("root"), Some(&fx.repo.display().to_string()));
        assert_eq!(list_root(&d, &ctx).unwrap(), fx.repo);
    }

    // A project whose config declares another root than project.json's
    // rootPath: the list is written against the declared root, the folder
    // deepsec reads a declared project in (cli.mjs 74063-74081), and that
    // folder is passed as --root.
    #[test]
    fn the_draft_root_is_the_folder_deepsec_reads() {
        let (fx, mut ctx) = fixture();
        let other = fx.root.join("elsewhere");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            fx.repo.join(".deepsec/data/web-store/project.json"),
            format!(
                r#"{{"projectId":"web-store","rootPath":"{}"}}"#,
                other.display()
            ),
        )
        .unwrap();
        ctx.projects = crate::workspace::list_projects(ctx.workspace.as_ref().unwrap())
            .unwrap()
            .projects;
        let d = check_draft(recipe_ids::CHECK_UNCOMMITTED, FileSet::Uncommitted, &[]);
        assert_eq!(list_root(&d, &ctx).unwrap(), fx.repo);
        let d = with_recipe_list(&d, &ctx);
        assert_eq!(d.values.get("root"), Some(&fx.repo.display().to_string()));
        // The draft's own root comes first.
        let mut own = d.clone();
        own.values
            .insert("root".into(), other.display().to_string());
        assert_eq!(list_root(&own, &ctx).unwrap(), other);
    }

    /// Makes name a symbolic link to a file outside the code folder.
    fn make_link(fx: &crate::app::recipe_tests::Fx, name: &str) {
        let outside = fx.root.join("secret.txt");
        std::fs::write(&outside, "s\n").unwrap();
        let p = fx.repo.join(name);
        let _ = std::fs::remove_file(&p);
        std::os::unix::fs::symlink(&outside, p).unwrap();
    }

    // The whole path: a symbolic link in the working folder is left out by
    // the guidance with its reason (the user never sees it in the list to
    // read), and the list file never holds it.
    #[test]
    fn a_link_in_the_working_folder_never_reaches_the_list() {
        if crate::gitfacts::testgit::git_or_skip(
            "a_link_in_the_working_folder_never_reaches_the_list",
        )
        .is_none()
        {
            return;
        }
        let (fx, ctx) = fixture();
        change(&fx.repo);
        make_link(&fx, "link.js");
        let mut d = check_draft(recipe_ids::CHECK_UNCOMMITTED, FileSet::Uncommitted, &[]);
        let root = list_root(&d, &ctx).unwrap();
        let set = fresh_set(&d, &ctx, &root, FileSet::Uncommitted).unwrap();
        let names: Vec<&[u8]> = set
            .to_check
            .iter()
            .map(|p| p.as_os_str().as_bytes())
            .collect();
        assert_eq!(names, vec![&b"a.js"[..], b"c.js"]);
        assert!(
            set.left_out
                .iter()
                .any(|(p, why)| p == Path::new("link.js") && why.contains("link")),
            "{:?}",
            set.left_out
        );
        d.recipe_files = Some(crate::app::draft::RecipeFiles::of(&set));
        let (plan, _) = crate::app::launch::prepare(&d, &ctx).unwrap();
        let list = plan.list.as_ref().unwrap();
        assert_eq!(std::fs::read(&list.path).unwrap(), b"a.js\nc.js\n");
        assert_eq!(list.left_out, 0);
    }

    // The last check at the write: a file the review showed and the fresh
    // listing still had (the Review's background check) that became a
    // symbolic link before the write is left out of the list and counted;
    // the app says so.
    #[test]
    fn a_file_that_became_a_link_before_the_write_is_left_out_and_counted() {
        if crate::gitfacts::testgit::git_or_skip(
            "a_file_that_became_a_link_before_the_write_is_left_out_and_counted",
        )
        .is_none()
        {
            return;
        }
        let (fx, ctx) = fixture();
        change(&fx.repo);
        std::fs::write(fx.repo.join("link.js"), "l\n").unwrap();
        let d = with_recipe_list(
            &check_draft(
                recipe_ids::CHECK_UNCOMMITTED,
                FileSet::Uncommitted,
                &[b"a.js", b"c.js", b"link.js"],
            ),
            &ctx,
        );
        // The fresh listing, made while link.js was a plain file.
        check_job(&d, &ctx).unwrap()();
        make_link(&fx, "link.js");
        let (plan, _) = crate::app::launch::prepare(&d, &ctx).unwrap();
        let list = plan.list.as_ref().unwrap();
        assert_eq!(std::fs::read(&list.path).unwrap(), b"a.js\nc.js\n");
        assert_eq!(list.left_out, 1);
        drop(plan);
        let (names, out) = eligible(
            &fx.repo,
            &[
                b"../secret.txt".to_vec(),
                b"/etc/hostname".to_vec(),
                b".git".to_vec(),
                b"a.js".to_vec(),
            ],
        );
        assert_eq!((names, out), (vec![b"a.js".to_vec()], 3));

        let mut app =
            crate::app::App::new(ctx, Box::new(crate::app::screens::home::HomeScreen::new()));
        app.wait_jobs();
        std::fs::remove_file(fx.repo.join("link.js")).unwrap();
        std::fs::write(fx.repo.join("link.js"), "l\n").unwrap();
        check_job(&d, &app.ctx).unwrap()();
        make_link(&fx, "link.js");
        app.launch(d);
        let note = app.note().map(|n| n.text.clone()).unwrap_or_default();
        assert!(
            note.contains("Left out of the list: 1 file (0 as the review showed, 1 no longer"),
            "{note}"
        );
    }

    // A comment path the user chose, even inside the cache folder, is
    // never removed; only the tool's own generated name is.
    #[test]
    fn a_comment_path_the_user_chose_is_left_alone() {
        if crate::gitfacts::testgit::git_or_skip("a_comment_path_the_user_chose_is_left_alone")
            .is_none()
        {
            return;
        }
        let (fx, ctx) = fixture();
        change(&fx.repo);
        let cache = ctx.cache_dir().unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        let mine = cache.join("my-notes.md");
        std::fs::write(&mine, "mine\n").unwrap();
        let mut d = check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js", b"c.js"],
        );
        d.values
            .insert("comment-out".into(), mine.display().to_string());
        let (plan, _) = crate::app::launch::prepare(&d, &ctx).unwrap();
        drop(plan);
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "mine\n");
    }

    // The cache folder must not be writable by others (the lists folder
    // inside it could be swapped).
    #[test]
    fn a_cache_folder_others_can_write_is_refused() {
        if crate::gitfacts::testgit::git_or_skip("a_cache_folder_others_can_write_is_refused")
            .is_none()
        {
            return;
        }
        let (fx, ctx) = fixture();
        change(&fx.repo);
        let cache = ctx.cache_dir().unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o777)).unwrap();
        let d = check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js", b"c.js"],
        );
        let e = crate::app::launch::prepare(&d, &ctx).unwrap_err();
        assert!(e.to_string().contains("written by other users"), "{e}");
    }

    fn key(app: &mut crate::app::App, code: crossterm::event::KeyCode) {
        use crossterm::event::{KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
        app.handle_key(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
    }

    fn review_of_check(ctx: Ctx) -> crate::app::App {
        let d = check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js", b"c.js"],
        );
        let mut app =
            crate::app::App::new(ctx, Box::new(crate::app::screens::home::HomeScreen::new()));
        app.wait_jobs();
        let r = crate::app::screens::review::ReviewScreen::new(d, &app.ctx);
        app.push(Box::new(r));
        app.wait_jobs();
        crate::app::recipe_tests::render(&mut app, 200, 50);
        app
    }

    // Item 6 (GLM F4): Run on the Review of a check lists the files in a
    // background job: the key returns with the Review showing "checking
    // the files" and nothing started; the launch follows the job.
    #[test]
    fn the_files_are_checked_off_the_interface_thread() {
        use crossterm::event::KeyCode;
        if crate::gitfacts::testgit::git_or_skip("the_files_are_checked_off_the_interface_thread")
            .is_none()
        {
            return;
        }
        let (fx, ctx) = fixture();
        change(&fx.repo);
        let mut app = review_of_check(ctx);
        key(&mut app, KeyCode::Right);
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.titles(), vec!["Home", "Review"]);
        let s = crate::app::recipe_tests::render(&mut app, 200, 50).join("\n");
        assert!(s.contains("checking the files"), "{s}");
        // A second press does not start a second launch.
        key(&mut app, KeyCode::Enter);
        app.wait_jobs();
        assert_eq!(app.titles(), vec!["Home", "Run"], "{:?}", app.note());
        app.wait_jobs();
        let log = std::fs::read_to_string(fx.root.join("bin/log")).unwrap();
        assert_eq!(log.lines().count(), 1, "{log}");
    }

    // Item 6: a result for a Review that was left is dropped: nothing
    // starts and no list file is written.
    #[test]
    fn a_check_for_a_review_that_was_left_is_dropped() {
        use crossterm::event::KeyCode;
        if crate::gitfacts::testgit::git_or_skip("a_check_for_a_review_that_was_left_is_dropped")
            .is_none()
        {
            return;
        }
        let (fx, ctx) = fixture();
        change(&fx.repo);
        let mut app = review_of_check(ctx);
        key(&mut app, KeyCode::Right);
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Esc);
        app.wait_jobs();
        assert_eq!(app.titles(), vec!["Home"]);
        assert!(!fx.root.join("bin/log").exists());
        let lists = fx.root.join("cache").join(LISTS);
        let n = std::fs::read_dir(&lists).map_or(0, |d| d.count());
        assert_eq!(n, 0);
    }

    // The sweep keeps the list of a live process whatever its name, and a
    // list whose lock is held; it removes one whose writer is gone.
    #[test]
    fn the_sweep_keeps_live_and_locked_lists() {
        if crate::gitfacts::testgit::git_or_skip("the_sweep_keeps_live_and_locked_lists").is_none()
        {
            return;
        }
        let (fx, ctx) = fixture();
        change(&fx.repo);
        let cache = ctx.cache_dir().unwrap();
        let dir = cache.join(LISTS);
        std::fs::create_dir_all(&dir).unwrap();
        let mut live = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let other = dir.join(list_file_name("check-staged", live.id(), 1, 0));
        std::fs::write(&other, "a.js\n").unwrap();
        // A list of this process, held by its guard, under a dead pid name.
        let mut c = std::process::Command::new("true").spawn().unwrap();
        let dead = c.id();
        c.wait().unwrap();
        let held = dir.join(list_file_name("check-staged", dead, 2, 0));
        let guard = write_list(&dir, &held, &[b"a.js".to_vec()]).unwrap();
        let gone = dir.join(list_file_name("check-staged", dead, 3, 0));
        std::fs::write(&gone, "a.js\n").unwrap();
        assert_eq!(sweep_lists(&cache), 1);
        assert!(other.exists() && held.exists() && !gone.exists());
        live.kill().unwrap();
        live.wait().unwrap();
        drop(guard);
    }
}
