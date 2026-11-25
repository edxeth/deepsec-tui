//! Loading run records (`runs/<runId>.json`).

use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value;

use super::discovery::Workspace;
use super::error::WorkspaceError;
use super::json::Fields;
use super::model::{InvocationMode, LoadWarning, RunKind, RunPhase, RunRecord, RunStats, ScanMode};
use super::read::{DataReader, is_valid_run_id, json_error};

/// Result of [`list_runs`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunList {
    /// Newest `createdAt` first (as deepsec's `listRunMetas`); records without
    /// `createdAt` last, then by run id.
    pub runs: Vec<RunRecord>,
    pub warnings: Vec<LoadWarning>,
}

/// Lists the run records of a project. A missing `runs/` directory gives an
/// empty list; an unreadable record becomes a warning.
pub fn list_runs(ws: &Workspace, project_id: &str) -> Result<RunList, WorkspaceError> {
    let dir = ws.project_data_dir(project_id)?.join("runs");
    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(RunList::default()),
        Err(source) => {
            return Err(WorkspaceError::Io {
                operation: "read runs directory",
                path: dir,
                source,
            });
        }
    };
    let mut list = RunList::default();
    let reader = DataReader::new(&ws.data_root);
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_file = entry.file_type().map(|t| t.is_file()).unwrap_or(false);
        let Some(stem) = name.strip_suffix(".json").filter(|_| is_file) else {
            continue;
        };
        // A run id is used as --run-id and as a file name; one that
        // does not have the run-id shape is never used (audit 3).
        if !is_valid_run_id(stem) {
            list.warnings.push(LoadWarning {
                path: entry.path(),
                message: "file name is not a valid run id; skipped".to_string(),
            });
            continue;
        }
        if let Some(run) = read_run(&reader, &entry.path(), stem, &mut list.warnings) {
            list.runs.push(run);
        }
    }
    list.runs
        .sort_by(|a, b| match (&a.created_at, &b.created_at) {
            (Some(x), Some(y)) => y.cmp(x).then_with(|| a.run_id.cmp(&b.run_id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.run_id.cmp(&b.run_id),
        });
    Ok(list)
}

fn read_run(
    reader: &DataReader,
    path: &Path,
    stem: &str,
    warnings: &mut Vec<LoadWarning>,
) -> Option<RunRecord> {
    let parsed = reader
        .read(path)
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).map_err(|e| json_error(&e)));
    let value = match parsed {
        Ok(v) => v,
        Err(message) => {
            warnings.push(LoadWarning {
                path: path.to_path_buf(),
                message,
            });
            return None;
        }
    };
    let Some(obj) = value.as_object() else {
        warnings.push(LoadWarning {
            path: path.to_path_buf(),
            message: "expected a JSON object".to_string(),
        });
        return None;
    };
    let mut f = Fields::new(obj, String::new(), path, warnings);
    let run_id = match f.string("runId", true) {
        Some(id) if !is_valid_run_id(&id) => {
            f.warn(
                "runId",
                "is not a valid run id; the file name is used instead",
            );
            stem.to_string()
        }
        Some(id) => {
            if id != stem {
                f.warn(
                    "runId",
                    &format!("{id:?} differs from the file name {stem:?}"),
                );
            }
            id
        }
        None => stem.to_string(),
    };
    let pid = f.integer("pid", false).and_then(|p| u64::try_from(p).ok());
    let mut run = RunRecord {
        run_id,
        record_path: path.to_path_buf(),
        project_id: f.string("projectId", true),
        kind: f.string("type", true).map(|t| RunKind::parse(&t)),
        phase: f.string("phase", true).map(|p| RunPhase::parse(&p)),
        created_at: f.string("createdAt", true),
        completed_at: f.string("completedAt", false),
        pid,
        hostname: f.string("hostname", false),
        agent_type: None,
        model: None,
        matcher_slugs: Vec::new(),
        scan_mode: None,
        scan_source: None,
        scan_file_count: None,
        invocation_mode: None,
        process_source: None,
        stats: RunStats::default(),
    };
    if let Some(processor) = f.object("processorConfig", false) {
        let mut p = Fields::new(processor, "processorConfig".to_string(), path, f.warnings());
        run.agent_type = p.string("agentType", true);
        run.model = p.string("model", true);
        run.invocation_mode = p
            .string("invocationMode", false)
            .map(|m| InvocationMode::parse(&m));
        run.process_source = p.string("source", false);
    }
    if let Some(scanner) = f.object("scannerConfig", false) {
        let mut s = Fields::new(scanner, "scannerConfig".to_string(), path, f.warnings());
        run.matcher_slugs = s.strings("matcherSlugs", true);
        run.scan_mode = s.string("mode", false).map(|m| ScanMode::parse(&m));
        run.scan_source = s.string("source", false);
        run.scan_file_count = s.number("fileCount", false);
    }
    if let Some(stats) = f.object("stats", true) {
        let mut s = Fields::new(stats, "stats".to_string(), path, f.warnings());
        run.stats = RunStats {
            files_scanned: s.number("filesScanned", false),
            candidates_found: s.number("candidatesFound", false),
            files_processed: s.number("filesProcessed", false),
            findings_count: s.number("findingsCount", false),
            total_cost_usd: s.number("totalCostUsd", false),
            total_input_tokens: s.number("totalInputTokens", false),
            total_output_tokens: s.number("totalOutputTokens", false),
            total_duration_ms: s.number("totalDurationMs", false),
            findings_revalidated: s.number("findingsRevalidated", false),
            true_positives: s.number("truePositives", false),
            false_positives: s.number("falsePositives", false),
            fixed: s.number("fixed", false),
            uncertain: s.number("uncertain", false),
            duplicates: s.number("duplicates", false),
        };
    }
    Some(run)
}
