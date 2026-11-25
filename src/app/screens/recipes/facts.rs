//! Workspace facts some recipes need beyond the guidance, read off the
//! interface thread: the files whose AI review failed, the wave number of a
//! new pass and the file source of a stopped change check.

use crate::advice::{self, Interrupted, Life};
use crate::app::guidance::SetList;
use crate::app::launch::{RunLife, run_life};
use crate::workspace::{self, Workspace};

/// What [read] found for one project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskFacts {
    /// The project these facts are about.
    pub project: String,
    /// The failed files ([failed_set]).
    pub failed: Result<SetList, String>,
    /// The pass a new-pass recipe runs ([workspace::Passes::next]).
    pub pass: Result<Pass, String>,
    /// The newest stopped run, when it is a check of chosen files: its
    /// source label (`None` inside when deepsec recorded none). The outer
    /// `None`: no such run.
    pub stopped_check: Result<Option<Option<String>>, String>,
}

/// Reads every fact of [DiskFacts], parsing each file record once
/// (review GLM F5). Blocking: call it from a job.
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
        stopped_check: stopped_check(ws, project),
    }
}

pub use crate::app::guidance::failed_set;
pub use crate::workspace::Pass;

/// The pass a new-pass recipe runs: continue the newest pass while a
/// record is left in it, else the next one (review F2; deepsec's selection,
/// cli.mjs 72737-72746).
#[cfg(test)]
pub fn next_pass(ws: &Workspace, project: &str) -> Result<Pass, String> {
    workspace::summarize_files(ws, project)
        .map(|s| s.passes.next())
        .map_err(|e| e.to_string())
}

fn life(r: &workspace::RunRecord) -> Life {
    match run_life(r.pid, r.hostname.as_deref()) {
        RunLife::Alive => Life::Alive,
        RunLife::Dead => Life::Dead,
        RunLife::Elsewhere(_) => Life::Elsewhere,
    }
}

/// The source label of the newest process run when it stopped as a check
/// of chosen files (the run the advice's rerun-direct step names).
pub fn stopped_check(ws: &Workspace, project: &str) -> Result<Option<Option<String>>, String> {
    let list = workspace::list_runs(ws, project).map_err(|e| e.to_string())?;
    Ok(
        match advice::run_facts(&list.runs, life, None).interrupted {
            Some(Interrupted::Direct { source, .. }) => Some(source),
            _ => None,
        },
    )
}
