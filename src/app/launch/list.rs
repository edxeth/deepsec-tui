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
//! [CHECK_FRESH], it refuses and says to press Run again; a result that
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
    /// The resolved path (the one passed as `--files-from`).
    pub path: PathBuf,
    /// Names the last check left out ([eligible]); shown after the start.
    pub left_out: usize,
    _lock: std::fs::File,
    /// The lists folder the file was made in, open, and the file's name
    /// and (device, inode) there: the removal touches only that entry.
    dir: std::fs::File,
    name: std::ffi::CString,
    id: (u64, u64),
}

impl Drop for ListFile {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        // SAFETY: stat is plain data; all-zero is a valid value that
        // fstatat overwrites.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: dir is an open descriptor this guard owns; name is
        // NUL-terminated and outlives the call; st is a valid out pointer.
        let r = unsafe {
            libc::fstatat(
                self.dir.as_raw_fd(),
                self.name.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if r == 0 && (st.st_dev as u64, st.st_ino as u64) == self.id {
            // SAFETY: as above; unlinkat removes the one entry by name in
            // the folder this guard holds open.
            unsafe {
                libc::unlinkat(self.dir.as_raw_fd(), self.name.as_ptr(), 0);
            }
        }
    }
}

/// The recipe's file set, when the draft passes one.
pub fn file_set(draft: &Draft) -> Option<FileSet> {
    draft.recipe.as_ref().and_then(|r| r.file_set)
}

/// The lists folder, resolved: `<cache>/lists` with the cache folder
/// resolved once through a link, both checked (see [checked_lists_dir])
/// and made when missing. The one resolution the list name, the write and
/// the removal use (the startup sweep resolves the same way).
pub fn lists_dir(ctx: &Ctx) -> Result<PathBuf, String> {
    let lists = ctx.cache_dir()?.join(LISTS);
    match checked_lists_dir(&lists, true) {
        Ok(Some(d)) => Ok(d),
        Ok(None) => Err(format!("{} could not be made", lists.display())),
        Err(e) => Err(e.to_string()),
    }
}

/// A fresh path for a list file of recipe: `<lists>/<name>` in the
/// resolved lists folder ([lists_dir], made when missing), the name from
/// [crate::deepsec::list_file_name]. The file is not created.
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
    Ok(lists_dir(ctx)?.join(name))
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
fn is_comment_name(name: &str) -> bool {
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

/// Before a recipe run that writes the pull-request comment into the cache
/// folder under a generated name ([comment_path], new for each run):
/// nothing may be there yet. deepsec writes the file only when the run
/// found something (cli.mjs 79353-79364), so a file already there would
/// read as this run's; it is never removed (it is not the tool's to
/// remove): the launch is refused. Any other path (the user's
/// own, in the cache folder or not) is left alone and not checked.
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
    let generated = p.parent() == Some(cache.as_path())
        && p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_comment_name);
    if !generated {
        return Ok(());
    }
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
                "The files of {} were checked {} s before this start, too long ago to pass on; press Run again to check them again. Nothing was started.",
                words(set),
                c.at.elapsed().as_secs()
            ));
        }
        _ => {
            return refuse(format!(
                "The files of {} were not checked just before this start; press Run again to check them. Nothing was started.",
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

/// The set of a draft now, read against root. Blocking (trust, git, the
/// content check): only in the Review's background job ([check_job]);
/// tests call it directly.
#[cfg(test)]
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

/// How long a background check stays good for the launch that follows it
/// (a check that waited longer, as across a suspend, is made again).
pub const CHECK_FRESH: std::time::Duration = std::time::Duration::from_secs(20);

/// The result of a finished [check_job]: the message the Review gets, and
/// what the draft it launches carries to [prepare_list]
/// (\`Draft::files_checked\`). Owned by that one draft: no shared state.
#[derive(Clone, Debug, PartialEq)]
pub struct FilesChecked {
    /// The list path the check was made for.
    pub path: PathBuf,
    /// The folder the set was read against (empty when none resolved).
    pub root: PathBuf,
    /// When the check ended.
    pub at: std::time::Instant,
    /// The set, or why it could not be read.
    pub set: Result<guidance::SetList, String>,
}

impl FilesChecked {
    /// Whether it is too old to launch with ([CHECK_FRESH]).
    pub fn stale(&self) -> bool {
        self.at.elapsed() >= CHECK_FRESH
    }
}

/// The background check of a file-set draft before its launch:
/// trust, git and the content check run off the interface thread; the job
/// answers [FilesChecked], which the Review puts on the draft it launches.
/// None for a draft without a file set or list.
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
        let (root, set) = match prepared {
            Ok((root, req)) => {
                let r = guidance::set_now(&req, set);
                (root, r)
            }
            Err(e) => (PathBuf::new(), Err(e)),
        };
        FilesChecked {
            path,
            root,
            at: std::time::Instant::now(),
            set,
        }
    })
}

/// The draft as the Review launches it, with its files checked now on
/// this thread (tests, which stand in for the Review's background job).
#[cfg(test)]
pub fn checked_now(draft: &Draft, ctx: &Ctx) -> Draft {
    let mut d = with_recipe_list(draft, ctx);
    if let Some(job) = check_job(&d, ctx) {
        d.files_checked = Some(Box::new(job()));
    }
    d
}

/// The names that are, now, plain files inside root reached without a
/// symbolic link: every part a plain name (no `..`, no `.`, not absolute,
/// not empty), each folder opened with O_NOFOLLOW from the one before, the
/// last a regular file of at most [crate::workspace::DEFAULT_MAX_FILE_BYTES]
/// (opened non-blocking, never read; type and size from the open file).
/// Returns them in order and how many were left out.
/// The root is opened once, as a folder, non-blocking: a root replaced by
/// a FIFO or a file since the background check leaves every name out at
/// once instead of waiting.
pub fn eligible(root: &Path, names: &[Vec<u8>]) -> (Vec<Vec<u8>>, usize) {
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(root);
    let Ok(dir) = dir else {
        return (Vec::new(), names.len());
    };
    let mut out = Vec::new();
    let mut left_out = 0;
    for n in names {
        if plain_file_under(&dir, n) {
            out.push(n.clone());
        } else {
            left_out += 1;
        }
    }
    (out, left_out)
}

fn plain_file_under(root: &std::fs::File, name: &[u8]) -> bool {
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
    let parts: Vec<&[u8]> = name.split(|b| *b == b'/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == b"." || *p == b".." || p.contains(&0))
    {
        return false;
    }
    let Ok(dir) = root.try_clone() else {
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
    // Judged on the open file, not by name: a regular file within the
    // size limit of the content check.
    let f = std::fs::File::from(fd);
    f.metadata().is_ok_and(|m| {
        m.file_type().is_file() && m.len() <= crate::workspace::DEFAULT_MAX_FILE_BYTES
    })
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

/// The lists folder (\`<cache>/lists\`), checked the same way for the write
/// (create: the cache folder and the lists folder are made, 0700, when
/// missing) and for the startup sweep (nothing is made; Ok(None) when
/// either is missing). The cache folder must be an absolute path; it is
/// resolved once (a link to this user's own folder, as home-manager or
/// stow make, is used as that folder) and the resolved folder must be this
/// user's and not writable by others, checked before the lists folder is
/// made in it. The lists folder must be a folder of this user, not a link,
/// not writable by others (the write also takes away any access of others).
/// Returns the resolved lists folder. The folders above the cache folder
/// are not checked.
fn checked_lists_dir(lists: &Path, create: bool) -> std::io::Result<Option<PathBuf>> {
    let Some(cache) = lists.parent().filter(|c| c.is_absolute()) else {
        return Err(std::io::Error::other(format!(
            "the cache folder of {} is not an absolute path",
            lists.display()
        )));
    };
    if create {
        crate::privfile::create_private_dir(cache)?;
    }
    let cache = match std::fs::canonicalize(cache) {
        Ok(c) => c,
        Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    owned_private(&cache, &std::fs::metadata(&cache)?)?;
    let dir = cache.join(lists.file_name().unwrap_or_else(|| LISTS.as_ref()));
    if create {
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
    }
    let m = match std::fs::symlink_metadata(&dir) {
        Ok(m) => m,
        Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    owned_private(&dir, &m)?;
    if create && m.mode() & 0o077 != 0 {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(Some(dir))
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
/// and skips the empty last piece). `dir` is the resolved lists folder
/// ([lists_dir]) and `path` a name in it. The folder is opened once (not
/// through a link) and checked on the open folder; the file is created in
/// it exclusively, 0600, never through a symlink, and locked while the
/// guard lives; the guard removes it from that same open folder.
fn write_list(dir: &Path, path: &Path, names: &[Vec<u8>]) -> std::io::Result<ListFile> {
    use std::os::unix::io::{AsRawFd, FromRawFd};
    if path.parent() != Some(dir) {
        return Err(std::io::Error::other(format!(
            "the list file is not in {}",
            dir.display()
        )));
    }
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("the list file has no name"))?;
    let name = std::ffi::CString::new(name.as_bytes())
        .map_err(|_| std::io::Error::other("the list file name holds a NUL byte"))?;
    let dir_f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir)?;
    owned_private(dir, &dir_f.metadata()?)?;
    // SAFETY: openat reads the NUL-terminated name, which outlives the
    // call; dir_f is an open folder descriptor; the mode is passed as the
    // variadic argument O_CREAT needs.
    let fd = unsafe {
        libc::openat(
            dir_f.as_raw_fd(),
            name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: fd is a descriptor openat just returned, owned by nobody else.
    let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
    let m = f.metadata()?;
    let lock = f.try_clone()?;
    let guard = ListFile {
        path: path.to_path_buf(),
        left_out: 0,
        _lock: lock,
        dir: dir_f,
        name,
        id: (m.dev(), m.ino()),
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
/// process counts as alive) and nobody holds the file's lock.
/// Returns how many were removed.
pub fn sweep_lists(cache: &Path) -> usize {
    // The checks of the write ([checked_lists_dir]), without making
    // anything.
    let Ok(Some(dir)) = checked_lists_dir(&cache.join(LISTS), false) else {
        return 0;
    };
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
    //! The folder the list is written against, the last check at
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
        if !crate::gitfacts::testgit::any_git_or_skip("the_draft_root_is_the_folder_deepsec_reads")
        {
            return;
        }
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
        let (plan, _) = crate::app::launch::prepare(&checked_now(&d, &ctx), &ctx).unwrap();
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
        let d = checked_now(&d, &ctx);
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
        let d = checked_now(&d, &app.ctx);
        make_link(&fx, "link.js");
        app.launch(d);
        let note = app.note().map(|n| n.text.clone()).unwrap_or_default();
        assert!(
            note.contains("Left out of the list: 1 file (0 as the review showed, 1 no longer"),
            "{note}"
        );
    }

    // A file that grew past the size limit after the listing
    // (here after the Review's background check) is left out at the write
    // and counted, judged on the open file; with nothing else left the
    // launch is refused.
    #[test]
    fn a_file_that_grew_past_the_limit_before_the_write_is_left_out() {
        if crate::gitfacts::testgit::git_or_skip(
            "a_file_that_grew_past_the_limit_before_the_write_is_left_out",
        )
        .is_none()
        {
            return;
        }
        let grow = |p: &Path| {
            std::fs::OpenOptions::new()
                .write(true)
                .open(p)
                .unwrap()
                .set_len(crate::workspace::DEFAULT_MAX_FILE_BYTES + 1)
                .unwrap();
        };
        let (fx, ctx) = fixture();
        change(&fx.repo);
        let d = with_recipe_list(
            &check_draft(
                recipe_ids::CHECK_UNCOMMITTED,
                FileSet::Uncommitted,
                &[b"a.js", b"c.js"],
            ),
            &ctx,
        );
        let d = checked_now(&d, &ctx);
        grow(&fx.repo.join("a.js"));
        let (plan, _) = crate::app::launch::prepare(&d, &ctx).unwrap();
        let list = plan.list.as_ref().unwrap();
        assert_eq!(std::fs::read(&list.path).unwrap(), b"c.js\n");
        assert_eq!(list.left_out, 1);
        drop(plan);

        let d = with_recipe_list(
            &check_draft(
                recipe_ids::CHECK_UNCOMMITTED,
                FileSet::Uncommitted,
                &[b"a.js", b"c.js"],
            ),
            &ctx,
        );
        std::fs::write(fx.repo.join("a.js"), "a3\n").unwrap();
        let d = checked_now(&d, &ctx);
        grow(&fx.repo.join("a.js"));
        grow(&fx.repo.join("c.js"));
        let e = crate::app::launch::prepare(&d, &ctx).unwrap_err();
        assert!(e.to_string().contains("larger than"), "{e}");
    }

    // A failed untracked probe does not drop the staged set
    // that was read; the set that needs it (uncommitted) is refused with
    // the probe's own reason at the launch.
    #[test]
    fn a_failed_untracked_probe_keeps_the_staged_set() {
        if crate::gitfacts::testgit::git_or_skip("a_failed_untracked_probe_keeps_the_staged_set")
            .is_none()
        {
            return;
        }
        let (fx, ctx) = fixture();
        change(&fx.repo);
        crate::gitfacts::tests::fail_untracked(true);
        std::fs::write(fx.repo.join("s.js"), "s\n").unwrap();
        let ok = std::process::Command::new("git")
            .args(["add", "s.js"])
            .current_dir(&fx.repo)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let d = check_draft(recipe_ids::CHECK_STAGED, FileSet::Staged, &[]);
        let root = list_root(&d, &ctx).unwrap();
        let staged = fresh_set(&d, &ctx, &root, FileSet::Staged);
        let all = fresh_set(&d, &ctx, &root, FileSet::Uncommitted);
        crate::gitfacts::tests::fail_untracked(false);
        let staged = staged.unwrap();
        assert_eq!(staged.files, vec![PathBuf::from("s.js")]);
        let e = all.unwrap_err();
        assert!(e.contains("ls-files"), "{e}");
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
        let (plan, _) = crate::app::launch::prepare(&checked_now(&d, &ctx), &ctx).unwrap();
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
        let e = crate::app::launch::prepare(&checked_now(&d, &ctx), &ctx).unwrap_err();
        assert!(e.to_string().contains("written by other users"), "{e}");
    }

    // Requirement (Astra F21): a code folder replaced by a FIFO since the
    // background check leaves every name out at once (no waiting).
    #[test]
    fn a_root_that_became_a_fifo_is_refused_without_waiting() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("code");
        let c = std::ffi::CString::new(root.as_os_str().as_bytes()).unwrap();
        // SAFETY: mkfifo reads the NUL-terminated path, which outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(eligible(&root, &[b"a.js".to_vec(), b"b.js".to_vec()]));
        });
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("eligible waited on the FIFO");
        assert_eq!(got, (Vec::new(), 2));
    }

    // Requirement (Astra F18): a linked cache folder is resolved once; the
    // name shown and passed, the file made and the file removed are that
    // one resolved path, also when the link is retargeted later.
    #[test]
    fn a_linked_cache_folder_is_resolved_once_for_the_list() {
        if crate::gitfacts::testgit::git_or_skip(
            "a_linked_cache_folder_is_resolved_once_for_the_list",
        )
        .is_none()
        {
            return;
        }
        let (fx, mut ctx) = fixture();
        change(&fx.repo);
        let base = std::fs::canonicalize(&fx.root).unwrap();
        let (real1, real2) = (base.join("cache-1"), base.join("cache-2"));
        for r in [&real1, &real2] {
            std::fs::create_dir_all(r.join(LISTS)).unwrap();
            std::fs::set_permissions(r, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::set_permissions(r.join(LISTS), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        let link = base.join("cache-link");
        std::os::unix::fs::symlink(&real1, &link).unwrap();
        ctx.cache_dir = Some(link.clone());
        let d = check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js", b"c.js"],
        );
        let d = checked_now(&d, &ctx);
        let shown = PathBuf::from(d.values.get("files-from").unwrap());
        assert_eq!(shown.parent(), Some(real1.join(LISTS).as_path()));
        let (plan, _) = crate::app::launch::prepare(&d, &ctx).unwrap();
        let list = plan.list.clone().unwrap();
        assert_eq!(list.path, shown);
        let passed = plan
            .argv
            .iter()
            .position(|a| a == "--files-from")
            .map(|i| PathBuf::from(&plan.argv[i + 1]));
        assert_eq!(passed, Some(shown.clone()));
        // Retargeted during the run: the removal touches only the file
        // made, not the same name in the new target.
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&real2, &link).unwrap();
        let decoy = real2.join(LISTS).join(shown.file_name().unwrap());
        std::fs::write(&decoy, "decoy\n").unwrap();
        drop(list);
        drop(plan);
        assert!(!shown.exists(), "the list made is removed");
        assert_eq!(std::fs::read_to_string(&decoy).unwrap(), "decoy\n");
        // A launch of the Review's name after the link moved is refused.
        std::fs::remove_file(&decoy).unwrap();
        let e = crate::app::launch::prepare(&d, &ctx).unwrap_err();
        assert!(
            e.to_string().contains("files-from names another file"),
            "{e}"
        );
        // The sweep resolves the same way: it sees the new target's lists.
        assert_eq!(sweep_lists(&link), 0);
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

    // Run on the Review of a check lists the files in a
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

    // A result for a Review that was left is dropped: nothing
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

    // The launch takes the check carried with its
    // draft; with none, or one too old, it lists nothing on the interface
    // thread and says to press Run again. A result that reaches the Review
    // too old (the message waited, as across a suspend) is asked for again
    // in the background, and the fresh one launches.
    #[test]
    fn a_missing_or_stale_check_is_never_made_on_the_interface_thread() {
        if crate::gitfacts::testgit::git_or_skip(
            "a_missing_or_stale_check_is_never_made_on_the_interface_thread",
        )
        .is_none()
        {
            return;
        }
        let (fx, ctx) = fixture();
        change(&fx.repo);
        let d = with_recipe_list(
            &check_draft(
                recipe_ids::CHECK_UNCOMMITTED,
                FileSet::Uncommitted,
                &[b"a.js", b"c.js"],
            ),
            &ctx,
        );
        let e = crate::app::launch::prepare(&d, &ctx).unwrap_err();
        assert!(e.to_string().contains("press Run again"), "{e}");
        let old = std::time::Instant::now()
            .checked_sub(CHECK_FRESH * 2)
            .unwrap();
        let mut stale = checked_now(&d, &ctx);
        stale.files_checked.as_mut().unwrap().at = old;
        let e = crate::app::launch::prepare(&stale, &ctx).unwrap_err();
        assert!(e.to_string().contains("too long ago"), "{e}");
        assert!(crate::app::launch::prepare(&checked_now(&d, &ctx), &ctx).is_ok());

        let path = PathBuf::from(d.values.get("files-from").unwrap());
        let mut app =
            crate::app::App::new(ctx, Box::new(crate::app::screens::home::HomeScreen::new()));
        app.wait_jobs();
        let r = crate::app::screens::review::ReviewScreen::new(d, &app.ctx);
        app.push(Box::new(r));
        app.wait_jobs();
        crate::app::recipe_tests::render(&mut app, 200, 50);
        use crossterm::event::KeyCode;
        key(&mut app, KeyCode::Right);
        key(&mut app, KeyCode::Enter);
        let jobs = app.running_jobs;
        let top = app.stack.last().unwrap().id;
        app.deliver(crate::app::Envelope::Msg(
            top,
            Box::new(FilesChecked {
                path,
                root: PathBuf::new(),
                at: old,
                set: Err("old".into()),
            }),
        ));
        assert_eq!(
            app.running_jobs,
            jobs + 1,
            "checked again in the background"
        );
        assert_eq!(app.titles(), vec!["Home", "Review"]);
        app.wait_jobs();
        assert_eq!(app.titles(), vec!["Home", "Run"], "{:?}", app.note());
        app.wait_jobs();
        let log = std::fs::read_to_string(fx.root.join("bin/log")).unwrap();
        assert_eq!(log.lines().count(), 1, "{log}");
    }

    // Generated comment names never collide between projects
    // (two ids that clean to the same text) or runs, and a file that
    // exists at such a name is never removed: the launch is refused.
    #[test]
    fn generated_comment_names_are_unique_and_never_removed() {
        let cache = Path::new("/c");
        let (a, b) = (comment_path(cache, "a/b"), comment_path(cache, "a-b"));
        assert_ne!(a, b);
        assert_ne!(a, comment_path(cache, "a/b"));
        assert_eq!(a.parent(), Some(cache));
        if crate::gitfacts::testgit::git_or_skip(
            "generated_comment_names_are_unique_and_never_removed",
        )
        .is_none()
        {
            return;
        }
        let (fx, ctx) = fixture();
        change(&fx.repo);
        let mut d = check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js", b"c.js"],
        );
        d.values.insert("comment-out".into(), String::new());
        let d = checked_now(&d, &ctx);
        let p = PathBuf::from(d.values.get("comment-out").unwrap());
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "someone's\n").unwrap();
        let e = crate::app::launch::prepare(&d, &ctx).unwrap_err();
        assert!(e.to_string().contains("already exists"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "someone's\n");
    }

    // The startup sweep checks the cache folder as
    // the write does (absolute; resolved once, so a link to this user's
    // own folder works for both; the folder this user's and not writable
    // by others; the lists folder not a link), and touches nothing
    // otherwise.
    #[test]
    fn the_sweep_and_the_write_check_the_cache_folder_alike() {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let dead = {
            let mut c = std::process::Command::new("true").spawn().unwrap();
            let id = c.id();
            c.wait().unwrap();
            id
        };
        let real = base.join("real-cache");
        let lists = real.join(LISTS);
        std::fs::create_dir_all(&lists).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
        let left = |n: u128| {
            let p = lists.join(list_file_name("check-staged", dead, n, 0));
            std::fs::write(&p, "a.js\n").unwrap();
            p
        };
        // A link to this user's own folder: the write and the sweep work.
        let link = base.join("cache-link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mine = link
            .join(LISTS)
            .join(list_file_name("check-staged", std::process::id(), 9, 0));
        let guard = write_list(&link.join(LISTS), &mine, &[b"a.js".to_vec()]).unwrap();
        let p = left(1);
        assert_eq!(sweep_lists(&link), 1);
        assert!(!p.exists() && mine.exists());
        drop(guard);
        // Relative: nothing is touched.
        let p = left(2);
        assert_eq!(sweep_lists(Path::new("real-cache")), 0);
        // A cache folder others can write: nothing is touched.
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(sweep_lists(&link), 0);
        assert_eq!(sweep_lists(&real), 0);
        assert!(p.exists());
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
        // A lists folder that is a link: nothing is touched.
        let other = base.join("other-lists");
        std::fs::rename(&lists, &other).unwrap();
        std::os::unix::fs::symlink(&other, &lists).unwrap();
        assert_eq!(sweep_lists(&real), 0);
        assert!(other.join(p.file_name().unwrap()).exists());
    }

    // A name is left out for its edges only when deepsec's
    // `line.trim()` would change it: exactly the ECMAScript WhiteSpace and
    // LineTerminator characters (the set node's trim removes, checked
    // over every code point). U+0085, U+180E and U+200B stay; U+FEFF goes.
    #[test]
    fn edge_characters_follow_javascript_trim() {
        const JS_TRIM: [u32; 25] = [
            0x9, 0xa, 0xb, 0xc, 0xd, 0x20, 0xa0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004,
            0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000,
            0xfeff,
        ];
        for c in (0..=0x10ffffu32).filter_map(char::from_u32) {
            for name in [format!("{c}a.js"), format!("a.js{c}")] {
                let unfit = crate::deepsec::list_line_unfit(name.as_bytes());
                let trimmed = JS_TRIM.contains(&(c as u32));
                let expected = if c == '\n' {
                    Some(crate::deepsec::Unfit::LineBreak)
                } else if trimmed {
                    Some(crate::deepsec::Unfit::EdgeSpace)
                } else if c == '\\' {
                    Some(crate::deepsec::Unfit::Backslash)
                } else {
                    None
                };
                assert_eq!(unfit, expected, "U+{:04X} in {name:?}", c as u32);
            }
        }
        let (kept, out) = fit_names(["\u{85}a.js".as_bytes(), "a.js\u{feff}".as_bytes()]);
        assert_eq!((kept, out), (vec!["\u{85}a.js".as_bytes().to_vec()], 1));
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
