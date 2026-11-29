//! The workspace facts of a project, with the rules the advice cannot
//! know (a setup stopped on purpose, a setup the user moved on from, a
//! stopped check's list now).

use super::*;

/// A stopped check of chosen files: how many files the check that makes
/// the same kind of list would pass now (`count` gives it for a recipe's
/// file set when it is known). The advice holds the re-run only while that
/// is more than none.
pub(super) fn fill_list_now(
    p: &mut ProjectFacts,
    count: impl Fn(crate::deepsec::FileSet) -> Option<usize>,
) {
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

/// Processes the facts depend on, each with whether it lived.
pub(super) type Lives = Vec<(u64, bool)>;

/// The project facts, the file summary they came from and the processes
/// they depend on ([super::watch::lives_of]); `None` when `keep_going`
/// stopped the read.
pub(super) fn project_facts(
    ws: &Workspace,
    id: &str,
    keep_going: &dyn Fn() -> bool,
) -> Option<(ProjectFacts, Option<workspace::FileSummary>, Lives)> {
    let setup_pid = workspace::read_setup_lock_pid(ws);
    let runs = workspace::list_runs(ws, id).map(|l| l.runs);
    let lives = super::watch::lives_of(runs.as_deref().unwrap_or(&[]), setup_pid);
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
    let setup_alive = setup_pid.is_some_and(|pid| run_life(Some(pid), None) == RunLife::Alive);
    let setup = moved_on(
        setup_fact(&setup_read, setup_alive),
        &setup_read,
        runs.as_ref().ok().map(Vec::as_slice),
    );
    // The open counts need only the file records.
    let open = match &summary {
        Ok(s) => Fact::Known(advice::open_counts(s)),
        Err(e) => Fact::Unknown(e.to_string()),
    };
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
            open,
        },
        summary.ok(),
        lives,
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

/// A stopped setup the user has moved on from: a run the user started
/// after the stop (the time of `lastError`, else the checkpoint's
/// `updatedAt`): a full scan whose record says done, or a process run.
/// The files those runs left are what the advice names then, not setup.
///
/// Setup's own runs never count: the runs the state
/// names (`baselineScanRunId`, `finalScanRunId`, `processRunId`), and a
/// scan that is not done. A setup killed during its own scan leaves the
/// phase running with `updatedAt` from the phase's start (startPhase,
/// cli.mjs 76560-76569) and a scan record written a moment later that
/// stays "running" (scan, 66626-66633); deepsec names a scan in the state
/// only once it finished (77078, 77183).
pub(super) fn moved_on(fact: SetupFact, read: &SetupRead, runs: Option<&[RunRecord]>) -> SetupFact {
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
    let own = [
        &state.baseline_scan_run_id,
        &state.final_scan_run_id,
        &state.process_run_id,
    ];
    let later = runs.iter().any(|r| {
        let users = if r.is_full_scan() {
            r.phase == Some(workspace::RunPhase::Done)
        } else {
            r.kind == Some(workspace::RunKind::Process)
        };
        users
            && !own
                .iter()
                .any(|id| id.as_deref() == Some(r.run_id.as_str()))
            && r.created_at.as_deref().is_some_and(|t| t > stop.as_str())
    });
    if later { SetupFact::Complete } else { fact }
}
