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
//!   counts as running.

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

    fn unlisted(&mut self, sets: &[crate::deepsec::FileSet], why: &str) {
        for s in sets {
            self.unlisted.push((*s, why.to_string()));
        }
    }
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
}

/// One result of [gather]; `generation` is the request's generation.
#[derive(Clone, Debug)]
pub struct Update {
    pub generation: u64,
    pub guidance: Guidance,
}

/// Everything the job needs, taken from the context on the interface
/// thread.
#[derive(Clone, Debug)]
pub struct Request {
    pub generation: u64,
    pub deepsec_found: bool,
    pub workspace: Option<Workspace>,
    pub project: Option<String>,
    pub root: Option<PathBuf>,
    /// The tool's config folder (the trust store's folder), or why there is
    /// none.
    pub trust_dir: Result<PathBuf, String>,
    pub path_env: Option<OsString>,
    /// The variables git's environment is built from (HOME,
    /// XDG_CONFIG_HOME); None: this process's own. Tests set it.
    pub git_env: Option<Vec<(OsString, OsString)>>,
    /// The newest generation the screen asked for. When it is set and no
    /// longer this request's generation, the job is superseded and stops
    /// between records. `None`: never superseded.
    pub latest: Option<Arc<AtomicU64>>,
}

impl Request {
    /// A request for the current project of ctx.
    pub fn new(ctx: &Ctx, generation: u64) -> Request {
        // The folder deepsec reads (list_root), else the one the project
        // summary names (trust and the git facts then say why not).
        let root = match (&ctx.workspace, &ctx.project) {
            (Some(ws), Some(id)) => list_root(ws, id).ok(),
            _ => None,
        }
        .or_else(|| ctx.project_summary().and_then(|p| p.root_path.clone()));
        Request::for_project(ctx, generation, ctx.project.clone(), root)
    }

    /// A request for a given project and code folder (a project chosen
    /// before ctx knows it).
    pub fn for_project(
        ctx: &Ctx,
        generation: u64,
        project: Option<String>,
        root: Option<PathBuf>,
    ) -> Request {
        Request {
            generation,
            deepsec_found: ctx.program_found(),
            workspace: ctx.workspace.clone(),
            project: None,
            root: None,
            trust_dir: trust_dir(ctx),
            path_env: ctx.path_env.clone(),
            git_env: None,
            latest: None,
        }
        .with_project(project, root)
    }

    /// The same request, superseded once `latest` holds another generation.
    pub fn with_latest(mut self, latest: Arc<AtomicU64>) -> Request {
        self.latest = Some(latest);
        self
    }

    /// Whether this request is still the newest one.
    fn current(&self) -> bool {
        self.latest
            .as_ref()
            .is_none_or(|l| l.load(Ordering::SeqCst) == self.generation)
    }

    /// The same request for another project; a relative code folder is
    /// taken against the workspace folder.
    pub fn with_project(mut self, project: Option<String>, root: Option<PathBuf>) -> Request {
        self.root = root.map(|r| match (&self.workspace, r.is_absolute()) {
            (Some(ws), false) => ws.dir.join(r),
            _ => r,
        });
        self.project = project;
        self
    }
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
    let mut summary = None;
    let workspace = match &req.workspace {
        Some(ws) => {
            let project = match req.project.as_deref() {
                Some(id) => match project_facts(ws, id, &keep_going) {
                    Some((p, s)) => {
                        summary = s;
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
    let (git, files) = match checked_root(ws, id, root) {
        Ok(root) => read_git(req, ws, id, root, versions),
        Err(why) => (Fact::Unknown(why), FileSets::default()),
    };
    facts.git = Some(git);
    if let Some(WorkspaceFacts { project: Some(p) }) = facts.workspace.as_mut() {
        fill_list_now(p, |set| files.get(set).map(|s| s.to_check_total));
    }
    let last = guidance(req, &facts, files, repo, GitHints::Read);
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

/// deepsec takes back the file lock of a run that is not known to be
/// dead once the lock is this old (STALE_LOCK_MS, cli.mjs 72702).
pub const STALE_LOCK_SECS: i64 = 60 * 60;

/// Whether a recorded run lives, for the advice: its process here is
/// checked ([run_life]); a run recorded on another machine cannot be, so
/// it follows deepsec's rule for taking its files back
/// (isReclaimableLock, cli.mjs 72702-72718): it is [Life::Quiet] once the
/// newest file lock it holds is [STALE_LOCK_SECS] old, or, when it holds
/// none, once its record is that old. Without the file records
/// (`summary` None) it stays [Life::Elsewhere]. `now`: seconds since the
/// epoch.
pub fn life_of(r: &RunRecord, summary: Option<&workspace::FileSummary>, now: i64) -> Life {
    match run_life(r.pid, r.hostname.as_deref()) {
        RunLife::Alive => Life::Alive,
        RunLife::Dead => Life::Dead,
        RunLife::Elsewhere(_) => {
            let Some(s) = summary else {
                return Life::Elsewhere;
            };
            let last = s
                .newest_lock_by_run
                .get(&r.run_id)
                .copied()
                .or_else(|| r.created_at.as_deref().and_then(crate::ui::time::parse_iso));
            match last {
                Some(t) if now - t >= STALE_LOCK_SECS => Life::Quiet,
                _ => Life::Elsewhere,
            }
        }
    }
}

/// Seconds since the epoch now.
pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// A stopped check of chosen files: how many files the check that makes
/// the same kind of list would pass now (`count` gives it for a recipe's
/// file set when it is known). The advice holds the re-run only while that
/// is more than none (review F4).
fn fill_list_now(p: &mut ProjectFacts, count: impl Fn(crate::deepsec::FileSet) -> Option<usize>) {
    let Fact::Known(runs) = &mut p.runs else {
        return;
    };
    let Some(advice::Interrupted::Direct {
        source, list_now, ..
    }) = runs.interrupted.as_mut()
    else {
        return;
    };
    if let advice::Rerun::Recipe(id) = advice::rerun_of(source.as_deref())
        && let Some(set) = crate::deepsec::recipe(id)
            .and_then(|r| r.file_list)
            .map(|l| l.set)
        && let Some(n) = count(set)
    {
        *list_now = Some(n);
    }
}

/// The project facts and the file summary they came from; `None` when
/// `keep_going` stopped the read.
fn project_facts(
    ws: &Workspace,
    id: &str,
    keep_going: &dyn Fn() -> bool,
) -> Option<(ProjectFacts, Option<workspace::FileSummary>)> {
    let runs = workspace::list_runs(ws, id).map(|l| l.runs);
    let summary = match workspace::summarize_files_while(ws, id, keep_going) {
        Ok(Some(s)) => Ok(s),
        Ok(None) => return None,
        Err(e) => Err(e),
    };
    let mut warnings = Vec::new();
    let setup_read = match workspace::read_setup_state(ws, id, &mut warnings) {
        Ok(r) => r,
        Err(e) => SetupRead::Unreadable(e.to_string()),
    };
    let setup_alive = workspace::read_setup_lock_pid(ws)
        .is_some_and(|pid| run_life(Some(pid), None) == RunLife::Alive);
    let setup = moved_on(
        setup_fact(&setup_read, setup_alive),
        &setup_read,
        runs.as_ref().ok().map(Vec::as_slice),
    );
    let now = now_secs();
    let (runs_fact, files, unchecked) = match (&runs, &summary) {
        (Ok(list), Ok(s)) => {
            let life = |r: &RunRecord| life_of(r, Some(s), now);
            (
                Fact::Known(advice::run_facts(list, life, Some(s))),
                Fact::Known(s.counts(list, |r| matches!(life(r), Life::Alive | Life::Elsewhere))),
                Fact::Known(s.unchecked_at_least(&Severity::High)),
            )
        }
        (Ok(list), Err(e)) => (
            Fact::Known(advice::run_facts(list, |r| life_of(r, None, now), None)),
            Fact::Unknown(e.to_string()),
            Fact::Unknown(e.to_string()),
        ),
        (Err(e), s) => (
            Fact::Unknown(e.to_string()),
            Fact::Unknown(format!("the run records cannot be read: {e}")),
            match s {
                Ok(s) => Fact::Known(s.unchecked_at_least(&Severity::High)),
                Err(e) => Fact::Unknown(e.to_string()),
            },
        ),
    };
    Some((
        ProjectFacts {
            setup,
            runs: runs_fact,
            files,
            unchecked_serious: unchecked,
        },
        summary.ok(),
    ))
}

/// The setup fact, with the rule the advice cannot know: a setup that
/// stopped on purpose after the coverage phase (`--through coverage`) is
/// done for the advice; its files wait for a review (module docs).
pub fn setup_fact(read: &SetupRead, setup_alive: bool) -> SetupFact {
    if let SetupRead::Read(state) = read
        && !setup_alive
        && state.status(&SetupPhase::Process).is_none()
        && state.progress(false)
            == (SetupProgress::Stopped {
                at: Some(SetupPhase::Process),
                why: SetupStop::NotFinished,
            })
    {
        return SetupFact::Complete;
    }
    advice::setup_fact(read, setup_alive)
}

/// A stopped setup the user has moved on from: a full scan or a process
/// run started after the stop (the time of `lastError`, else the
/// checkpoint's `updatedAt`). The files those runs left are what the
/// advice names then, not setup (review F1).
fn moved_on(fact: SetupFact, read: &SetupRead, runs: Option<&[RunRecord]>) -> SetupFact {
    let (SetupFact::Stopped { .. }, SetupRead::Read(state), Some(runs)) = (&fact, read, runs)
    else {
        return fact;
    };
    let Some(stop) = state
        .last_error
        .as_ref()
        .and_then(|e| e.at.clone())
        .or_else(|| state.updated_at.clone())
    else {
        return fact;
    };
    let later = runs.iter().any(|r| {
        (r.is_full_scan() || r.kind == Some(workspace::RunKind::Process))
            && r.created_at.as_deref().is_some_and(|t| t > stop.as_str())
    });
    if later { SetupFact::Complete } else { fact }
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

/// Reads git and checks the files of every set against the records.
fn read_git(
    req: &Request,
    ws: &Workspace,
    id: &str,
    root: &Path,
    versions: Option<&BTreeMap<String, Result<workspace::RecordVersion, String>>>,
) -> (Fact<GitSummary>, FileSets) {
    let opts = gitfacts::Options::default();
    let reader = match &req.git_env {
        Some(env) => gitfacts::Reader::with_env(req.path_env.as_deref(), env.clone(), opts),
        None => gitfacts::Reader::new(req.path_env.as_deref(), opts),
    };
    use crate::deepsec::FileSet as Set;
    const ALL: [Set; 4] = [Set::Uncommitted, Set::Staged, Set::Unpushed, Set::Branch];
    let none_listed = |why: String| {
        let mut sets = FileSets::default();
        sets.unlisted(&ALL, &why);
        (Fact::Unknown(why), sets)
    };
    let reader = match reader {
        Ok(r) => r,
        Err(e) => return none_listed(e.to_string()),
    };
    let f = reader.read(root);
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
    let names: Vec<String> = all
        .iter()
        .filter_map(|p| p.to_str().map(str::to_string))
        .collect();
    let counts = workspace::check_paths_in(ws, id, root, &names, CheckLimits::default(), versions);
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
        } else if unknown.contains(s) {
            Judged::Unknown
        } else {
            Judged::Fine
        }
    };
    // The workspace's own files inside the code folder are not code
    // changes (review P2: its config, lockfile and package files).
    let own = own_folders(ws, root);
    let build = |files: Vec<PathBuf>, more: usize, deleted: usize| -> (SetList, advice::FileSet) {
        let mut files: Vec<PathBuf> = files
            .into_iter()
            .filter(|p| !own.iter().any(|o| p.starts_with(o)))
            .collect();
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
                Judged::Fine => continue,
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
            advice::FileSet { files: n, review },
        )
    };
    let mut sets = FileSets::default();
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
            sets.staged = Some(build(st.files.clone(), st.more, st.deleted).0);
            Fact::Known(Uncommitted {
                staged: st.total(),
                unstaged: un.total(),
                new: new.total(),
                set,
            })
        }
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
            let why = not_available(e);
            sets.unlisted(&[Set::Uncommitted, Set::Staged], &why);
            Fact::Unknown(why)
        }
    };
    if let Err(e) = &f.upstream {
        sets.unlisted(&[Set::Unpushed], &not_available(e));
    }
    let upstream = match &f.upstream {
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
            (Err(e), _) | (_, Err(e)) => {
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
        Err(NotAvailable::NoOrigin | NotAvailable::NoOriginHead) => BranchVsDefault::NoDefault,
        Err(e) => BranchVsDefault::Unknown(not_available(e)),
        Ok(t) if on_default(t) => {
            sets.unlisted(
                &[Set::Branch],
                &format!(
                    "this is the default branch, so there is nothing to compare (a pull request compares a branch with {})",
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
            (Err(e), _) | (_, Err(e)) => {
                sets.unlisted(&[Set::Branch], &not_available(e));
                BranchVsDefault::Unknown(not_available(e))
            }
        },
    };
    (
        Fact::Known(GitSummary {
            uncommitted,
            upstream,
            branch,
        }),
        sets,
    )
}

/// The code folder deepsec resolves the file list of `project` against;
/// the one place that decides it, for the guidance, the recipes and the
/// launch (review item 7).
///
/// deepsec 2.3.16 picks the root of a direct-mode run in
/// resolveProjectIdForDirect (cli.mjs 74063-74081): with a project id and
/// no `--root`, a project declared in the config gets
/// `path.resolve(configDir, declared.root)` and any other one
/// `path.resolve(configDir)` (the workspace folder, not the code folder);
/// with `--root` it is `path.resolve(rootOverride)` for both. So a
/// file-list run always passes the folder this returns as `--root`: the
/// folder the list was made against and the folder deepsec reads it in
/// are then the same by construction.
///
/// The folder is the declared `root` (resolved against the config file's
/// folder) for a declared project, which is what deepsec uses without
/// `--root`, else `rootPath` of project.json (written by deepsec's
/// ensureProject, 48039-48055). An error says why the folder cannot be
/// shown: the config names the project with a root that is not plain text,
/// the config cannot be read to tell whether the project is declared, or
/// the project has no code folder.
pub fn list_root(ws: &Workspace, project: &str) -> Result<PathBuf, String> {
    if let Some(config) = &ws.config_file {
        let text = std::fs::read_to_string(config).map_err(|e| {
            format!(
                "the workspace config {} cannot be read ({e})",
                config.display()
            )
        })?;
        let scan = workspace::scan_config_projects(&text);
        let config_dir = config.parent().unwrap_or(&ws.dir);
        match scan.projects.iter().find(|p| p.id == project) {
            Some(d) => {
                return match &d.root {
                    Some(r) => Ok(resolve(&resolve(&ws.dir, config_dir), Path::new(r))),
                    None => Err(format!(
                        "the workspace config gives project {project:?} a root that is not plain text, so deepsec-tui cannot tell which folder deepsec reads"
                    )),
                };
            }
            None if !scan.problems.is_empty() => {
                return Err(format!(
                    "the workspace config cannot be read well enough to tell whether it declares project {project:?} ({})",
                    scan.problems.join("; ")
                ));
            }
            None => {}
        }
    }
    let path = ws
        .project_data_dir(project)
        .map_err(|e| e.to_string())?
        .join("project.json");
    let bytes = workspace::read_record(&ws.data_root, &path).map_err(|e| {
        format!(
            "the project's code folder cannot be read from {} ({e})",
            path.display()
        )
    })?;
    let v: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("{} is not valid JSON ({e})", path.display()))?;
    match v.get("rootPath").and_then(serde_json::Value::as_str) {
        Some(r) if !r.is_empty() => Ok(resolve(&ws.dir, Path::new(r))),
        _ => Err(format!(
            "{} names no code folder (rootPath)",
            path.display()
        )),
    }
}

/// `path.resolve(base, p)` of Node: `p` against `base` (made absolute
/// against the current folder), with `.` and `..` taken out by text.
fn resolve(base: &Path, p: &Path) -> PathBuf {
    use std::path::Component;
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else if base.is_absolute() {
        base.join(p)
    } else {
        std::env::current_dir()
            .unwrap_or_default()
            .join(base)
            .join(p)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Whether two folders are the same: equal after [resolve], or the same
/// folder on disk.
fn same_folder(a: &Path, b: &Path) -> bool {
    let (la, lb) = (resolve(Path::new("/"), a), resolve(Path::new("/"), b));
    la == lb
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(x), Ok(y)) if x == y
        )
}

/// The root the git sets are computed against, checked against
/// [list_root]: the request's code folder when deepsec would read a list in
/// the same folder, else why not.
fn checked_root<'a>(ws: &Workspace, id: &str, root: &'a Path) -> Result<&'a Path, String> {
    let deepsec_root = list_root(ws, id)?;
    if same_folder(&deepsec_root, root) {
        Ok(root)
    } else {
        Err(format!(
            "deepsec reads the files of project {id:?} below {}, not below {}",
            deepsec_root.display(),
            root.display()
        ))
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
/// recipe's own careful limit, not a list git left unfinished. The recipes
/// screen and the launch both use this, so they agree on the cut.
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
    let root = list_root(ws, project)?;
    let names = summary.error_paths.clone();
    let counts = workspace::check_paths_in(
        ws,
        project,
        &root,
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
        return failed_set(ws, id);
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
    let (git, sets) = read_git(req, ws, id, root, None);
    match sets.get(set) {
        Some(s) => Ok(s.clone()),
        None => Err(match git {
            Fact::Unknown(e) => format!("git could not list these files ({e})"),
            Fact::Known(_) => "git could not list these files".to_string(),
        }),
    }
}

enum Judged {
    NotReviewed,
    Unknown,
    Fine,
    Refused(String),
    NotChecked(String),
}

/// The folders of the workspace inside the code folder (relative to it):
/// the workspace folder and its data folder. Not when the workspace is the
/// code folder itself (then only its data folder).
fn own_folders(ws: &Workspace, root: &Path) -> Vec<PathBuf> {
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
        advice::REMINDER_UNPUSHED => g.files.unpushed.as_ref(),
        advice::REMINDER_BRANCH => g.files.branch.as_ref(),
        _ => None,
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
        advice::Answer::Screen(advice::SCREEN_PAST_RUNS | advice::SCREEN_FINDINGS) => needs_ws(),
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
