//! Computing the set of a file-set recipe: the folder it is read against,
//! the background check before the launch ([check_job]) and the names
//! deepsec reads back from a list ([fit_names]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::file_set;
use crate::app::ctx::Ctx;
use crate::app::draft::Draft;
use crate::app::guidance;
#[cfg(test)]
use crate::deepsec::FileSet;
use crate::deepsec::list_line_unfit;

/// The folder a file list is computed and written against, and passed as
/// `--root`; the one function that decides it for a draft (the Review,
/// the launch and the re-runs of Past runs and the run view use it): the
/// draft's own `root` when it has one (resolved against the workspace
/// folder, deepsec's working folder), else the folder deepsec reads the
/// project in ([guidance::list_root]: the config's declared root, else
/// project.json's rootPath); canonical. The list is written against the
/// same folder deepsec resolves it against, because [super::with_recipe_list]
/// always passes this folder as `--root`.
pub fn list_root(draft: &Draft, ctx: &Ctx) -> Result<PathBuf, String> {
    let given = match draft.values.get("root").filter(|v| !v.is_empty()) {
        Some(r) => PathBuf::from(r),
        None => {
            let ws = ctx
                .workspace
                .as_ref()
                .ok_or("there is no deepsec workspace")?;
            let project =
                crate::app::launch::project_of(draft, ctx).ok_or("no project is chosen")?;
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

/// The set of a draft now, read against root. Blocking (trust, git, the
/// content check): only in the Review's background job ([check_job]);
/// tests call it directly.
#[cfg(test)]
pub(super) fn fresh_set(
    draft: &Draft,
    ctx: &Ctx,
    root: &Path,
    set: FileSet,
) -> Result<guidance::SetList, String> {
    let req = request(draft, ctx, root);
    guidance::set_now(&req, set)
}

fn request(draft: &Draft, ctx: &Ctx, root: &Path) -> guidance::Request {
    let project = crate::app::launch::project_of(draft, ctx);
    guidance::Request::for_project(ctx, 0, project, Some(root.to_path_buf()))
}

/// How long a background check stays good for the launch that follows it
/// (a check that waited longer is made again). Measured with
/// `std::time::Instant`, which does not count time the machine was
/// suspended: a check made before a suspend still counts as fresh after it.
pub const CHECK_FRESH: std::time::Duration = std::time::Duration::from_secs(20);

/// The result of a finished [check_job]: the message the Review gets, and
/// what the draft it launches carries to [super::prepare_list]
/// (`Draft::files_checked`). Owned by that one draft: no shared state.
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
    let mut d = super::with_recipe_list(draft, ctx);
    if let Some(job) = check_job(&d, ctx) {
        d.files_checked = Some(Box::new(job()));
    }
    d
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
