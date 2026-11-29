//! The glue of the "what now" guidance: one background job gathers the
//! facts of the current project and turns them into [Guidance] (the advice
//! of [crate::advice] plus the exact file sets a recipe passes to deepsec).
//!
//! Order of the job ([gather]):
//! 1. Workspace facts (cheap): setup state and lock, run records with their
//!    liveness, file records. The first [Update] carries the advice from
//!    them, so Home shows the next step at once.
//! 2. Trust ([crate::trust], store in the tool's config folder, the same
//!    folder as the presets, `Ctx::presets_dir`): only for a trusted project
//!    root whose repository kept its identity does the job go on. Untrusted,
//!    changed or unreadable trust: no git command runs at all.
//! 3. Git facts ([crate::gitfacts]) and the content check of every file set
//!    ([crate::workspace::check_paths], with its default caps). The second
//!    [Update] refines the reminders.
//!
//! The job never runs on the interface thread. Each request carries a
//! generation number; the screen keeps the newest one it asked for and drops
//! an update of an older request (the project changed, Home was entered
//! again, a run ended).
//!
//! # Which files a check passes (decision)
//!
//! A recipe that checks a file set passes [SetList::to_check]: the files of
//! the set that are *not known to be reviewed in their current version*:
//! changed since their review, never reviewed, without a record, and those
//! that could not be judged (limits, unreadable, scanned again, a name that
//! is not UTF-8). Files reviewed in their current version, files deepsec
//! skips by default and deleted files are left out. The reminder's count is
//! `to_check.len()`, and its words name both parts ("4 not reviewed in their
//! current version, 1 may have changed since its last review"). Passing every changed file would pay
//! again for files deepsec already reviewed in this exact version.
//!
//! When git listed only part of a set (more files than
//! [crate::gitfacts::Options::max_files]), [SetList::complete] is false, the
//! review of that set is "cannot tell" and a recipe must not run on it.
//!
//! # Rules the advice cannot know (handled here)
//!
//! - A setup stopped on purpose after the coverage phase (`init` or `setup`
//!   with `--through coverage`, the first-audit and continue-setup recipes)
//!   is recorded by deepsec only as: every phase through `coverage`
//!   complete, no `process` entry, no `lastError`, nothing running (cli.mjs
//!   2.3.16 line 77308: `if (options.through === "coverage") return
//!   workflowResult(state, "coverage", coverage);` returns before
//!   `runPhase(state, reporter, "process", …)` writes the process
//!   checkpoint; `workflowResult` writes nothing to setup-state.json). That
//!   state reads as "setup done, files wait" ([setup_fact]): the setup step
//!   is skipped and the waiting-files rule names the review. A duration
//!   limit that fires right before that line (77307) leaves the same file; the
//!   advice is then the same review of the waiting files that setup would
//!   run.
//! - A run or setup started by another copy of the tool, by deepsec in a
//!   plain shell or by CI on this machine counts as running: liveness comes
//!   from the pid in the run record or the setup lock
//!   ([crate::app::launch::run_life]: the pid exists and is a deepsec
//!   process), not from this app's own children. A record from another host
//!   counts as running. The process outranks its record while it lives:
//!   deepsec writes `error` into the record of an interrupted run before
//!   its process ends (and `done` later), so a record that says `error`
//!   counts as running while its process lives and as ended once it is gone
//!   ([advice::run_facts], [crate::workspace::FileSummary::counts], the
//!   resume check and the project picker's words follow the same rule).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use super::ctx::Ctx;
use super::launch::{RunLife, run_life};
use super::screen::Action;
use crate::advice::{
    self, Advice, BranchVsDefault, Fact, Facts, GitSummary, Life, ProjectFacts, ReviewTally,
    SetupFact, Uncommitted, Upstream, WorkspaceFacts,
};
use crate::gitfacts::{self, NotAvailable};
use crate::trust::{TrustState, TrustStore};
use crate::workspace::{
    self, CheckLimits, RunRecord, SetupPhase, SetupProgress, SetupRead, SetupStop, Severity,
    Workspace,
};

// The concerns of the job, one file each. read_git, trust_of, set_trust
// and set_now stay in this file.
mod facts;
mod liveness;
mod request;
mod root;
mod sets;
pub mod watch;

pub use facts::setup_fact;
use facts::{fill_list_now, project_facts};
pub use liveness::{STALE_LOCK_SECS, life_of, now_secs};
pub use request::{Gather, Request, Update};
use root::checked_root;
pub use root::{list_root, request_root};
pub use sets::{FileSets, SetList, failed_from_summary, set_of_reminder};
use sets::{Judged, failed_in, own_folders};

/// Where git hints stand for the current project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitHints {
    /// There is no code folder to read (no workspace, no project, or its
    /// folder is not known).
    NoFolder,
    /// The user has not trusted this code folder.
    Off,
    /// The folder was trusted, but the repository there is not the one that
    /// was trusted (replaced, created or removed since). Hints are off until
    /// the user trusts it again.
    Changed,
    /// Trusted; git facts are being read.
    Loading,
    /// Trusted; git facts were read (each may still be unknown).
    Read,
    /// The list of trusted folders cannot be used; hints are off.
    Failed(String),
}

/// What Home shows and what recipes take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Guidance {
    pub advice: Advice,
    pub files: FileSets,
    /// When the facts were read.
    pub at: SystemTime,
    /// The project these facts are about.
    pub project: Option<String>,
    /// Its code folder (project.json rootPath), as given.
    pub root: Option<PathBuf>,
    /// The git folder found at the code folder without running git (the one
    /// trust is bound to); `None` when there is none or no folder.
    pub repo: Option<PathBuf>,
    pub git: GitHints,
    /// What these facts were read from, for the cheap change check of a
    /// screen's refresh ([watch]).
    pub stamp: watch::Stamp,
}

/// The trust store's folder: the tool's config folder, where the presets
/// live (injected through `Ctx::presets_dir`, so tests use a temp folder).
pub fn trust_dir(ctx: &Ctx) -> Result<PathBuf, String> {
    ctx.presets_dir().map_err(|e| e.to_string())
}

/// The background job for a request: sends one or two [Update]s.
pub fn job(req: Request) -> Action {
    Action::spawn(move |r| gather(&req, |u| r.send(u)))
}

/// Gathers the guidance for a request: the workspace stage first, then,
/// only for a trusted code folder, git and the content check. `send`
/// returns false when nobody listens any more; the job stops then.
pub fn gather(req: &Request, mut send: impl FnMut(Update) -> bool) {
    let keep_going = || req.current();
    // Taken before anything is read: a change during the reading shows
    // at the next look.
    let mut stamp = watch::Stamp::before(req);
    let mut summary = None;
    let workspace = match &req.workspace {
        Some(ws) => {
            let project = match req.project.as_deref() {
                Some(id) => match project_facts(ws, id, &keep_going) {
                    Some((p, s, lives)) => {
                        summary = s;
                        stamp.set_lives(lives);
                        Some(p)
                    }
                    // Superseded: nobody wants this result.
                    None => return,
                },
                None => None,
            };
            Some(WorkspaceFacts { project })
        }
        None => None,
    };
    let mut workspace = workspace;
    if let (Some(ws), Some(id), Some(WorkspaceFacts { project: Some(p) }), Some(sum)) =
        (&req.workspace, &req.project, workspace.as_mut(), &summary)
    {
        // A stopped re-check of the failed files: how many it would pass now.
        fill_list_now(p, |set| {
            (set == crate::deepsec::FileSet::Failed)
                .then(|| {
                    failed_from_summary(ws, id, sum)
                        .ok()
                        .map(|s| s.to_check_total)
                })
                .flatten()
        });
    }
    let (hints, repo) = match (&req.root, &workspace) {
        (Some(root), Some(WorkspaceFacts { project: Some(_) })) => trust_of(req, root),
        _ => (GitHints::NoFolder, None),
    };
    let mut facts = Facts {
        deepsec_found: req.deepsec_found,
        workspace,
        git_trusted: hints == GitHints::Loading,
        git: None,
    };
    let first = guidance(
        req,
        &facts,
        FileSets::default(),
        repo.clone(),
        hints.clone(),
        stamp.clone(),
    );
    if !send(Update {
        generation: req.generation,
        guidance: first,
    }) || hints != GitHints::Loading
        || !req.current()
    {
        return;
    }
    let (Some(ws), Some(id), Some(root)) = (&req.workspace, &req.project, &req.root) else {
        return;
    };
    let versions = summary.as_ref().map(|s| &s.versions);
    let (git, files, tracked) = match checked_root(ws, id, root) {
        Ok(root) => match read_git(req, ws, id, root, versions) {
            Ok(read) => read,
            // A stopped reading (trust withdrawn, another project, a newer
            // request, the screen gone): nothing of it is shown.
            Err(Stopped(_)) => return,
        },
        Err(why) => (Fact::Unknown(why), FileSets::default(), None),
    };
    if !req.current() {
        return;
    }
    facts.git = Some(git);
    if let Some(WorkspaceFacts { project: Some(p) }) = facts.workspace.as_mut() {
        fill_list_now(p, |set| files.get(set).map(|s| s.to_check_total));
    }
    stamp.set_listed(root, &files, tracked);
    let last = guidance(req, &facts, files, repo, GitHints::Read, stamp);
    send(Update {
        generation: req.generation,
        guidance: last,
    });
}

fn guidance(
    req: &Request,
    facts: &Facts,
    files: FileSets,
    repo: Option<PathBuf>,
    git: GitHints,
    stamp: watch::Stamp,
) -> Guidance {
    let mut advice = advice::advise(facts);
    // The advice offers git hints in one line; say why they are off when
    // the reason is not "never turned on".
    let why = match &git {
        GitHints::Changed => Some(
            "Git hints are off: the repository in the code folder changed since you trusted it. Turn them on again only if you trust it".to_string(),
        ),
        GitHints::Failed(e) => Some(format!(
            "Git hints are off: the list of trusted folders cannot be used ({e})"
        )),
        GitHints::NoFolder => {
            // No code folder: no line offers what cannot work.
            advice
                .reminders
                .retain(|r| r.id != advice::REMINDER_GIT_HINTS_OFF);
            None
        }
        _ => None,
    };
    if let Some(words) = why {
        for r in &mut advice.reminders {
            if r.id == advice::REMINDER_GIT_HINTS_OFF {
                r.words = words.clone();
            }
        }
    }
    Guidance {
        advice,
        files,
        at: SystemTime::now(),
        project: req.project.clone(),
        root: req.root.clone(),
        repo,
        git,
        stamp,
    }
}

/// Trust of the code folder, and the git folder it holds (found without
/// running git).
fn trust_of(req: &Request, root: &Path) -> (GitHints, Option<PathBuf>) {
    if !root.is_dir() {
        // A code folder that is gone or unreadable has nothing to read.
        return (GitHints::NoFolder, None);
    }
    let repo = crate::trust::repository_identity(root)
        .ok()
        .flatten()
        .map(|i| PathBuf::from(i.git_dir));
    let dir = match &req.trust_dir {
        Ok(d) => d,
        Err(e) => return (GitHints::Failed(e.clone()), repo),
    };
    let hints = match TrustStore::new(dir).check(root) {
        Ok(TrustState::Trusted(_)) => GitHints::Loading,
        Ok(TrustState::NotTrusted) => GitHints::Off,
        Ok(TrustState::RepositoryChanged { .. }) => GitHints::Changed,
        Err(e) => GitHints::Failed(e.to_string()),
    };
    (hints, repo)
}

/// Turn git hints on (trust the code folder with the repository it holds
/// now) or off (forget it). Blocking (the store's lock): call it from a job.
pub fn set_trust(dir: &Path, root: &Path, on: bool) -> Result<(), String> {
    let store = TrustStore::new(dir);
    if on {
        store.trust(root).map(|_| ()).map_err(|e| e.to_string())
    } else {
        store.forget(root).map(|_| ()).map_err(|e| e.to_string())
    }
}

fn not_available(e: &NotAvailable) -> String {
    e.to_string()
}

fn refname_short(r: &std::ffi::OsStr) -> String {
    let s = r.to_string_lossy();
    s.strip_prefix("refs/remotes/")
        .or_else(|| s.strip_prefix("refs/heads/"))
        .unwrap_or(&s)
        .to_string()
}

/// The content check's limits ([CheckLimits::default]; tests set a small
/// window through [tests::set_check_window]).
fn check_limits() -> CheckLimits {
    #[cfg(test)]
    if let Some(n) = tests::check_window() {
        return CheckLimits {
            max_files: n,
            ..CheckLimits::default()
        };
    }
    CheckLimits::default()
}

/// A git reading stopped by its cancel signal, with why.
struct Stopped(String);

/// The cancel signal of a reading for a request (module docs of
/// [crate::gitfacts::Cancel]): given when a newer request supersedes this
/// one (another project, Home entered again, hints turned off, the screen
/// gone: [Gather]), and found before each command when the trust store no
/// longer holds this very grant.
fn cancel_for(req: &Request, root: &Path, grant: &crate::trust::TrustEntry) -> gitfacts::Cancel {
    let latest = req.latest.clone().map(|l| (l, req.generation));
    let check: Option<gitfacts::Check> = req.trust_dir.as_ref().ok().map(|dir| {
        let (dir, root, grant) = (dir.clone(), root.to_path_buf(), grant.clone());
        Box::new(move || match TrustStore::new(&dir).check(&root) {
            Ok(TrustState::Trusted(e)) if e == grant => Ok(()),
            Ok(TrustState::Trusted(_)) => {
                Err("git hints were turned on again for this folder".to_string())
            }
            Ok(TrustState::NotTrusted) => Err("git hints were turned off for this project".into()),
            Ok(TrustState::RepositoryChanged { .. }) => {
                Err("the repository in the code folder changed since you trusted it".into())
            }
            Err(e) => Err(format!("the list of trusted folders cannot be used ({e})")),
        }) as gitfacts::Check
    });
    gitfacts::Cancel::with(latest, check)
}

/// Every tracked file of the code folder (relative to it), for the
/// refresh's work tree stamp ([watch]); None when git was not read, the
/// index could not be listed or it holds more than
/// [crate::gitfacts::TRACKED_CAP] files.
type Tracked = Option<Arc<Vec<PathBuf>>>;

/// The git of a PATH and an environment, located and its version asked
/// once per session (final check item 2): a git new enough is kept, and so
/// is the answer that it is too old, so an older git is asked for its
/// version once and runs no other command. Not kept: git not found (no
/// command ran) and a version that could not be read (asked again at the
/// next reading).
fn located(
    path_env: Option<&std::ffi::OsStr>,
    env: Option<&Vec<(std::ffi::OsString, std::ffi::OsString)>>,
) -> Result<gitfacts::Reader, String> {
    type Key = (
        Option<std::ffi::OsString>,
        Option<Vec<(std::ffi::OsString, std::ffi::OsString)>>,
    );
    static SEEN: std::sync::Mutex<BTreeMap<Key, Result<gitfacts::Reader, String>>> =
        std::sync::Mutex::new(BTreeMap::new());
    let key = (path_env.map(std::ffi::OsStr::to_os_string), env.cloned());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = seen.get(&key) {
        return r.clone();
    }
    let opts = gitfacts::Options::default();
    let found = match env {
        Some(env) => gitfacts::Reader::with_env(path_env, env.clone(), opts),
        None => gitfacts::Reader::new(path_env, opts),
    };
    let kept = match found {
        Ok(r) => Ok(r),
        Err(e @ gitfacts::LocateError::TooOld { .. }) => Err(e.to_string()),
        Err(e) => return Err(e.to_string()),
    };
    seen.insert(key, kept.clone());
    kept
}

/// The trust grant of the code folder as saved, looked up now: the reader
/// compares what git reports with it, not with a fresh look at the folder.
/// Err: why git does not run there.
fn grant_of(req: &Request, root: &Path) -> Result<crate::trust::TrustEntry, String> {
    let dir = req
        .trust_dir
        .as_ref()
        .map_err(|e| format!("the list of trusted folders cannot be used ({e})"))?;
    match TrustStore::new(dir).check(root) {
        Ok(TrustState::Trusted(entry)) => Ok(entry),
        Ok(TrustState::NotTrusted) => Err("git hints are off for this project".into()),
        Ok(TrustState::RepositoryChanged { .. }) => {
            Err("the repository in the code folder changed since you trusted it".into())
        }
        Err(e) => Err(format!("the list of trusted folders cannot be used ({e})")),
    }
}

/// The worktrees of the repository that holds the request's code folder
/// (`git worktree list` through [gitfacts::Reader::worktrees_granted]),
/// only with git hints on for that folder: untrusted, changed or unusable
/// trust runs no git and says why, naming the key that turns hints on.
/// Blocking: call it from a job, or from a launch check.
pub fn worktrees_now(req: &Request) -> Result<gitfacts::Worktrees, String> {
    let root = req
        .root
        .as_deref()
        .ok_or("the project has no code folder")?;
    let turn_on = "; turn them on with t on Home";
    match trust_of(req, root).0 {
        GitHints::Loading | GitHints::Read => {}
        GitHints::NoFolder => return Err("the code folder of the project is missing".into()),
        GitHints::Off => return Err(format!("git hints are off for this project{turn_on}")),
        GitHints::Changed => {
            return Err(
                "the repository in the code folder changed since you trusted it; turn git hints on again with t on Home".into(),
            );
        }
        GitHints::Failed(e) => {
            return Err(format!("the list of trusted folders cannot be used ({e})"));
        }
    }
    let reader = located(req.path_env.as_deref(), req.git_env.as_ref())?;
    let grant = grant_of(req, root)?;
    let cancel = cancel_for(req, root, &grant);
    reader
        .worktrees_granted(&grant, &cancel)
        .map_err(|e| not_available(&e))
}

/// Reads git and checks the files of every set against the records; also
/// the tracked files ([Tracked]).
/// Err: the reading was stopped by its cancel signal ([cancel_for]).
fn read_git(
    req: &Request,
    ws: &Workspace,
    id: &str,
    root: &Path,
    versions: Option<&BTreeMap<String, Result<workspace::RecordVersion, String>>>,
) -> Result<(Fact<GitSummary>, FileSets, Tracked), Stopped> {
    let reader = located(req.path_env.as_deref(), req.git_env.as_ref());
    use crate::deepsec::FileSet as Set;
    const ALL: [Set; 4] = [Set::Uncommitted, Set::Staged, Set::Unpushed, Set::Branch];
    let none_listed = |why: String| {
        let mut sets = FileSets::default();
        sets.unlisted(&ALL, &why);
        Ok((Fact::Unknown(why), sets, None))
    };
    let reader = match reader {
        Ok(r) => r,
        Err(e) => return none_listed(e),
    };
    let grant = match grant_of(req, root) {
        Ok(g) => g,
        Err(e) => return none_listed(e),
    };
    let cancel = cancel_for(req, root, &grant);
    let f = reader.read_granted(&grant, &cancel);
    if let Err(NotAvailable::Cancelled { why }) = &f.repo {
        return Err(Stopped(why.clone()));
    }
    if let Err(e) = &f.repo {
        return none_listed(not_available(e));
    }
    // One content check over every listed file of every set.
    let mut all: BTreeSet<&PathBuf> = BTreeSet::new();
    for s in [
        &f.staged,
        &f.unstaged,
        &f.untracked,
        &f.ahead_of_upstream,
        &f.since_default_base,
    ]
    .into_iter()
    .flatten()
    {
        all.extend(&s.files);
    }
    // The workspace's own files inside the code folder are not code
    // changes (its config, lockfile and package files). They are taken
    // out before any count is made (the headline, the breakdown and the
    // list count one set), and before the content check, so they never
    // take its window from a real source file.
    let own = own_folders(ws, root);
    let is_own = |p: &Path| own.iter().any(|o| p.starts_with(o));
    let names: Vec<String> = all
        .iter()
        .filter(|p| !is_own(p))
        .filter_map(|p| p.to_str().map(str::to_string))
        .collect();
    let counts = workspace::check_paths_in(ws, id, root, &names, check_limits(), versions);
    let not_reviewed: BTreeSet<&str> = counts.not_reviewed.iter().map(String::as_str).collect();
    let unknown: BTreeSet<&str> = counts.unknown.iter().map(|(p, _)| p.as_str()).collect();
    let refused: BTreeMap<&str, &str> = counts
        .refused
        .iter()
        .map(|(p, w)| (p.as_str(), w.as_str()))
        .collect();
    let not_checked: BTreeMap<&str, &str> = counts
        .not_checked
        .iter()
        .map(|(p, w)| (p.as_str(), w.as_str()))
        .collect();
    // The two questions of the module docs: may the name go on a list
    // (deepsec reads it back as the same path, the file is a plain regular
    // file inside the project), then was it reviewed.
    let judge = |p: &Path| -> Judged {
        let bytes = p.as_os_str().as_encoded_bytes();
        if let Some(u) = crate::deepsec::list_line_unfit(bytes) {
            return Judged::Refused(u.words().to_string());
        }
        let Some(s) = p.to_str() else {
            return Judged::Refused(crate::deepsec::Unfit::NotUtf8.words().to_string());
        };
        if let Some(w) = refused.get(s) {
            return Judged::Refused((*w).to_string());
        }
        if let Some(w) = not_checked.get(s) {
            return Judged::NotChecked(format!("not checked: {w}"));
        }
        if not_reviewed.contains(s) {
            Judged::NotReviewed
        } else if workspace::deepsec_skips_path(s) {
            // The content check counted it as skipped (only a plain path,
            // which a refused one is not, gets this far).
            Judged::Skipped
        } else if unknown.contains(s) {
            Judged::Unknown
        } else {
            Judged::Fine
        }
    };
    // The files of one git list that are counted: not the workspace's own.
    let counted = |s: &gitfacts::FileSet| s.files.iter().filter(|p| !is_own(p)).count() + s.more;
    let build = |files: Vec<PathBuf>, more: usize, deleted: usize| -> (SetList, advice::FileSet) {
        let before = files.len();
        let mut files: Vec<PathBuf> = files.into_iter().filter(|p| !is_own(p)).collect();
        let workspace = before - files.len();
        // A stable order (byte order of the names), so that the cut at
        // the limit takes the same files until they are reviewed.
        files.sort_by(|a, b| {
            a.as_os_str()
                .as_encoded_bytes()
                .cmp(b.as_os_str().as_encoded_bytes())
        });
        files.dedup();
        let mut tally = ReviewTally::default();
        let mut candidates = Vec::new();
        let mut left_out = Vec::new();
        for p in &files {
            match judge(p) {
                Judged::NotReviewed => tally.not_reviewed += 1,
                Judged::Unknown => tally.unknown += 1,
                Judged::Fine => {
                    tally.reviewed += 1;
                    continue;
                }
                Judged::Skipped => {
                    tally.skipped += 1;
                    continue;
                }
                Judged::Refused(why) => {
                    tally.left_out += 1;
                    left_out.push((p.clone(), why));
                    continue;
                }
                Judged::NotChecked(why) => {
                    tally.not_checked += 1;
                    left_out.push((p.clone(), why));
                    continue;
                }
            }
            candidates.push(p.clone());
        }
        let n = files.len() + more;
        let review = if more > 0 {
            Fact::Unknown(format!(
                "more than {} files; too many to check",
                files.len()
            ))
        } else {
            Fact::Known(tally)
        };
        let to_check_total = candidates.len();
        candidates.truncate(crate::deepsec::FAILED_LIMIT);
        (
            SetList {
                files,
                to_check: candidates,
                more,
                deleted,
                to_check_total,
                left_out,
            },
            advice::FileSet {
                files: n,
                review,
                complete: more == 0,
                workspace,
            },
        )
    };
    let mut sets = FileSets::default();
    // Each set from its own facts: the staged set needs only the staged
    // probe, so a failed unstaged or untracked probe does not drop it.
    let staged = match &f.staged {
        Ok(st) => {
            let (staged_list, staged_set) = build(st.files.clone(), st.more, st.deleted);
            sets.staged = Some(staged_list);
            Fact::Known(staged_set)
        }
        Err(e) => {
            let why = not_available(e);
            sets.unlisted(&[Set::Staged], &why);
            Fact::Unknown(why)
        }
    };
    let uncommitted = match (&f.staged, &f.unstaged, &f.untracked) {
        (Ok(st), Ok(un), Ok(new)) => {
            let union: BTreeSet<PathBuf> = st
                .files
                .iter()
                .chain(&un.files)
                .chain(&new.files)
                .cloned()
                .collect();
            let (list, set) = build(
                union.into_iter().collect(),
                st.more + un.more + new.more,
                st.deleted + un.deleted,
            );
            sets.uncommitted = Some(list);
            Fact::Known(Uncommitted {
                staged: counted(st),
                unstaged: counted(un),
                new: counted(new),
                set,
            })
        }
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
            let why = not_available(e);
            sets.unlisted(&[Set::Uncommitted], &why);
            Fact::Unknown(why)
        }
    };
    if let Err(e) = &f.upstream {
        sets.unlisted(&[Set::Unpushed], &not_available(e));
    }
    let upstream = match &f.upstream {
        Err(NotAvailable::NoRemote) => Upstream::NoRemote,
        Err(NotAvailable::NoUpstream) => Upstream::NoUpstream,
        Err(e) => Upstream::Unknown(not_available(e)),
        Ok(t) => match (&t.counts, &f.ahead_of_upstream) {
            (Ok(ab), Ok(s)) => {
                let (list, set) = build(s.files.clone(), s.more, s.deleted);
                sets.unpushed = Some(list);
                Upstream::Known {
                    name: refname_short(&t.refname),
                    ahead: ab.ahead as usize,
                    behind: Some(ab.behind as usize),
                    set,
                }
            }
            // The counts without the files (a split index): show what is
            // known and why the files are not listed.
            (Ok(ab), Err(e)) => {
                sets.unlisted(&[Set::Unpushed], &not_available(e));
                Upstream::Counted {
                    name: refname_short(&t.refname),
                    ahead: ab.ahead as usize,
                    behind: Some(ab.behind as usize),
                    why: not_available(e),
                }
            }
            (Err(e), _) => {
                sets.unlisted(&[Set::Unpushed], &not_available(e));
                Upstream::Unknown(not_available(e))
            }
        },
    };
    let on_default = |t: &gitfacts::Tracking| match &f.head {
        Ok(gitfacts::Head::Branch { name, .. }) => refname_short(&t.refname)
            .strip_prefix("origin/")
            .is_some_and(|d| d.as_bytes() == name.as_encoded_bytes()),
        _ => false,
    };
    if let Err(e) = &f.default_branch {
        sets.unlisted(&[Set::Branch], &not_available(e));
    }
    let branch = match &f.default_branch {
        Err(NotAvailable::NoOrigin | NotAvailable::NoOriginHead | NotAvailable::NoRemote) => {
            BranchVsDefault::NoDefault
        }
        Err(e) => BranchVsDefault::Unknown(not_available(e)),
        Ok(t) if on_default(t) => {
            sets.unlisted(
                &[Set::Branch],
                &format!(
                    "this is the default branch, so there is nothing to compare (a pull request compares a branch with {}); switch to the branch you want to check",
                    refname_short(&t.refname)
                ),
            );
            BranchVsDefault::OnDefault
        }
        Ok(t) => match (&t.counts, &f.since_default_base) {
            (Ok(ab), Ok(s)) => {
                let (list, set) = build(s.files.clone(), s.more, s.deleted);
                sets.branch = Some(list);
                BranchVsDefault::Known {
                    default_name: refname_short(&t.refname),
                    ahead: ab.ahead as usize,
                    behind: Some(ab.behind as usize),
                    set,
                }
            }
            (Ok(ab), Err(e)) => {
                sets.unlisted(&[Set::Branch], &not_available(e));
                BranchVsDefault::Counted {
                    default_name: refname_short(&t.refname),
                    ahead: ab.ahead as usize,
                    behind: Some(ab.behind as usize),
                    why: not_available(e),
                }
            }
            (Err(e), _) => {
                sets.unlisted(&[Set::Branch], &not_available(e));
                BranchVsDefault::Unknown(not_available(e))
            }
        },
    };
    let tracked = match &f.tracked {
        Ok(t) if t.more == 0 => Some(Arc::new(t.files.clone())),
        _ => None,
    };
    Ok((
        Fact::Known(GitSummary {
            uncommitted,
            staged,
            upstream,
            branch,
        }),
        sets,
        tracked,
    ))
}

/// The file set of a recipe, read again now (at launch): the failed files
/// from the workspace, or a git set from a fresh git read. Git is read only
/// for a code folder the user trusts whose repository kept its identity
/// (the same rule as [gather]); otherwise this says why not. Blocking.
pub fn set_now(req: &Request, set: crate::deepsec::FileSet) -> Result<SetList, String> {
    use crate::deepsec::FileSet as F;
    let ws = req
        .workspace
        .as_ref()
        .ok_or("there is no deepsec workspace")?;
    let id = req.project.as_deref().ok_or("no project is chosen")?;
    if set == F::Failed {
        // The folder the launch passes as --root, checked against the one
        // deepsec reads the project in, like a git set: the list is made and launched against one folder.
        let root = req
            .root
            .as_deref()
            .ok_or("the project has no code folder")?;
        let root = checked_root(ws, id, root)?;
        let summary = workspace::summarize_files(ws, id).map_err(|e| e.to_string())?;
        return failed_in(ws, id, root, &summary);
    }
    let root = req
        .root
        .as_deref()
        .ok_or("the project has no code folder")?;
    match trust_of(req, root).0 {
        GitHints::Loading => {}
        GitHints::NoFolder => return Err("the code folder of the project is missing".into()),
        GitHints::Off => {
            return Err("git hints are off for this project; turn them on with t on Home".into());
        }
        GitHints::Changed => {
            return Err(
                "the repository in the code folder changed since you trusted it; turn git hints on again with t on Home".into(),
            );
        }
        GitHints::Failed(e) => {
            return Err(format!("the list of trusted folders cannot be used ({e})"));
        }
        GitHints::Read => {}
    }
    let root = checked_root(ws, id, root)?;
    let (git, sets, _) = read_git(req, ws, id, root, None).map_err(|Stopped(why)| {
        format!("git could not list these files (the git reading was stopped: {why})")
    })?;
    match sets.get(set) {
        Some(s) => Ok(s.clone()),
        // The reason recorded for this set, else the reading's.
        None => Err(match (sets.why_unlisted(set), git) {
            (Some(why), _) => format!("git could not list these files ({why})"),
            (None, Fact::Unknown(e)) => format!("git could not list these files ({e})"),
            (None, Fact::Known(_)) => "git could not list these files".to_string(),
        }),
    }
}

/// Opens what a step or reminder names: a recipe
/// (`screens::recipes::open_recipe`) or a screen by its id
/// (`advice::SCREEN_*`). Screens that need a workspace show the
/// no-workspace screen without one.
pub fn activate(answer: advice::Answer, g: &Guidance, ctx: &Ctx) -> Action {
    use super::screens::{self, error::ErrorScreen};
    use crate::deepsec::CommandId;
    let needs_ws = || Action::Push(Box::new(ErrorScreen::no_workspace(ctx, false)));
    match answer {
        advice::Answer::Recipe(id) => screens::recipes::open_recipe(id, g, ctx),
        advice::Answer::Screen(advice::SCREEN_GUIDE) => {
            Action::Push(Box::new(screens::guide::GuideScreen::new(ctx)))
        }
        advice::Answer::Screen(advice::SCREEN_GUIDE_SETUP) => Action::Push(Box::new(
            screens::guide::GuideScreen::at_section(ctx, screens::guide::SETUP_SECTION),
        )),
        advice::Answer::Screen(advice::SCREEN_PAST_RUNS) if ctx.workspace.is_some() => {
            Action::Push(Box::new(screens::runs::RunsScreen::new(ctx)))
        }
        advice::Answer::Screen(advice::SCREEN_FINDINGS) if ctx.workspace.is_some() => {
            Action::Push(Box::new(screens::findings::FindingsScreen::new(ctx)))
        }
        advice::Answer::Screen(advice::SCREEN_FINDINGS_SERIOUS) if ctx.workspace.is_some() => {
            Action::Push(Box::new(screens::findings::FindingsScreen::open_serious(
                ctx,
            )))
        }
        advice::Answer::Screen(
            advice::SCREEN_PAST_RUNS | advice::SCREEN_FINDINGS | advice::SCREEN_FINDINGS_SERIOUS,
        ) => needs_ws(),
        advice::Answer::Screen(advice::SCREEN_STATUS) => {
            screens::start_command(CommandId::Status, ctx)
        }
        advice::Answer::Screen(advice::SCREEN_SCAN) => screens::start_command(CommandId::Scan, ctx),
        advice::Answer::Screen(advice::SCREEN_INIT_PROJECT) => {
            screens::start_command(CommandId::InitProject, ctx)
        }
        advice::Answer::Screen(advice::SCREEN_TRUST_GIT) => {
            match screens::hints::TrustDialog::for_guidance(g) {
                Some(d) => Action::Push(Box::new(d)),
                None => Action::err("This project has no code folder to read with git."),
            }
        }
        advice::Answer::Screen(other) => {
            Action::err(format!("deepsec-tui has no screen named {other:?} yet."))
        }
    }
}

#[cfg(test)]
mod tests;
