//! The "what now" advice: a pure function from facts to the next step and
//! reminders. No I/O; the facts are gathered elsewhere (workspace readers,
//! the git reader, the trust setting) and passed in as plain values.
//!
//! Rules for the next step, first match (plan, revision point 4):
//! 1. deepsec missing: install it.
//! 2. no workspace: a first audit with a bound; a workspace without
//!    projects: add one.
//! 3. a run or setup still going: wait (no paid step while anything runs).
//! 4. setup not complete (from setup-state.json), or no setup record and
//!    no full scan: continue setup.
//! 5. an interrupted process, revalidate or triage run: run the same
//!    command again (a direct-mode run keeps its file selection).
//! 6. files in error: review them again.
//! 7. files waiting: review them, with the count and a limit.
//! 8. HIGH-and-up findings never checked: re-check from HIGH.
//! 9. the push reminder's check (unpushed files not reviewed); a branch
//!    with no upstream has none.
//! 10. the branch reminder's check.
//! 11. after the guards below (no file records, a stopped check whose list
//!     is lost, unreadable records, unknown open counts), the closing line:
//!     "Nothing to check now. Open: <c+h> critical or high, <m> medium,
//!     <hb> high bug, <b> bug (medium and below are not re-checked).",
//!     which opens the findings browser on the open critical and high
//!     findings, or on all open findings when there are none of those.
//!
//! Uncommitted and staged changes never become the next step: they stay
//! reminders (plan v2, D: a check per commit is optional, the push check is
//! the routine).
//!
//! Rule 3 comes before rule 4 here, while the plan lists "setup not
//! complete" first: advising setup while a run or setup still goes would
//! start a second paid run beside it (or fail with SETUP_ALREADY_RUNNING).
//!
//! When a fact a rule needs is unknown, that rule gives a free
//! [STEP_CANNOT_TELL] step naming what is unknown and why, never a paid
//! step and never "everything checked".
//!
//! Reminders (revision points 1 and 2) state git observations with how many
//! files deepsec has not reviewed in their current version; they never claim
//! coverage. Order: uncommitted, ahead of upstream, branch against the
//! default branch (how soon the code leaves the machine). A zero count shows
//! no reminder. Without trust for git hints there is one line that offers
//! them and no git reminder.

use crate::deepsec::recipe_ids;
use crate::workspace::{
    FileCounts, FileSummary, RunKind, RunPhase, RunRecord, RunScope, SetupPhase, SetupProgress,
    SetupRead, SetupStop, Severity,
};

/// A value that may be unknown, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fact<T> {
    Known(T),
    Unknown(String),
}

/// Everything the advice looks at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// The deepsec program was found.
    pub deepsec_found: bool,
    /// `None`: no workspace found from the start folder.
    pub workspace: Option<WorkspaceFacts>,
    /// The owner trusted this project for git hints.
    pub git_trusted: bool,
    /// Git facts, read only when trusted. `None`: not gathered (yet).
    pub git: Option<Fact<GitSummary>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceFacts {
    /// The current project; `None` when the workspace has none.
    pub project: Option<ProjectFacts>,
}

/// Facts about the current project, from its data folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFacts {
    pub setup: SetupFact,
    pub runs: Fact<RunFacts>,
    pub files: Fact<FileCounts>,
    /// Findings of severity HIGH or CRITICAL without a revalidation.
    pub unchecked_serious: Fact<usize>,
    /// Open findings by severity, for the closing line.
    pub open: Fact<OpenCounts>,
}

/// Open findings by severity: not resolved (no verdict, true positive,
/// uncertain or a verdict deepsec-tui does not know; not fixed, false
/// positive, accepted risk or duplicate), as the findings browser's
/// "open" filter keeps them (deepsec export without --include-resolved).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OpenCounts {
    pub critical_high: usize,
    pub medium: usize,
    pub high_bug: usize,
    pub bug: usize,
}

/// Where setup stands, from `setup-state.json` and the setup lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupFact {
    /// No setup record: setup never ran for this project.
    NeverRan,
    Complete,
    Running,
    Stopped {
        at: Option<SetupPhase>,
        why: SetupStop,
    },
    Unknown(String),
}

/// Facts from the run records.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunFacts {
    /// Runs recorded as running whose process lives, or that are recorded
    /// on another machine (which cannot be checked) within deepsec's hour
    /// ([Life::Elsewhere]).
    pub running: usize,
    /// The machine of a run counted in `running` that was started on
    /// another machine.
    pub running_elsewhere: Option<String>,
    /// The interrupted run is recorded as running on another machine and
    /// is past deepsec's hour ([Life::ElsewhereOld]): whether it still runs
    /// there is not known.
    pub interrupted_elsewhere: Option<Elsewhere>,
    /// A full `scan` record exists.
    pub has_full_scan: bool,
    /// The newest run of a kind stopped before it finished.
    pub interrupted: Option<Interrupted>,
}

/// A run recorded as running on another machine: what the record says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elsewhere {
    /// The machine's name (`hostname`).
    pub host: String,
    /// When the run started there (`createdAt`, as recorded).
    pub started: Option<String>,
}

/// An unfinished run to run again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Interrupted {
    /// A process run over the waiting files.
    Process {
        run_id: String,
    },
    /// A process run on a file list. `source` is deepsec's label
    /// (`git-diff:<ref>`, `git-diff:staged`, `git-diff:working`,
    /// `files:cli`, `files-from:<path>`); `files_left` the files still
    /// locked by the run.
    Direct {
        run_id: String,
        source: Option<String>,
        files_left: usize,
        /// How many files the check that makes the same kind of list
        /// ([Rerun::Recipe]) would pass now; `None` when that is not known
        /// or no list can be made again. Filled in by the guidance.
        list_now: Option<usize>,
    },
    Revalidate {
        run_id: String,
    },
    Triage {
        run_id: String,
    },
}

/// Whether a recorded run's process is alive, as the caller checked it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Life {
    Alive,
    Dead,
    /// Recorded as running on another machine; cannot be checked. Its
    /// files were taken less than an hour ago (or, holding none, its record
    /// is younger than that): counted as running.
    Elsewhere,
    /// Recorded as running on another machine, which cannot be checked,
    /// and past deepsec's hour: its newest file stamp is an hour old or
    /// more, or it holds none and its record is that old. deepsec stamps a
    /// process run's files once, when it takes them (lockedAt, cli.mjs
    /// 72801-72827), so this does not say the run went quiet or stopped;
    /// it says that deepsec lets a new run take those files back
    /// (isReclaimableLock, STALE_LOCK_MS, 72702-72718). revalidate and
    /// triage take no file (73058-73150). Whether it still runs is not
    /// known; the advice says so.
    ElsewhereOld,
}

/// The state of a recorded run: one rule for Home's advice, Past runs and
/// the project picker, so the words mean the same everywhere. While a run's
/// deepsec process lives it is running, whatever its record says (deepsec
/// writes `error` into the record of an interrupted run before the process
/// ends, and `done` later; real run 2026-11-25). Once the process is gone
/// the record decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunState {
    /// The record says done: it finished, also after a stop request.
    Done,
    /// The record says running or error and its process lives here.
    Running,
    /// The record says running or error on another machine, younger than
    /// deepsec's hour ([Life::Elsewhere]): counted as running.
    Elsewhere,
    /// The same past deepsec's hour ([Life::ElsewhereOld]): whether it
    /// still runs is not known; deepsec lets a new run take its files back.
    ElsewhereOld,
    /// The record says error and its process is gone: stopped or failed;
    /// the record cannot tell which.
    EndedEarly,
    /// The record still says running and its process is gone: ended by
    /// SIGKILL or another signal deepsec does not handle, or a crash.
    Killed,
    /// A phase deepsec-tui does not know (raw text).
    Other(String),
    /// No phase in the record.
    Unknown,
}

impl RunState {
    /// The state of a run whose record says `phase`; `life` is asked
    /// only for an open record ([RunPhase::life_if_open], the one liveness
    /// rule).
    pub fn of(phase: Option<&RunPhase>, life: impl FnOnce() -> Life) -> RunState {
        match RunPhase::life_if_open(phase, life) {
            Some(Life::Alive) => RunState::Running,
            Some(Life::Elsewhere) => RunState::Elsewhere,
            Some(Life::ElsewhereOld) => RunState::ElsewhereOld,
            Some(Life::Dead) if matches!(phase, Some(RunPhase::Error)) => RunState::EndedEarly,
            Some(Life::Dead) => RunState::Killed,
            // Not open: the record decides.
            None => match phase {
                Some(RunPhase::Done) => RunState::Done,
                Some(RunPhase::Other(p)) => RunState::Other(p.clone()),
                _ => RunState::Unknown,
            },
        }
    }

    /// The word for the state (an unknown phase is shown as written).
    pub fn word(&self) -> &str {
        match self {
            RunState::Done => "done",
            RunState::Running | RunState::Elsewhere => "running",
            RunState::ElsewhereOld => "not known",
            RunState::EndedEarly => "ended early",
            RunState::Killed => "killed",
            RunState::Other(p) => p,
            RunState::Unknown => "unknown",
        }
    }

    /// Running here or on another machine within deepsec's hour.
    pub fn is_running(&self) -> bool {
        matches!(self, RunState::Running | RunState::Elsewhere)
    }

    /// Ended without finishing, or past deepsec's hour on another machine:
    /// a run to run again.
    pub fn is_unfinished(&self) -> bool {
        matches!(
            self,
            RunState::EndedEarly | RunState::Killed | RunState::ElsewhereOld
        )
    }
}

/// Git facts as plain numbers, built by the git reader. Every file set is
/// the exact set the matching recipe passes to deepsec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitSummary {
    pub uncommitted: Fact<Uncommitted>,
    /// The staged files on their own, read independently of the unstaged
    /// and new files: when those cannot be listed, the staged ones still
    /// get their line.
    pub staged: Fact<FileSet>,
    pub upstream: Upstream,
    pub branch: BranchVsDefault,
}

/// A set of files and how many deepsec has not reviewed in their current
/// version (from [crate::workspace::check_paths]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSet {
    pub files: usize,
    pub review: Fact<ReviewTally>,
    /// Git listed every file of the set. A check refuses a set git listed
    /// only in part ([crate::app::guidance::SetList::complete]).
    pub complete: bool,
    /// Files of the deepsec workspace itself (its config, its data folder)
    /// that git listed in the set: left out before any count, so neither
    /// `files` nor a breakdown counts them; the line says they were.
    pub workspace: usize,
}

/// The files of a set by what a check does with them. A check passes
/// `not_reviewed + unknown` files (at most 50 in one run); `left_out` and
/// `not_checked` are never passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReviewTally {
    pub not_reviewed: usize,
    /// Files that may have changed since their last review: scanned again
    /// after it, so deepsec does not say which version it reviewed. A check
    /// passes them and pays again.
    pub unknown: usize,
    /// Files that may not go on a list (a symbolic link, not a regular
    /// file, too large, a name deepsec cannot read).
    pub left_out: usize,
    /// Files not checked (too many at once, a record that cannot be read).
    pub not_checked: usize,
    /// Files deepsec reviewed in their current version: nothing to check.
    /// (A file deleted after git listed it counts here too.)
    pub reviewed: usize,
    /// Files deepsec's own ignore rules skip (tests, docs such as a
    /// README.md, build output; workspace::deepsec_skips_path): deepsec
    /// would not read them from a list either.
    pub skipped: usize,
}

/// Uncommitted work. A file staged and edited again counts in both
/// `staged` and `unstaged`; `set.files` counts it once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uncommitted {
    pub staged: usize,
    pub unstaged: usize,
    pub new: usize,
    pub set: FileSet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upstream {
    NoRemote,
    NoUpstream,
    Known {
        /// For example `origin/main`.
        name: String,
        ahead: usize,
        behind: Option<usize>,
        set: FileSet,
    },
    /// The counts are known, but git cannot list the files (`why`; on a
    /// split index listing them would write to the git folder).
    Counted {
        name: String,
        ahead: usize,
        behind: Option<usize>,
        why: String,
    },
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchVsDefault {
    /// The current branch is the default branch (its pushes are the upstream
    /// reminder already).
    OnDefault,
    /// No default branch is known (origin/HEAD not set, no main/master).
    NoDefault,
    Known {
        /// For example `origin/main`.
        default_name: String,
        ahead: usize,
        behind: Option<usize>,
        set: FileSet,
    },
    /// The counts are known, but git cannot list the files (`why`; on a
    /// split index listing them would write to the git folder).
    Counted {
        default_name: String,
        ahead: usize,
        behind: Option<usize>,
        why: String,
    },
    Unknown(String),
}

/// What answers a step or reminder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// A recipe id (see the RECIPE_* constants).
    Recipe(&'static str),
    /// A screen id (see the SCREEN_* constants).
    Screen(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Stable id (STEP_* constants).
    pub id: &'static str,
    /// One line of plain English.
    pub words: String,
    pub costs_money: bool,
    pub answer: Answer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminder {
    /// Stable id (REMINDER_* constants).
    pub id: &'static str,
    /// One line of plain English.
    pub words: String,
    /// Files that need a look; `None` for a plain information line.
    pub count: Option<usize>,
    pub costs_money: bool,
    pub answer: Answer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advice {
    /// The next step. The current rules always give one (`wait-running`
    /// while something runs); `None` is not produced.
    pub next: Option<Step>,
    pub reminders: Vec<Reminder>,
}

pub const STEP_INSTALL_DEEPSEC: &str = "install-deepsec";
pub const STEP_FIRST_AUDIT: &str = "first-audit";
pub const STEP_ADD_PROJECT: &str = "add-project";
pub const STEP_WAIT_RUNNING: &str = "wait-running";
pub const STEP_CONTINUE_SETUP: &str = "continue-setup";
pub const STEP_SETUP_PAUSED: &str = "setup-paused";
pub const STEP_RERUN_PROCESS: &str = "rerun-process";
pub const STEP_RERUN_DIRECT: &str = "rerun-direct";
pub const STEP_RERUN_REVALIDATE: &str = "rerun-revalidate";
pub const STEP_RERUN_TRIAGE: &str = "rerun-triage";
pub const STEP_PROCESS_ERRORS: &str = "process-errors";
pub const STEP_PROCESS_WAITING: &str = "process-waiting";
pub const STEP_RECHECK_SERIOUS: &str = "recheck-serious";
pub const STEP_CHECK_UNPUSHED: &str = "check-unpushed";
pub const STEP_CHECK_BRANCH: &str = "check-branch";
pub const STEP_NOTHING_TO_CHECK: &str = "nothing-to-check";
pub const STEP_NO_RECORDS: &str = "no-records";
pub const STEP_CANNOT_TELL: &str = "cannot-tell";

pub const REMINDER_UNCOMMITTED: &str = "uncommitted";
/// The staged files, shown only when the uncommitted set is unknown.
pub const REMINDER_STAGED: &str = "staged";
pub const REMINDER_UNPUSHED: &str = "unpushed";
pub const REMINDER_NO_UPSTREAM: &str = "no-upstream";
pub const REMINDER_NO_REMOTE: &str = "no-remote";
pub const REMINDER_UPSTREAM_UNKNOWN: &str = "upstream-unknown";
pub const REMINDER_BRANCH: &str = "branch";
pub const REMINDER_NO_DEFAULT_BRANCH: &str = "no-default-branch";
pub const REMINDER_BRANCH_UNKNOWN: &str = "branch-unknown";
pub const REMINDER_UNCOMMITTED_UNKNOWN: &str = "uncommitted-unknown";
pub const REMINDER_GIT_UNKNOWN: &str = "git-unknown";
pub const REMINDER_GIT_HINTS_OFF: &str = "git-hints-off";

/// Recipe ids the steps and reminders open: the ids of the recipe table
/// itself (`deepsec::recipe_ids`), so the two cannot name different
/// things. [RECIPES] lists every one the advice can name.
pub const RECIPE_FIRST_AUDIT: &str = recipe_ids::FIRST_AUDIT;
pub const RECIPE_CONTINUE_SETUP: &str = recipe_ids::CONTINUE_SETUP;
pub const RECIPE_RERUN_PROCESS: &str = recipe_ids::RERUN_PROCESS;
pub const RECIPE_RERUN_DIRECT: &str = recipe_ids::RERUN_DIRECT;
pub const RECIPE_RERUN_REVALIDATE: &str = recipe_ids::RERUN_REVALIDATE;
pub const RECIPE_RERUN_TRIAGE: &str = recipe_ids::RERUN_TRIAGE;
pub const RECIPE_PROCESS_ERRORS: &str = recipe_ids::PROCESS_ERRORS;
pub const RECIPE_PROCESS_WAITING: &str = recipe_ids::PROCESS_WAITING;
pub const RECIPE_RECHECK_SERIOUS: &str = recipe_ids::RECHECK_SERIOUS;
pub const RECIPE_CHECK_UNCOMMITTED: &str = recipe_ids::CHECK_UNCOMMITTED;
pub const RECIPE_CHECK_STAGED: &str = recipe_ids::CHECK_STAGED;
pub const RECIPE_CHECK_UNPUSHED: &str = recipe_ids::CHECK_UNPUSHED;
pub const RECIPE_CHECK_BRANCH: &str = recipe_ids::CHECK_BRANCH;

/// Every recipe id a step or reminder can name.
pub const RECIPES: [&str; 13] = [
    RECIPE_FIRST_AUDIT,
    RECIPE_CONTINUE_SETUP,
    RECIPE_RERUN_PROCESS,
    RECIPE_RERUN_DIRECT,
    RECIPE_RERUN_REVALIDATE,
    RECIPE_RERUN_TRIAGE,
    RECIPE_PROCESS_ERRORS,
    RECIPE_PROCESS_WAITING,
    RECIPE_RECHECK_SERIOUS,
    RECIPE_CHECK_UNCOMMITTED,
    RECIPE_CHECK_STAGED,
    RECIPE_CHECK_UNPUSHED,
    RECIPE_CHECK_BRANCH,
];

/// Screen ids.
pub const SCREEN_GUIDE: &str = "guide";
pub const SCREEN_PAST_RUNS: &str = "past-runs";
pub const SCREEN_FINDINGS: &str = "findings";
/// The findings browser on the open critical and high findings.
pub const SCREEN_FINDINGS_SERIOUS: &str = "findings-serious";
pub const SCREEN_STATUS: &str = "status";
pub const SCREEN_INIT_PROJECT: &str = "init-project";
pub const SCREEN_TRUST_GIT: &str = "trust-git";
/// The settings of `scan` (free: regex matchers, no AI).
pub const SCREEN_SCAN: &str = "scan";
/// The guide at its setup section (what a pause at the coverage check
/// means, and what setup again costs).
pub const SCREEN_GUIDE_SETUP: &str = "guide-setup";

/// The file limit the waiting-files step names (owner decision: process
/// recipes are prefilled with a limit of 50).
pub const PROCESS_LIMIT: usize = 50;

/// The most files one change check passes (owner decision: the same
/// careful limit as the failed-files recipe).
pub const CHECK_LIMIT: usize = crate::deepsec::FAILED_LIMIT;

/// The advice for these facts.
pub fn advise(facts: &Facts) -> Advice {
    let reminders = reminders(facts);
    Advice {
        next: Some(next_step(facts, &reminders)),
        reminders,
    }
}

fn step(id: &'static str, words: String, costs_money: bool, answer: Answer) -> Step {
    Step {
        id,
        words: one_line(&words),
        costs_money,
        answer,
    }
}

fn cannot_tell(what: &str, why: &str, screen: &'static str) -> Step {
    step(
        STEP_CANNOT_TELL,
        format!("Cannot tell {what}: {}", short(why)),
        false,
        Answer::Screen(screen),
    )
}

fn next_step(facts: &Facts, reminders: &[Reminder]) -> Step {
    if !facts.deepsec_found {
        return step(
            STEP_INSTALL_DEEPSEC,
            "deepsec cannot be started (not installed, not on your PATH, or not executable): fix that first".to_string(),
            false,
            Answer::Screen(SCREEN_GUIDE),
        );
    }
    let Some(ws) = &facts.workspace else {
        return step(
            STEP_FIRST_AUDIT,
            "No deepsec workspace here yet: start a first audit, which stops before the AI reads files one by one".to_string(),
            true,
            Answer::Recipe(RECIPE_FIRST_AUDIT),
        );
    };
    let Some(p) = &ws.project else {
        return step(
            STEP_ADD_PROJECT,
            "This deepsec workspace has no project yet: add your code folder as one".to_string(),
            false,
            Answer::Screen(SCREEN_INIT_PROJECT),
        );
    };
    let runs = match &p.runs {
        Fact::Known(r) => r,
        Fact::Unknown(why) => {
            return cannot_tell(
                "whether deepsec is running or stopped early",
                why,
                SCREEN_PAST_RUNS,
            );
        }
    };
    if p.setup == SetupFact::Running {
        return step(
            STEP_WAIT_RUNNING,
            "Setup is still running: wait for it to finish before you start anything else"
                .to_string(),
            false,
            Answer::Screen(SCREEN_PAST_RUNS),
        );
    }
    if runs.running > 0 {
        let elsewhere = match &runs.running_elsewhere {
            Some(host) => format!(
                " (recorded as running on another machine, {}, which deepsec-tui cannot see)",
                short(host)
            ),
            None => String::new(),
        };
        return step(
            STEP_WAIT_RUNNING,
            format!(
                "{} still running on this project{elsewhere}: wait for it to finish before you start anything else",
                plural(runs.running, "deepsec run is", "deepsec runs are")
            ),
            false,
            Answer::Screen(SCREEN_PAST_RUNS),
        );
    }
    // Files held by a live run, even when its record was not seen.
    if let Fact::Known(f) = &p.files
        && f.in_progress > 0
    {
        return step(
            STEP_WAIT_RUNNING,
            format!(
                "{} being reviewed right now: wait for that run to finish before you start anything else",
                plural(f.in_progress, "file is", "files are")
            ),
            false,
            Answer::Screen(SCREEN_PAST_RUNS),
        );
    }
    if let Some(s) = setup_step(&p.setup, runs.has_full_scan) {
        return s;
    }
    if let Some(i) = runs.interrupted.as_ref().filter(|i| rerun_holds(i)) {
        return match &runs.interrupted_elsewhere {
            Some(e) => elsewhere_step(i, e),
            None => rerun_step(i),
        };
    }
    let files = match &p.files {
        Fact::Known(f) => f,
        Fact::Unknown(why) => {
            return cannot_tell("which files wait for a review", why, SCREEN_STATUS);
        }
    };
    if files.error > 0 {
        return step(
            STEP_PROCESS_ERRORS,
            format!(
                "{} in an earlier AI review: review {} again",
                plural(files.error, "file failed", "files failed"),
                if files.error == 1 { "it" } else { "them" }
            ),
            true,
            Answer::Recipe(RECIPE_PROCESS_ERRORS),
        );
    }
    if files.waiting > 0 {
        let how = if files.waiting > PROCESS_LIMIT {
            format!("review the first {PROCESS_LIMIT}")
        } else if files.waiting == 1 {
            "review it".to_string()
        } else {
            "review them".to_string()
        };
        return step(
            STEP_PROCESS_WAITING,
            format!(
                "{} for an AI review: {how}",
                plural(files.waiting, "file waits", "files wait")
            ),
            true,
            Answer::Recipe(RECIPE_PROCESS_WAITING),
        );
    }
    let serious = match &p.unchecked_serious {
        Fact::Known(n) => *n,
        Fact::Unknown(why) => {
            return cannot_tell("which findings were re-checked", why, SCREEN_FINDINGS);
        }
    };
    if serious > 0 {
        return step(
            STEP_RECHECK_SERIOUS,
            format!(
                "{} (high or critical) {} never re-checked: re-check {} for false alarms",
                plural(serious, "serious finding", "serious findings"),
                if serious == 1 { "was" } else { "were" },
                if serious == 1 { "it" } else { "them" }
            ),
            true,
            Answer::Recipe(RECIPE_RECHECK_SERIOUS),
        );
    }
    // Rules 9 and 10: the reminders come in that order (unpushed before
    // branch); the uncommitted and staged ones give no step.
    if let Some(s) = reminders
        .iter()
        .filter(|r| matches!(r.id, REMINDER_UNPUSHED | REMINDER_BRANCH))
        .find_map(|r| reminder_step(facts, r))
    {
        return s;
    }
    if files.analyzed + files.waiting + files.error + files.in_progress + files.unknown == 0 {
        return step(
            STEP_NO_RECORDS,
            "deepsec has no file records for this project yet: run a scan to find the files worth an AI review".to_string(),
            false,
            Answer::Screen(SCREEN_SCAN),
        );
    }
    // A stopped check of chosen files that does not hold the next step
    // (rerun_holds): nothing waits, but deepsec kept no list of what it was
    // to read, so "everything checked" would be a guess.
    if runs.interrupted.is_some() {
        return cannot_tell(
            "whether everything was reviewed",
            "a check of chosen files stopped, and deepsec kept no list of its files",
            SCREEN_PAST_RUNS,
        );
    }
    if files.unknown > 0 {
        return cannot_tell(
            "whether everything was reviewed",
            &format!(
                "{} could not be read",
                plural(files.unknown, "file record", "file records")
            ),
            SCREEN_STATUS,
        );
    }
    let open = match &p.open {
        Fact::Known(o) => o,
        Fact::Unknown(why) => {
            return cannot_tell("which findings are open", why, SCREEN_FINDINGS);
        }
    };
    step(
        STEP_NOTHING_TO_CHECK,
        format!(
            "Nothing to check now. Open: {} critical or high, {} medium, {} high bug, {} bug (medium and below are not re-checked).",
            open.critical_high, open.medium, open.high_bug, open.bug
        ),
        false,
        Answer::Screen(if open.critical_high > 0 {
            SCREEN_FINDINGS_SERIOUS
        } else {
            SCREEN_FINDINGS
        }),
    )
}

fn phase_words(phase: &SetupPhase) -> String {
    match phase {
        SetupPhase::Scaffold => "creating the workspace".to_string(),
        SetupPhase::Install => "installing".to_string(),
        SetupPhase::Login => "signing in".to_string(),
        SetupPhase::Info => "the threat model".to_string(),
        SetupPhase::BaselineScan => "the first scan".to_string(),
        SetupPhase::Coverage => "the coverage check".to_string(),
        SetupPhase::Matchers => "making extra matchers".to_string(),
        SetupPhase::FinalScan => "the second scan".to_string(),
        SetupPhase::Process => "the AI review".to_string(),
        SetupPhase::Other(name) => format!("the step {:?}", short(name)),
    }
}

fn setup_step(setup: &SetupFact, has_full_scan: bool) -> Option<Step> {
    let words = match setup {
        SetupFact::Complete | SetupFact::Running => return None,
        // Stopped inside its AI review (a cost or time limit, a failure, an
        // interruption): the coverage gate was passed, and what is left is
        // the review of the waiting and failed files, which the later rules
        // name. Continue-setup (--through coverage, cli.mjs 77308) returns
        // before that phase and could not finish it.
        SetupFact::Stopped {
            at: Some(SetupPhase::Process),
            ..
        } => return None,
        // The coverage gate (NO_SCAN_CANDIDATES, SCAN_COVERAGE_INSUFFICIENT,
        // cli.mjs 77278-77304): setup again retries up to two paid matcher
        // proposals (77124-77140); deepsec asks the user to look first.
        SetupFact::Stopped {
            at: Some(SetupPhase::Coverage),
            why: SetupStop::NeedsInput,
        } => {
            return Some(step(
                STEP_SETUP_PAUSED,
                "Setup paused at the coverage check: the first scan found too few places for the AI to read. Read the guide before you run setup again; each try asks the AI for new matchers, which costs money".to_string(),
                false,
                Answer::Screen(SCREEN_GUIDE_SETUP),
            ));
        }
        SetupFact::NeverRan if has_full_scan => return None,
        SetupFact::NeverRan => {
            "This project never had a full scan: run setup to scan it and review the results"
                .to_string()
        }
        SetupFact::Unknown(_) if has_full_scan => return None,
        SetupFact::Unknown(why) => {
            return Some(cannot_tell("how far setup got", why, SCREEN_GUIDE));
        }
        SetupFact::Stopped { at, why } => {
            let at = at
                .as_ref()
                .map(phase_words)
                .unwrap_or_else(|| "an unknown step".to_string());
            match why {
                SetupStop::NeedsInput => {
                    format!(
                        "Setup paused at {at} and needs a decision from you: continue setup to see it"
                    )
                }
                // Before the AI review only the duration limit applies (the
                // cost limit goes to the process phase alone, 77325).
                SetupStop::Limit => {
                    format!("Setup stopped at its time limit during {at}: continue setup to go on")
                }
                SetupStop::Failed => {
                    format!("Setup failed during {at}: continue setup to try again")
                }
                SetupStop::Interrupted => {
                    format!("Setup was interrupted during {at}: continue setup to go on")
                }
                SetupStop::NotFinished => {
                    format!("Setup stopped before {at}: continue setup to go on")
                }
            }
        }
    };
    Some(step(
        STEP_CONTINUE_SETUP,
        words,
        true,
        Answer::Recipe(RECIPE_CONTINUE_SETUP),
    ))
}

/// How a stopped direct-mode run (a check of chosen files) can be run
/// again. deepsec keeps only a label of where its files came from
/// (`processorConfig.source`, 72686; labels 78852-78869), never the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rerun {
    /// The recipe that makes the same kind of list again now: an app list
    /// file (its name says which recipe made it), or deepsec's own
    /// uncommitted (`git-diff:working`) and staged (`git-diff:staged`)
    /// choices. Uncommitted maps to the recipe that also takes staged
    /// files, because deepsec's choice skips them (78860-78863).
    Recipe(&'static str),
    /// `git-diff:<ref>`: the same command again; deepsec lists the files
    /// changed against the ref again itself.
    Diff(String),
    /// Paths given on the command line or in a list file of someone else:
    /// nothing says which files they were.
    Lost,
}

/// See [Rerun].
pub fn rerun_of(source: Option<&str>) -> Rerun {
    match source {
        Some("git-diff:working") => Rerun::Recipe(recipe_ids::CHECK_UNCOMMITTED),
        Some("git-diff:staged") => Rerun::Recipe(recipe_ids::CHECK_STAGED),
        Some(s) if s.starts_with("git-diff:") && s.len() > "git-diff:".len() => {
            Rerun::Diff(s["git-diff:".len()..].to_string())
        }
        Some(s) => match crate::deepsec::recipe_of_source(s) {
            Some(r) => Rerun::Recipe(r.id),
            None => Rerun::Lost,
        },
        None => Rerun::Lost,
    }
}

/// Plain words for deepsec's file-source label.
fn source_words(source: Option<&str>) -> String {
    if let Some(r) = source.and_then(crate::deepsec::recipe_of_source) {
        return match r.id {
            recipe_ids::CHECK_UNCOMMITTED => "your uncommitted changes",
            recipe_ids::CHECK_STAGED => "your staged files",
            recipe_ids::CHECK_UNPUSHED => "what you are about to push",
            recipe_ids::CHECK_BRANCH => "this branch",
            recipe_ids::PROCESS_ERRORS => "the files that failed",
            _ => "a list of files",
        }
        .to_string();
    }
    match source {
        Some("git-diff:working") => "your unstaged and new files".to_string(),
        Some("git-diff:staged") => "your staged files".to_string(),
        Some("files:cli") => "a list of files".to_string(),
        Some(s) if s.starts_with("files-from:") => "a list of files from a file".to_string(),
        Some(s) if s.starts_with("git-diff:") => {
            format!(
                "the files changed against {}",
                short(&s["git-diff:".len()..])
            )
        }
        _ => "chosen files".to_string(),
    }
}

/// Whether a stopped run's re-run can complete now. A stopped check of
/// chosen files holds the next step only when deepsec lists its files again
/// itself (`--diff <ref>`) or the check that makes the same kind of list
/// would pass files now. Otherwise (the files were committed or reviewed
/// since, deepsec kept no list) the files the run left are waiting, and the
/// later rules name them: their locks are reclaimable once the run ended
/// (isReclaimableLock, cli.mjs 72703-72717).
fn rerun_holds(i: &Interrupted) -> bool {
    match i {
        Interrupted::Direct {
            source, list_now, ..
        } => {
            matches!(rerun_of(source.as_deref()), Rerun::Diff(_)) || list_now.is_some_and(|n| n > 0)
        }
        _ => true,
    }
}

fn rerun_step(i: &Interrupted) -> Step {
    match i {
        Interrupted::Process { .. } => step(
            STEP_RERUN_PROCESS,
            "An AI review stopped before it finished: run it again to finish the waiting files"
                .to_string(),
            true,
            Answer::Recipe(RECIPE_RERUN_PROCESS),
        ),
        Interrupted::Direct {
            source, files_left, ..
        } => step(
            STEP_RERUN_DIRECT,
            format!(
                "A check of {} stopped before it finished ({} left): {}",
                source_words(source.as_deref()),
                plural(*files_left, "file", "files"),
                match rerun_of(source.as_deref()) {
                    Rerun::Diff(_) => "run it again",
                    _ => "run it again with the list of files made again now",
                }
            ),
            true,
            Answer::Recipe(RECIPE_RERUN_DIRECT),
        ),
        Interrupted::Revalidate { .. } => step(
            STEP_RERUN_REVALIDATE,
            "A re-check of findings stopped before it finished: run it again".to_string(),
            true,
            Answer::Recipe(RECIPE_RERUN_REVALIDATE),
        ),
        Interrupted::Triage { .. } => step(
            STEP_RERUN_TRIAGE,
            "A triage of findings stopped before it finished: run it again".to_string(),
            true,
            Answer::Recipe(RECIPE_RERUN_TRIAGE),
        ),
    }
}

/// The step for an unfinished run that is recorded as running on another
/// machine past deepsec's hour ([Life::ElsewhereOld]). Only what is known
/// is said: where and when it started, and that deepsec-tui cannot see
/// whether it still runs. A process run may be run
/// again (owner decision: deepsec's hour); deepsec then takes its files
/// back even if that machine still works on them. A re-check or triage
/// takes no file, so deepsec never takes one back: a free step that says
/// the tool cannot tell; Past runs still offers the re-run.
fn elsewhere_step(i: &Interrupted, e: &Elsewhere) -> Step {
    let at = format!(
        "{}, started {}",
        short(&e.host),
        e.started.as_deref().map_or_else(
            || "at a time it did not record".to_string(),
            |t| short(&crate::ui::time::iso_short_local(t))
        )
    );
    let run = match i {
        Interrupted::Process { .. } => "An AI review".to_string(),
        Interrupted::Direct { source, .. } => {
            format!("A check of {}", source_words(source.as_deref()))
        }
        Interrupted::Revalidate { .. } => {
            return cannot_tell(
                &format!("whether a re-check of findings recorded as running on {at} still runs"),
                "deepsec-tui cannot see that machine; check it there first (Past runs can run it again)",
                SCREEN_PAST_RUNS,
            );
        }
        Interrupted::Triage { .. } => {
            return cannot_tell(
                &format!("whether a triage of findings recorded as running on {at} still runs"),
                "deepsec-tui cannot see that machine; check it there first (Past runs can run it again)",
                SCREEN_PAST_RUNS,
            );
        }
    };
    let mut s = rerun_step(i);
    s.words = one_line(&format!(
        "{run} is recorded as running on {at}, and deepsec-tui cannot see whether it still runs: check that machine first. Running it again here takes its files back, even if that machine still works on them"
    ));
    s
}

/// How the set of a counted reminder splits; `None` when its review is
/// not known.
fn tally_of(facts: &Facts, reminder_id: &str) -> Option<ReviewTally> {
    let Some(Fact::Known(g)) = &facts.git else {
        return None;
    };
    let set = match (reminder_id, &g.upstream, &g.branch) {
        (REMINDER_UNPUSHED, Upstream::Known { set, .. }, _) => set,
        (REMINDER_BRANCH, _, BranchVsDefault::Known { set, .. }) => set,
        _ => return None,
    };
    match &set.review {
        Fact::Known(t) => Some(*t),
        Fact::Unknown(_) => None,
    }
}

/// The step that answers a counted reminder.
fn reminder_step(facts: &Facts, r: &Reminder) -> Option<Step> {
    let n = r.count.filter(|n| *n > 0)?;
    let (id, what, recipe) = match r.id {
        REMINDER_UNPUSHED => (
            STEP_CHECK_UNPUSHED,
            "Check what you are about to push",
            RECIPE_CHECK_UNPUSHED,
        ),
        REMINDER_BRANCH => (
            STEP_CHECK_BRANCH,
            "Check this branch like a pull request",
            RECIPE_CHECK_BRANCH,
        ),
        _ => return None,
    };
    // Never call an unknown file "not reviewed".
    let mut parts = Vec::new();
    match tally_of(facts, r.id) {
        Some(t) => {
            if t.not_reviewed > 0 {
                parts.push(format!(
                    "{} not reviewed in {} current version",
                    plural(t.not_reviewed, "file", "files"),
                    if t.not_reviewed == 1 { "its" } else { "their" }
                ));
            }
            if t.unknown > 0 {
                parts.push(format!(
                    "{} that may have changed since {} last review",
                    plural(t.unknown, "file", "files"),
                    if t.unknown == 1 { "its" } else { "their" }
                ));
            }
        }
        None => parts.push(format!(
            "cannot tell which of {} were reviewed",
            plural(n, "file", "files")
        )),
    }
    let mut words = format!("{what}: {}", parts.join(" and "));
    if n > CHECK_LIMIT {
        words.push_str(&format!("; one check takes {CHECK_LIMIT} of them"));
    }
    Some(step(id, words, true, Answer::Recipe(recipe)))
}

fn reminders(facts: &Facts) -> Vec<Reminder> {
    let mut out = Vec::new();
    if !facts.git_trusted {
        out.push(info(
            REMINDER_GIT_HINTS_OFF,
            "Git hints are off for this project: turn them on to see changes deepsec has not reviewed".to_string(),
            SCREEN_TRUST_GIT,
        ));
        return out;
    }
    let git = match &facts.git {
        None => return out,
        Some(Fact::Unknown(why)) => {
            out.push(info(
                REMINDER_GIT_UNKNOWN,
                format!("Git facts are not available: {}", short(why)),
                SCREEN_GUIDE,
            ));
            return out;
        }
        Some(Fact::Known(g)) => g,
    };
    match &git.uncommitted {
        Fact::Unknown(why) => {
            // The staged files were read on their own: they keep their
            // line.
            let staged = match &git.staged {
                Fact::Known(s) => Some(s),
                Fact::Unknown(_) => None,
            };
            out.push(info(
                REMINDER_UNCOMMITTED_UNKNOWN,
                format!(
                    "Cannot tell which {} not committed: {}",
                    if staged.is_some() {
                        "unstaged or new files are"
                    } else {
                        "files are"
                    },
                    short(why)
                ),
                SCREEN_GUIDE,
            ));
            if let Some(s) = staged {
                let head = format!(
                    "{} staged, not committed{}",
                    plural(s.files, "file", "files"),
                    workspace_note(s, " (", ")")
                );
                if let Some(r) = counted(REMINDER_STAGED, head, s, RECIPE_CHECK_STAGED) {
                    out.push(r);
                }
            }
        }
        Fact::Known(u) => {
            let head = format!(
                "{} changed, not committed ({} staged, {} unstaged, {} new{})",
                plural(u.set.files, "file", "files"),
                u.staged,
                u.unstaged,
                u.new,
                workspace_note(&u.set, "; ", "")
            );
            if let Some(r) = counted(REMINDER_UNCOMMITTED, head, &u.set, RECIPE_CHECK_UNCOMMITTED) {
                out.push(r);
            }
        }
    }
    match &git.upstream {
        Upstream::NoRemote => out.push(info(
            REMINDER_NO_REMOTE,
            "This repository has no remote: nothing here is pushed anywhere".to_string(),
            SCREEN_GUIDE,
        )),
        Upstream::NoUpstream => out.push(info(
            REMINDER_NO_UPSTREAM,
            "This branch has no upstream, so there is nothing to compare a push with".to_string(),
            SCREEN_GUIDE,
        )),
        Upstream::Unknown(why) => out.push(info(
            REMINDER_UPSTREAM_UNKNOWN,
            format!("Cannot tell what is not pushed: {}", short(why)),
            SCREEN_GUIDE,
        )),
        Upstream::Known {
            name,
            ahead,
            behind,
            set,
        } if *ahead > 0 => {
            let head = format!(
                "{} ahead of your copy of {}{}, {}{}",
                plural(*ahead, "commit", "commits"),
                short(name),
                behind_words(*behind),
                plural(set.files, "file changed", "files changed"),
                workspace_note(set, " (", ")")
            );
            if let Some(r) = counted(REMINDER_UNPUSHED, head, set, RECIPE_CHECK_UNPUSHED) {
                out.push(r);
            }
        }
        Upstream::Known { .. } => {}
        Upstream::Counted {
            name,
            ahead,
            behind,
            why,
        } if *ahead > 0 => out.push(info(
            REMINDER_UNPUSHED,
            format!(
                "{} ahead of your copy of {}{}; git cannot list their files here ({})",
                plural(*ahead, "commit", "commits"),
                short(name),
                behind_words(*behind),
                short(why)
            ),
            SCREEN_GUIDE,
        )),
        Upstream::Counted { .. } => {}
    }
    match &git.branch {
        BranchVsDefault::OnDefault => {}
        BranchVsDefault::NoDefault => {
            if git.upstream != Upstream::NoRemote {
                out.push(info(
                    REMINDER_NO_DEFAULT_BRANCH,
                    "No default branch is known, so this branch cannot be compared like a pull request".to_string(),
                    SCREEN_GUIDE,
                ));
            }
        }
        BranchVsDefault::Unknown(why) => out.push(info(
            REMINDER_BRANCH_UNKNOWN,
            format!(
                "Cannot compare this branch with the default branch: {}",
                short(why)
            ),
            SCREEN_GUIDE,
        )),
        BranchVsDefault::Known {
            default_name,
            ahead,
            behind,
            set,
        } if *ahead > 0 => {
            let head = format!(
                "This branch is {} ahead of your copy of {}{}, {}{}",
                plural(*ahead, "commit", "commits"),
                short(default_name),
                behind_words(*behind),
                plural(set.files, "file changed", "files changed"),
                workspace_note(set, " (", ")")
            );
            if let Some(r) = counted(REMINDER_BRANCH, head, set, RECIPE_CHECK_BRANCH) {
                out.push(r);
            }
        }
        BranchVsDefault::Known { .. } => {}
        BranchVsDefault::Counted {
            default_name,
            ahead,
            behind,
            why,
        } if *ahead > 0 => out.push(info(
            REMINDER_BRANCH,
            format!(
                "This branch is {} ahead of your copy of {}{}; git cannot list its files here ({})",
                plural(*ahead, "commit", "commits"),
                short(default_name),
                behind_words(*behind),
                short(why)
            ),
            SCREEN_GUIDE,
        )),
        BranchVsDefault::Counted { .. } => {}
    }
    out
}

/// "2 workspace files left out" between `open` and `close` when git
/// listed files of the deepsec workspace in the set (they are not counted),
/// else nothing.
fn workspace_note(set: &FileSet, open: &str, close: &str) -> String {
    match set.workspace {
        0 => String::new(),
        n => format!(
            "{open}{} left out{close}",
            plural(n, "workspace file", "workspace files")
        ),
    }
}

fn behind_words(behind: Option<usize>) -> String {
    match behind {
        Some(n) if n > 0 => format!(" (behind by {n})"),
        _ => String::new(),
    }
}

fn info(id: &'static str, words: String, screen: &'static str) -> Reminder {
    Reminder {
        id,
        words: one_line(&words),
        count: None,
        costs_money: false,
        answer: Answer::Screen(screen),
    }
}

/// A reminder for a file set, or `None` when nothing in it needs a look.
fn counted(
    id: &'static str,
    head: String,
    set: &FileSet,
    recipe: &'static str,
) -> Option<Reminder> {
    if set.files == 0 {
        return None;
    }
    let (count, tail) = match &set.review {
        Fact::Known(t) => {
            let n = t.not_reviewed + t.unknown;
            let mut tail = format!(
                "{} not reviewed in {} current version",
                t.not_reviewed,
                if t.not_reviewed == 1 { "its" } else { "their" }
            );
            if t.unknown > 0 {
                tail.push_str(&format!(
                    ", {} may have changed since {} last review",
                    t.unknown,
                    if t.unknown == 1 { "its" } else { "their" }
                ));
            }
            // One "left out" number, as the hints list, the recipes screen
            // and the Review show it (SetList::left_out holds both kinds,
            // each with its reason).
            let left = t.left_out + t.not_checked;
            if left > 0 {
                tail.push_str(&format!(
                    ", {left} left out (deepsec-tui does not pass {}; m lists why)",
                    if left == 1 { "it" } else { "them" }
                ));
            }
            // D5: every file of the headline is accounted for, so the
            // parts add up to it.
            if t.reviewed > 0 {
                tail.push_str(&format!(", {} reviewed already", t.reviewed));
            }
            if t.skipped > 0 {
                tail.push_str(&format!(
                    ", {} skipped by deepsec's ignore rules",
                    t.skipped
                ));
            }
            if n == 0 {
                // Nothing a check can pass: a plain line when some files
                // were left out or could not be checked, else
                // nothing.
                if left == 0 {
                    return None;
                }
                return Some(info(id, format!("{head}: {tail}"), SCREEN_GUIDE));
            }
            (n, tail)
        }
        // Git listed only part of the set: a check refuses such a list
        // (SetList::complete), so no count and no paid mark; say how to
        // narrow it.
        Fact::Unknown(why) if !set.complete => {
            return Some(info(
                id,
                format!(
                    "{head}: cannot tell which were reviewed ({}), and a check needs the whole list: narrow it, for example with a process run and a path filter on one folder",
                    short(why)
                ),
                SCREEN_GUIDE,
            ));
        }
        Fact::Unknown(why) => (
            set.files,
            format!("cannot tell which were reviewed ({})", short(why)),
        ),
    };
    Some(Reminder {
        id,
        words: one_line(&format!("{head}: {tail}")),
        count: Some(count),
        costs_money: true,
        answer: Answer::Recipe(recipe),
    })
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// Text from data (a reason, a ref name) shortened to 160 characters.
fn short(text: &str) -> String {
    let t = one_line(text);
    // D3 (final gate): the tool's own reasons (at most 160 characters,
    // such as the split index one) stay whole; a longer text (git's own
    // words) is cut after a whole word.
    const MOST: usize = 160;
    if t.chars().count() > MOST {
        let head: String = t.chars().take(MOST - 1).collect();
        let cut = head
            .rfind(' ')
            .filter(|i| *i > MOST / 2)
            .unwrap_or(head.len());
        format!("{}…", head[..cut].trim_end())
    } else {
        t
    }
}

/// Control characters (line breaks, escapes) become spaces.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

// ---- building the project facts from workspace reads ----

/// The open counts of the closing line from the file summary
/// ([FileSummary::open_by_severity]); low and unknown severities are not
/// named on the line.
pub fn open_counts(summary: &FileSummary) -> OpenCounts {
    let n = |s: Severity| summary.open_by_severity.get(&s).copied().unwrap_or(0);
    OpenCounts {
        critical_high: n(Severity::Critical) + n(Severity::High),
        medium: n(Severity::Medium),
        high_bug: n(Severity::HighBug),
        bug: n(Severity::Bug),
    }
}

/// The setup fact from the setup reader. `setup_alive`: a live process
/// holds the setup lock ([crate::workspace::read_setup_lock_pid]).
pub fn setup_fact(read: &SetupRead, setup_alive: bool) -> SetupFact {
    match read {
        SetupRead::Missing => SetupFact::NeverRan,
        SetupRead::Unreadable(why) => SetupFact::Unknown(why.clone()),
        SetupRead::Read(state) => match state.progress(setup_alive) {
            SetupProgress::Complete => SetupFact::Complete,
            SetupProgress::Running { .. } => SetupFact::Running,
            SetupProgress::Stopped { at, why } => SetupFact::Stopped { at, why },
        },
    }
}

/// Run facts from the run records (newest first, as
/// [crate::workspace::list_runs] returns them), with the caller's liveness
/// check and the file summary (for the files a direct run still holds).
pub fn run_facts(
    runs: &[RunRecord],
    life: impl Fn(&RunRecord) -> Life,
    files: Option<&FileSummary>,
) -> RunFacts {
    // The state of each run follows the one rule (RunState::of): the
    // process while it lives, the record once it is gone; a record from
    // another machine follows deepsec's lock rule (Life).
    let state = |r: &RunRecord| RunState::of(r.phase.as_ref(), || life(r));
    let unfinished = |r: &RunRecord| state(r).is_unfinished();
    let is_running = |r: &&RunRecord| state(r).is_running();
    let running = runs.iter().filter(is_running).count();
    let running_elsewhere = runs
        .iter()
        .filter(is_running)
        .find(|r| life(r) == Life::Elsewhere)
        .map(|r| r.hostname.clone().unwrap_or_default());
    let has_full_scan = runs.iter().any(RunRecord::is_full_scan);
    let newest_process = runs.iter().find(|r| r.kind == Some(RunKind::Process));
    let newest_revalidate = runs
        .iter()
        .find(|r| r.kind == Some(RunKind::Revalidate) && !r.is_triage());
    let newest_triage = runs.iter().find(|r| r.is_triage());
    let stopped = newest_process
        .filter(|r| unfinished(r))
        .or_else(|| newest_revalidate.filter(|r| unfinished(r)))
        .or_else(|| newest_triage.filter(|r| unfinished(r)));
    let interrupted = stopped.map(|r| {
        let run_id = r.run_id.clone();
        match (&r.kind, r.scope()) {
            (Some(RunKind::Process), RunScope::Direct { source }) => Interrupted::Direct {
                files_left: files.map(|f| f.locked_by(&r.run_id)).unwrap_or(0),
                run_id,
                source,
                list_now: None,
            },
            (Some(RunKind::Process), _) => Interrupted::Process { run_id },
            _ if r.is_triage() => Interrupted::Triage { run_id },
            _ => Interrupted::Revalidate { run_id },
        }
    });
    let interrupted_elsewhere = stopped
        .filter(|r| r.phase == Some(RunPhase::Running) && life(r) == Life::ElsewhereOld)
        .map(|r| Elsewhere {
            host: r.hostname.clone().unwrap_or_default(),
            started: r.created_at.clone(),
        });
    RunFacts {
        running,
        running_elsewhere,
        interrupted_elsewhere,
        has_full_scan,
        interrupted,
    }
}

#[cfg(test)]
mod tests;
