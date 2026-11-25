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
//! current version, unknown for 1"). Passing every changed file would pay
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

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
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
}

impl Request {
    /// A request for the current project of ctx.
    pub fn new(ctx: &Ctx, generation: u64) -> Request {
        let root = ctx.project_summary().and_then(|p| p.root_path.clone());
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
        }
        .with_project(project, root)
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
    let workspace = req
        .workspace
        .as_ref()
        .map(|ws| workspace_facts(ws, req.project.as_deref()));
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
    {
        return;
    }
    let (Some(ws), Some(id), Some(root)) = (&req.workspace, &req.project, &req.root) else {
        return;
    };
    let (git, files) = read_git(req, ws, id, root);
    facts.git = Some(git);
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

fn life(r: &RunRecord) -> Life {
    match run_life(r.pid, r.hostname.as_deref()) {
        RunLife::Alive => Life::Alive,
        RunLife::Dead => Life::Dead,
        RunLife::Elsewhere(_) => Life::Elsewhere,
    }
}

/// Workspace facts for a project (None: the workspace has no project).
pub fn workspace_facts(ws: &Workspace, project: Option<&str>) -> WorkspaceFacts {
    WorkspaceFacts {
        project: project.map(|id| project_facts(ws, id)),
    }
}

fn project_facts(ws: &Workspace, id: &str) -> ProjectFacts {
    let runs = workspace::list_runs(ws, id).map(|l| l.runs);
    let summary = workspace::summarize_files(ws, id);
    let mut warnings = Vec::new();
    let setup_read = match workspace::read_setup_state(ws, id, &mut warnings) {
        Ok(r) => r,
        Err(e) => SetupRead::Unreadable(e.to_string()),
    };
    let setup_alive = workspace::read_setup_lock_pid(ws)
        .is_some_and(|pid| run_life(Some(pid), None) == RunLife::Alive);
    let setup = setup_fact(&setup_read, setup_alive);
    let (runs_fact, files, unchecked) = match (&runs, &summary) {
        (Ok(list), Ok(s)) => (
            Fact::Known(advice::run_facts(list, life, Some(s))),
            Fact::Known(s.counts(list, |r| life(r) != Life::Dead)),
            Fact::Known(s.unchecked_at_least(&Severity::High)),
        ),
        (Ok(list), Err(e)) => (
            Fact::Known(advice::run_facts(list, life, None)),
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
    ProjectFacts {
        setup,
        runs: runs_fact,
        files,
        unchecked_serious: unchecked,
    }
}

/// The setup fact, with the one rule the advice cannot know: a setup that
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
fn read_git(req: &Request, ws: &Workspace, id: &str, root: &Path) -> (Fact<GitSummary>, FileSets) {
    let opts = gitfacts::Options::default();
    let reader = match &req.git_env {
        Some(env) => gitfacts::Reader::with_env(req.path_env.as_deref(), env.clone(), opts),
        None => gitfacts::Reader::new(req.path_env.as_deref(), opts),
    };
    let reader = match reader {
        Ok(r) => r,
        Err(e) => return (Fact::Unknown(e.to_string()), FileSets::default()),
    };
    let f = reader.read(root);
    if let Err(e) = &f.repo {
        return (Fact::Unknown(not_available(e)), FileSets::default());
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
    let counts = workspace::check_paths(ws, id, root, &names, CheckLimits::default());
    let not_reviewed: BTreeSet<&str> = counts.not_reviewed.iter().map(String::as_str).collect();
    let unknown: BTreeSet<&str> = counts.unknown.iter().map(|(p, _)| p.as_str()).collect();
    // A path that is not UTF-8 could not be checked (nor passed): unknown.
    let judge = |p: &Path| -> Judged {
        match p.to_str() {
            None => Judged::Unknown,
            Some(s) if not_reviewed.contains(s) => Judged::NotReviewed,
            Some(s) if unknown.contains(s) => Judged::Unknown,
            Some(_) => Judged::Fine,
        }
    };
    let build = |files: Vec<PathBuf>, more: usize, deleted: usize| -> (SetList, advice::FileSet) {
        let mut tally = ReviewTally {
            not_reviewed: 0,
            unknown: 0,
        };
        let mut to_check = Vec::new();
        for p in &files {
            match judge(p) {
                Judged::NotReviewed => tally.not_reviewed += 1,
                Judged::Unknown => tally.unknown += 1,
                Judged::Fine => continue,
            }
            to_check.push(p.clone());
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
        (
            SetList {
                files,
                to_check,
                more,
                deleted,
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
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => Fact::Unknown(not_available(e)),
    };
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
            (Err(e), _) | (_, Err(e)) => Upstream::Unknown(not_available(e)),
        },
    };
    let on_default = |t: &gitfacts::Tracking| match &f.head {
        Ok(gitfacts::Head::Branch { name, .. }) => refname_short(&t.refname)
            .strip_prefix("origin/")
            .is_some_and(|d| d.as_bytes() == name.as_encoded_bytes()),
        _ => false,
    };
    let branch = match &f.default_branch {
        Err(NotAvailable::NoOrigin | NotAvailable::NoOriginHead) => BranchVsDefault::NoDefault,
        Err(e) => BranchVsDefault::Unknown(not_available(e)),
        Ok(t) if on_default(t) => BranchVsDefault::OnDefault,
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
            (Err(e), _) | (_, Err(e)) => BranchVsDefault::Unknown(not_available(e)),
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

/// The failed-files set of the process-errors recipe: `files` holds every
/// file record with status `error` (its own `filePath`, relative to the
/// project root), sorted by path and without repeats; `to_check` the first
/// [crate::deepsec::FAILED_LIMIT] of them. `more` is 0: the cut is the
/// recipe's own careful limit, not a list git left unfinished. The recipes
/// screen and the launch both use this, so they agree on the cut.
pub fn failed_set(ws: &Workspace, project: &str) -> Result<SetList, String> {
    let load = workspace::load_findings(ws, project).map_err(|e| e.to_string())?;
    let names: BTreeSet<String> = load
        .error_records
        .into_iter()
        .map(|r| r.file_path)
        .collect();
    let files: Vec<PathBuf> = names.into_iter().map(PathBuf::from).collect();
    let to_check = files
        .iter()
        .take(crate::deepsec::FAILED_LIMIT)
        .cloned()
        .collect();
    Ok(SetList {
        files,
        to_check,
        more: 0,
        deleted: 0,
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
    let (git, sets) = read_git(req, ws, id, root);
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
