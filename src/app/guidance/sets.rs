//! The file sets a check passes: git sets and the failed files, with
//! the files left out and why.

use super::*;

/// One file set as git listed it, with the files a check passes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetList {
    /// Listed files, relative to the project root, raw bytes from git
    /// (clean them before display). Deleted files are not listed.
    pub files: Vec<PathBuf>,
    /// The files a recipe passes to deepsec: not reviewed in their current
    /// version, or not judged (see the module docs). Its length is the
    /// reminder's count. In the order of `files`.
    pub to_check: Vec<PathBuf>,
    /// Files git did not list (over the list cap).
    pub more: usize,
    /// Files deleted in this set (counted, never passed).
    pub deleted: usize,
    /// How many files a check would pass over all its runs: `to_check`
    /// before the cut at [crate::deepsec::FAILED_LIMIT]. The reminder's
    /// count.
    pub to_check_total: usize,
    /// Files that may not go on a list, with the reason in plain words
    /// (see the module docs); never passed.
    pub left_out: Vec<(PathBuf, String)>,
}

impl SetList {
    /// Whether git listed the whole set. A recipe must not run on an
    /// incomplete set.
    pub fn complete(&self) -> bool {
        self.more == 0
    }
}

/// The file sets computed for the reminders; `None` when not read (hints
/// off, git facts not available for that set).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileSets {
    /// Staged, unstaged and new (untracked, not ignored) files together.
    pub uncommitted: Option<SetList>,
    /// Staged files only.
    pub staged: Option<SetList>,
    /// Files changed in the commits ahead of the upstream.
    pub unpushed: Option<SetList>,
    /// Files changed on this branch since its merge base with origin's
    /// default branch (what a pull request shows).
    pub branch: Option<SetList>,
    /// Why git could not list a set that is `None` above, as the reader
    /// said it (empty when git was not read at all).
    pub unlisted: Vec<(crate::deepsec::FileSet, String)>,
}

impl FileSets {
    /// The set a recipe's file list names.
    pub fn get(&self, set: crate::deepsec::FileSet) -> Option<&SetList> {
        use crate::deepsec::FileSet as F;
        match set {
            F::Uncommitted => self.uncommitted.as_ref(),
            F::Staged => self.staged.as_ref(),
            F::Unpushed => self.unpushed.as_ref(),
            F::Branch => self.branch.as_ref(),
            // Not a git set: read from the workspace when a recipe opens.
            F::Failed => None,
        }
    }

    /// Why git could not list this set, when the reader said why.
    pub fn why_unlisted(&self, set: crate::deepsec::FileSet) -> Option<&str> {
        self.unlisted
            .iter()
            .find(|(s, _)| *s == set)
            .map(|(_, why)| why.as_str())
    }

    pub(super) fn unlisted(&mut self, sets: &[crate::deepsec::FileSet], why: &str) {
        for s in sets {
            self.unlisted.push((*s, why.to_string()));
        }
    }
}

/// The failed-files set of the process-errors recipe: `files` holds every
/// file record with status `error` (its own `filePath`, relative to the
/// project root), sorted by path and without repeats; `to_check` the first
/// [crate::deepsec::FAILED_LIMIT] of those that may go on a list. A record's
/// `filePath` is data, so each one passes the same check as a git set:
/// a plain path below [list_root], a regular file, no symbolic
/// link, not too large; others are in `left_out` with the reason, and
/// deleted ones are counted in `deleted`. `more` is 0: the cut is the
/// recipe's own careful limit, not a list git left unfinished. It reads
/// the file records itself; the recipes screen, the guidance and the
/// launch use [failed_from_summary] with a summary they already read, so
/// they agree on the cut. Only tests call this one.
pub fn failed_set(ws: &Workspace, project: &str) -> Result<SetList, String> {
    let summary = workspace::summarize_files(ws, project).map_err(|e| e.to_string())?;
    failed_from_summary(ws, project, &summary)
}

/// [failed_set] from a summary already read (no record is read again).
pub fn failed_from_summary(
    ws: &Workspace,
    project: &str,
    summary: &workspace::FileSummary,
) -> Result<SetList, String> {
    failed_in(ws, project, &list_root(ws, project)?, summary)
}

/// [failed_set] made against `root`, a folder the caller checked against
/// [list_root].
pub(super) fn failed_in(
    ws: &Workspace,
    project: &str,
    root: &Path,
    summary: &workspace::FileSummary,
) -> Result<SetList, String> {
    let names = summary.error_paths.clone();
    let counts = workspace::check_paths_in(
        ws,
        project,
        root,
        &names,
        CheckLimits::default(),
        Some(&summary.versions),
    );
    let pass: BTreeSet<&str> = counts
        .not_reviewed
        .iter()
        .chain(counts.unknown.iter().map(|(p, _)| p))
        .map(String::as_str)
        .collect();
    let why: BTreeMap<&str, String> = counts
        .refused
        .iter()
        .map(|(p, w)| (p.as_str(), w.clone()))
        .chain(
            counts
                .not_checked
                .iter()
                .map(|(p, w)| (p.as_str(), format!("not checked: {w}"))),
        )
        .collect();
    let mut to_check = Vec::new();
    let mut left_out = Vec::new();
    for n in &names {
        if let Some(u) = crate::deepsec::list_line_unfit(n.as_bytes()) {
            left_out.push((PathBuf::from(n), u.words().to_string()));
        } else if let Some(w) = why.get(n.as_str()) {
            left_out.push((PathBuf::from(n), w.clone()));
        } else if pass.contains(n.as_str()) {
            to_check.push(PathBuf::from(n));
        }
    }
    let to_check_total = to_check.len();
    to_check.truncate(crate::deepsec::FAILED_LIMIT);
    Ok(SetList {
        files: names.iter().map(PathBuf::from).collect(),
        to_check,
        more: 0,
        deleted: counts.gone,
        to_check_total,
        left_out,
    })
}

pub(super) enum Judged {
    NotReviewed,
    Unknown,
    Fine,
    Refused(String),
    NotChecked(String),
}

/// The folders of the workspace inside the code folder (relative to it):
/// the workspace folder and its data folder. Not when the workspace is the
/// code folder itself (then only its data folder).
pub(super) fn own_folders(ws: &Workspace, root: &Path) -> Vec<PathBuf> {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let root = canon(root);
    [&ws.dir, &ws.data_root]
        .into_iter()
        .filter_map(|d| canon(d).strip_prefix(&root).ok().map(Path::to_path_buf))
        .filter(|rel| !rel.as_os_str().is_empty())
        .collect()
}

/// The counts each reminder of the advice shows, by reminder id, for tests
/// and for the hints list (which lists the files of a counted reminder).
pub fn set_of_reminder<'a>(g: &'a Guidance, reminder_id: &str) -> Option<&'a SetList> {
    match reminder_id {
        advice::REMINDER_UNCOMMITTED => g.files.uncommitted.as_ref(),
        advice::REMINDER_STAGED => g.files.staged.as_ref(),
        advice::REMINDER_UNPUSHED => g.files.unpushed.as_ref(),
        advice::REMINDER_BRANCH => g.files.branch.as_ref(),
        _ => None,
    }
}
