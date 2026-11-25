//! Workspace facts some recipes need beyond the guidance, read off the
//! interface thread: the files whose AI review failed, the wave number of a
//! new pass and the file source of a stopped change check.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::advice::{self, Interrupted, Life};
use crate::app::guidance::SetList;
use crate::app::launch::{RunLife, run_life};
use crate::deepsec::FAILED_LIMIT;
use crate::workspace::{self, Workspace};

/// What [read] found for one project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskFacts {
    /// The project these facts are about.
    pub project: String,
    /// The failed files ([failed_set]).
    pub failed: Result<SetList, String>,
    /// The wave number of a new pass ([next_wave]).
    pub wave: Result<u64, String>,
    /// The newest stopped run, when it is a check of chosen files: its
    /// source label (`None` inside when deepsec recorded none). The outer
    /// `None`: no such run.
    pub stopped_check: Result<Option<Option<String>>, String>,
}

/// Reads every fact of [DiskFacts]. Blocking: call it from a job.
pub fn read(ws: &Workspace, project: &str) -> DiskFacts {
    DiskFacts {
        project: project.to_string(),
        failed: failed_set(ws, project),
        wave: next_wave(ws, project),
        stopped_check: stopped_check(ws, project),
    }
}

/// The failed-files set, by the rule the launch uses to list it again:
/// `files` is the `filePath` of every file record with status `error`,
/// sorted and without repeats; `to_check` is the first
/// [FAILED_LIMIT] of them. Keep it equal to the launch's own
/// `guidance::failed_set`; at the join this should call that one.
pub fn failed_set(ws: &Workspace, project: &str) -> Result<SetList, String> {
    let load = workspace::load_findings(ws, project).map_err(|e| e.to_string())?;
    let files: BTreeSet<PathBuf> = load
        .error_records
        .iter()
        .map(|r| PathBuf::from(&r.file_path))
        .collect();
    let files: Vec<PathBuf> = files.into_iter().collect();
    let to_check = files.iter().take(FAILED_LIMIT).cloned().collect();
    Ok(SetList {
        files,
        to_check,
        more: 0,
        deleted: 0,
    })
}

/// The wave of a new pass: the highest `reinvestigateMarker` in the
/// `analysisHistory` of the project's file records, plus 1 (1 when there is
/// none). A record that cannot be read is skipped (deepsec may be writing
/// it); the pass then may reuse a wave, which only continues that pass.
pub fn next_wave(ws: &Workspace, project: &str) -> Result<u64, String> {
    let dir = ws
        .project_data_dir(project)
        .map_err(|e| e.to_string())?
        .join("files");
    let mut paths = Vec::new();
    collect(&dir, &mut paths).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut top: u64 = 0;
    for p in paths {
        let Ok(bytes) = workspace::read_record(&ws.data_root, &p) else {
            continue;
        };
        let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let history = v.get("analysisHistory").and_then(Value::as_array);
        for h in history.into_iter().flatten() {
            if let Some(n) = h.get("reinvestigateMarker").and_then(Value::as_u64) {
                top = top.max(n);
            }
        }
    }
    Ok(top.saturating_add(1))
}

/// The `.json` files below dir, without following symbolic links. A
/// missing folder has none.
fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for e in entries {
        let e = e?;
        let kind = e.file_type()?;
        let path = e.path();
        if kind.is_dir() {
            collect(&path, out)?;
        } else if kind.is_file() && path.extension().is_some_and(|x| x == "json") {
            out.push(path);
        }
    }
    Ok(())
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
