//! The recipe "Send findings to a worktree" (DESIGN.md §8.14): the git
//! worktrees it offers, and the folder it writes in the one the user
//! picked. The only place deepsec-tui writes into a repository.
//!
//! - Which worktrees: every one `git worktree list` names for the
//!   repository of the project's code folder, read through the trusted,
//!   read-only git reader ([crate::app::guidance::worktrees_now]; git hints
//!   must be on). Not offered, with the reason: a bare repository's entry,
//!   one git calls prunable, one whose folder is gone, the git folder that
//!   git names as the main worktree of a repository with a separate git
//!   folder or of a submodule (or any path inside a git folder), a folder
//!   with no `.git` entry at its top, the work tree the code folder is in
//!   (it holds the deepsec workspace, whose findings stay there), a
//!   worktree inside the deepsec workspace, and a path that is not UTF-8.
//! - The folder: `<worktree>/.deepsec-findings`. Before deepsec runs, the
//!   launch makes it (never through a symbolic link: the worktree is opened
//!   with `O_NOFOLLOW` and the folder made and opened with `mkdirat` and
//!   `openat` in it) and writes its own `.gitignore` holding `*`, so git
//!   ignores the whole folder by itself: no ignore file git tracks, and no
//!   `.git/info/exclude`, changes. A folder that is a link, not a folder,
//!   exists without exactly that `.gitignore`, or holds anything but that
//!   file and severity folders of regular export files (checked without
//!   following links, [crate::app::launch::foreign_export_entry]) is not the
//!   tool's and refuses the launch. Export files a branch committed there
//!   are replaced by the export. Then `deepsec export --format md-dir --out <folder>`
//!   writes one file per open finding; it removes stale `.md` files of its
//!   severity folders there (cli.mjs writeMdDir 74316-74340), which is
//!   why the folder must be the tool's own.
//! - At the launch the worktree is listed again: it must still be offered,
//!   at the same path. What happens after the launch cannot be held: the
//!   folder can be replaced between this check and deepsec's write.

use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};

use super::{Ctx, Draft, LaunchError};
use crate::app::guidance;
use crate::deepsec::recipe_ids;
use crate::ui::clean::clean_line;

/// The folder the findings go to, inside the picked worktree.
pub const FOLDER: &str = ".deepsec-findings";
/// The folder's own ignore file and what it holds: every name in the folder
/// (this file too) is ignored by git.
pub const MARKER: &str = ".gitignore";
pub const MARKER_TEXT: &[u8] = b"*\n";

/// One worktree of the repository, offered or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    /// Its top folder, as git recorded it.
    pub path: PathBuf,
    /// Its branch (short name), `detached`, or empty for a bare entry.
    pub branch: String,
    /// Why it is not offered; None when it is.
    pub refused: Option<String>,
}

impl Offer {
    /// The folder the findings would go to.
    pub fn target(&self) -> PathBuf {
        self.path.join(FOLDER)
    }
}

/// The worktrees of the repository of the request's code folder, each
/// offered or refused with why (module docs): the main worktree first (as
/// git lists it), the others by path. Err: why none can be listed (git
/// hints off, git failed). Blocking.
pub fn offers(req: &guidance::Request) -> Result<Vec<Offer>, String> {
    let mut w = guidance::worktrees_now(req)?;
    if w.list.len() > 1 {
        w.list[1..].sort_by(|a, b| a.path.cmp(&b.path));
    }
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let own = canon(&w.top);
    let git_folders = [canon(&w.git_dir), canon(&w.common_dir)];
    let workspace = req.workspace.as_ref().map(|ws| canon(&ws.dir));
    Ok(w.list
        .into_iter()
        .map(|t| {
            let branch = match (&t.branch, t.detached) {
                (Some(b), _) => {
                    let b = b.as_bytes();
                    String::from_utf8_lossy(b.strip_prefix(b"refs/heads/").unwrap_or(b))
                        .into_owned()
                }
                (None, true) => "detached".to_string(),
                (None, false) => String::new(),
            };
            let refused = if t.bare {
                Some("a bare repository has no work tree".to_string())
            } else if let Some(why) = &t.prunable {
                Some(if why.is_empty() {
                    "git says it can be pruned".to_string()
                } else {
                    format!("git says it can be pruned: {why}")
                })
            } else if !t.path.is_dir() {
                Some("its folder is missing".to_string())
            } else if git_folders.iter().any(|g| canon(&t.path).starts_with(g)) {
                Some("git names its git folder here, not a work tree".to_string())
            } else if std::fs::symlink_metadata(t.path.join(".git")).is_err() {
                Some("its folder has no .git entry, so it is not a work tree".to_string())
            } else if canon(&t.path) == own {
                Some(
                    "this is the checkout of the project's code folder, which holds the deepsec workspace"
                        .to_string(),
                )
            } else if workspace
                .as_ref()
                .is_some_and(|ws| canon(&t.path).starts_with(ws))
            {
                Some("it lies inside the deepsec workspace".to_string())
            } else if t.path.to_str().is_none() {
                Some("its path is not UTF-8 text, which deepsec cannot take".to_string())
            } else {
                None
            };
            Offer {
                path: t.path,
                branch,
                refused,
            }
        })
        .collect())
}

/// Whether the draft is this recipe's.
pub fn is_worktree_recipe(draft: &Draft) -> bool {
    draft.recipe.as_ref().map(|r| r.id.as_str()) == Some(recipe_ids::WORKTREE_FINDINGS)
}

/// The worktree a draft of this recipe sends the findings to: the folder
/// above `out` when `out` is `<worktree>/.deepsec-findings`.
pub fn worktree_of(draft: &Draft) -> Option<PathBuf> {
    let out = Path::new(draft.values.get("out")?);
    (out.is_absolute() && out.file_name()? == FOLDER)
        .then(|| out.parent().map(Path::to_path_buf))?
}

/// Makes `<worktree>/.deepsec-findings` with its `.gitignore`, or checks
/// that the one there is the tool's (module docs). Err: why not, cleaned
/// by the caller.
pub fn prepare_folder(worktree: &Path, project: &str) -> Result<(), String> {
    let shown = |p: &Path| p.display().to_string();
    let target = worktree.join(FOLDER);
    let top = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(worktree)
        .map_err(|e| {
            format!(
                "The worktree {} cannot be opened as a folder ({e})",
                shown(worktree)
            )
        })?;
    let name = std::ffi::CString::new(FOLDER).expect("no NUL");
    // SAFETY: mkdirat reads the NUL-terminated name, which outlives the call.
    let made = unsafe { libc::mkdirat(top.as_raw_fd(), name.as_ptr(), 0o755) } == 0;
    if !made {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::EEXIST) {
            return Err(format!(
                "The folder {} could not be made ({e})",
                shown(&target)
            ));
        }
    }
    let not_ours = |what: &str| {
        format!(
            "{} {what}, so it is not deepsec-tui's folder for findings. Remove it, or pick another worktree",
            shown(&target)
        )
    };
    // SAFETY: openat reads the NUL-terminated name; the descriptor it
    // returns is owned by the File made from it below.
    let fd = unsafe {
        libc::openat(
            top.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        let e = std::io::Error::last_os_error();
        return Err(match e.raw_os_error() {
            // Linux answers ENOTDIR for a link with O_DIRECTORY; the entry
            // itself (not followed) says which it is.
            Some(libc::ELOOP | libc::ENOTDIR) => {
                // SAFETY: an all-zero stat is a valid out value; fstatat
                // reads the NUL-terminated name and fills st.
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                let r = unsafe {
                    libc::fstatat(
                        top.as_raw_fd(),
                        name.as_ptr(),
                        &mut st,
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                };
                if r == 0 && st.st_mode & libc::S_IFMT == libc::S_IFLNK {
                    not_ours("is a symbolic link")
                } else {
                    not_ours("is not a folder")
                }
            }
            _ => format!("The folder {} cannot be opened ({e})", shown(&target)),
        });
    }
    // SAFETY: fd was just returned by openat and is owned by nobody else.
    let dir = unsafe { std::fs::File::from_raw_fd(fd) };
    let marker = std::ffi::CString::new(MARKER).expect("no NUL");
    if made {
        // SAFETY: as above; a new file, never an existing name or a link.
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                marker.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o644 as libc::c_uint,
            )
        };
        if fd < 0 {
            let e = std::io::Error::last_os_error();
            return Err(format!(
                "The file {} could not be written ({e})",
                shown(&target.join(MARKER))
            ));
        }
        // SAFETY: fd was just returned by openat and is owned by nobody else.
        let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
        return f
            .write_all(MARKER_TEXT)
            .and_then(|()| f.sync_all())
            .map_err(|e| {
                format!(
                    "The file {} could not be written ({e})",
                    shown(&target.join(MARKER))
                )
            });
    }
    // An existing folder is the tool's when its .gitignore is the marker:
    // a plain file (no link, no FIFO) that holds exactly `*`.
    // SAFETY: as above.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            marker.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(not_ours(&format!("exists without its own {MARKER}")));
    }
    // SAFETY: fd was just returned by openat and is owned by nobody else.
    let f = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut text = Vec::new();
    let plain = f.metadata().is_ok_and(|m| m.is_file());
    if !plain
        || f.take(MARKER_TEXT.len() as u64 + 1)
            .read_to_end(&mut text)
            .is_err()
        || text != MARKER_TEXT
    {
        return Err(not_ours(&format!(
            "holds a {MARKER} that deepsec-tui did not write"
        )));
    }
    // A branch can commit that marker too: the rest must be the export's
    // own, none of it a link (a linked severity folder would let the
    // export's cleanup delete .md files outside the folder).
    match super::foreign_export_entry(&target, project, &[MARKER]) {
        Ok(None) => Ok(()),
        Ok(Some(what)) => Err(not_ours(&format!("holds {what}"))),
        Err(e) => Err(format!(
            "The folder {} cannot be read ({e})",
            shown(&target)
        )),
    }
}

/// The launch check of this recipe (module docs): md-dir format, `out` is
/// `<worktree>/.deepsec-findings`, the worktree is still offered at that
/// path, and its folder is made or is the tool's. Nothing for any other
/// draft or in script mode.
pub(in crate::app) fn check(draft: &Draft, ctx: &Ctx) -> Result<(), LaunchError> {
    if ctx.script.is_some() || !is_worktree_recipe(draft) {
        return Ok(());
    }
    let a = ctx.theme.ascii;
    let refuse = |why: String| {
        Err(LaunchError::FolderRefused(
            clean_line(&format!("{why}. Nothing was started."), a).into_string(),
        ))
    };
    if draft.values.get("format").map(String::as_str) != Some("md-dir") {
        return refuse(
            "This recipe writes markdown files (format md-dir); set the format back to md-dir"
                .into(),
        );
    }
    let Some(worktree) = worktree_of(draft) else {
        return refuse(format!(
            "This recipe writes only into the folder {FOLDER} of a worktree; pick the worktree again from the recipe"
        ));
    };
    let req = guidance::Request::new(ctx, 0);
    let list = match offers(&req) {
        Ok(l) => l,
        Err(e) => return refuse(format!("The worktrees cannot be listed now: {e}")),
    };
    match list.iter().find(|o| o.path == worktree) {
        None => refuse(format!(
            "{} is no longer a worktree of this repository",
            worktree.display()
        )),
        Some(Offer {
            refused: Some(why), ..
        }) => refuse(format!(
            "The findings cannot go to {} now: {why}",
            worktree.display()
        )),
        Some(_) => {
            let project = draft.values.get("project-id").cloned().unwrap_or_default();
            prepare_folder(&worktree, &project).or_else(refuse)
        }
    }
}
