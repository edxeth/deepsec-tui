//! Workspace facts some recipes need beyond the guidance, read off the
//! interface thread: the files whose AI review failed, the wave number of a
//! new pass, the file source of a stopped change check and the pass of a
//! stopped AI review.

use crate::advice::{self, Interrupted};
use crate::app::guidance::SetList;
use crate::workspace::{self, Workspace};

/// What [read] found for one project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskFacts {
    /// The project these facts are about.
    pub project: String,
    /// The failed files ([crate::app::guidance::failed_from_summary]).
    pub failed: Result<SetList, String>,
    /// The pass a new-pass recipe runs ([workspace::Passes::next]).
    pub pass: Result<Pass, String>,
    /// Files that wait for their first AI review (status pending).
    pub waiting: Result<usize, String>,
    /// The newest stopped run, when it is a check of chosen files: its
    /// source label (`None` inside when deepsec recorded none). The outer
    /// `None`: no such run.
    pub stopped_check: Result<Option<Option<String>>, String>,
    /// The newest stopped run, when it is a full AI review: the pass its
    /// own history entries name ([workspace::RecordedSoFar::pass]). The
    /// outer `None`: no such run.
    pub stopped_pass: Result<Option<workspace::RunPass>, String>,
    /// The model and thinking level the newest stopped run recorded, for
    /// its re-run (D9); `None` when there is no such run or its record
    /// cannot be read.
    pub(crate) stopped_model: Option<crate::app::screens::runs::Previous>,
}

/// Reads every fact of [DiskFacts], parsing each file record once.
/// Blocking: call it from a job.
pub fn read(ws: &Workspace, project: &str) -> DiskFacts {
    let summary = workspace::summarize_files(ws, project).map_err(|e| e.to_string());
    DiskFacts {
        project: project.to_string(),
        failed: summary
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|s| crate::app::guidance::failed_from_summary(ws, project, s)),
        pass: summary
            .as_ref()
            .map(|s| s.passes.next())
            .map_err(Clone::clone),
        waiting: summary.as_ref().map(|s| s.pending).map_err(Clone::clone),
        stopped_check: stopped_check(ws, project, summary.as_ref().ok()),
        stopped_pass: stopped_pass(ws, project, summary.as_ref().ok()),
        stopped_model: stopped_model(ws, project, summary.as_ref().ok()),
    }
}

/// The model and level of the newest stopped run, as its record holds
/// them (processorConfig.model and .modelConfig.thinkingLevel).
fn stopped_model(
    ws: &Workspace,
    project: &str,
    summary: Option<&workspace::FileSummary>,
) -> Option<crate::app::screens::runs::Previous> {
    let run_id = match interrupted(ws, project, summary).ok()?? {
        Interrupted::Process { run_id }
        | Interrupted::Direct { run_id, .. }
        | Interrupted::Revalidate { run_id }
        | Interrupted::Triage { run_id } => run_id,
    };
    let list = workspace::list_runs(ws, project).ok()?;
    let r = list.runs.into_iter().find(|r| r.run_id == run_id)?;
    Some(crate::app::screens::runs::Previous {
        thinking: crate::app::screens::runs::thinking_of(&ws.data_root, &r.record_path),
        raw_model: r.model.clone(),
        model: r.model,
        settings: None,
        pass: workspace::RunPass::Unknown,
    })
}

pub use crate::workspace::Pass;

/// The pass a new-pass recipe runs: continue the newest pass while a
/// record is left in it, else the next one (deepsec's selection,
/// cli.mjs 72737-72746).
#[cfg(test)]
pub fn next_pass(ws: &Workspace, project: &str) -> Result<Pass, String> {
    workspace::summarize_files(ws, project)
        .map(|s| s.passes.next())
        .map_err(|e| e.to_string())
}

/// The source label of the newest process run when it stopped as a check
/// of chosen files (the run the advice's rerun-direct step names).
pub fn stopped_check(
    ws: &Workspace,
    project: &str,
    summary: Option<&workspace::FileSummary>,
) -> Result<Option<Option<String>>, String> {
    Ok(match interrupted(ws, project, summary)? {
        Some(Interrupted::Direct { source, .. }) => Some(source),
        _ => None,
    })
}

/// The pass of the newest stopped run when it is a full AI review (the run
/// the advice's rerun-process step names).
pub fn stopped_pass(
    ws: &Workspace,
    project: &str,
    summary: Option<&workspace::FileSummary>,
) -> Result<Option<workspace::RunPass>, String> {
    let Some(Interrupted::Process { run_id }) = interrupted(ws, project, summary)? else {
        return Ok(None);
    };
    let ids = std::collections::BTreeSet::from([run_id.clone()]);
    let recorded = workspace::recorded_so_far(ws, project, &ids).map_err(|e| e.to_string())?;
    Ok(Some(recorded.get(&run_id).map_or(
        workspace::RunPass::Unknown,
        workspace::RecordedSoFar::pass,
    )))
}

/// The newest stopped run, as Home's advice names it.
fn interrupted(
    ws: &Workspace,
    project: &str,
    summary: Option<&workspace::FileSummary>,
) -> Result<Option<Interrupted>, String> {
    let list = workspace::list_runs(ws, project).map_err(|e| e.to_string())?;
    let now = crate::app::guidance::now_secs();
    let life = |r: &workspace::RunRecord| crate::app::guidance::life_of(r, summary, now);
    Ok(advice::run_facts(&list.runs, life, summary).interrupted)
}
