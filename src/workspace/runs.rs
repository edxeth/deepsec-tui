//! Loading run records (`runs/<runId>.json`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value;

use super::discovery::Workspace;
use super::error::WorkspaceError;
use super::findings::collect_json_files;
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

/// What the file records hold for one run (Past runs, item 2 of the stop
/// run of 2026-11-25): deepsec writes a run's totals only at its end, so a
/// run that ended early or was killed has none, while the batches it
/// finished are in the file records. The cost leaves out a batch lost at
/// the stop: deepsec records nothing for it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RecordedSoFar {
    /// Files with an `analysisHistory` entry of the run.
    pub files_analyzed: u64,
    /// Findings with `producedByRunId` = the run.
    pub findings: u64,
    /// Sum of the entries' `costUsd`; None when no entry has one.
    pub cost_usd: Option<f64>,
    /// Entries of the run without a cost (the real total is higher).
    pub entries_without_cost: u64,
    /// The `reinvestigateMarker` values of the run's entries (deepsec
    /// writes one on each entry of `process --reinvestigate N`, cli.mjs
    /// 72935, and none otherwise).
    pub markers: BTreeSet<u64>,
    /// Entries of the run without a marker.
    pub unmarked: u64,
}

/// Which pass a `process` run was, from its own history entries: deepsec's
/// run record holds none of the run's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunPass {
    /// Its entries carry no marker: a plain review (or `--reinvestigate`
    /// without a number, which writes none either).
    Plain,
    /// Its entries carry marker N: `--reinvestigate N`.
    Pass(u64),
    /// No entry of the run (nothing of it finished), or entries that
    /// disagree: the records cannot tell.
    #[default]
    Unknown,
}

impl RecordedSoFar {
    /// Nothing of the run is in the file records.
    pub fn is_empty(&self) -> bool {
        self.files_analyzed == 0 && self.findings == 0 && self.cost_usd.is_none()
    }

    /// The pass the run was, by its entries.
    pub fn pass(&self) -> RunPass {
        match (self.markers.len(), self.unmarked) {
            (0, 0) => RunPass::Unknown,
            (0, _) => RunPass::Plain,
            (1, 0) => self
                .markers
                .first()
                .map_or(RunPass::Unknown, |&m| RunPass::Pass(m)),
            _ => RunPass::Unknown,
        }
    }
}

/// [`RecordedSoFar`] for each of `run_ids` (every id gets an entry), from
/// one pass over the project's file records. A record that cannot be read
/// is left out (summarize_files reports it).
pub fn recorded_so_far(
    ws: &Workspace,
    project_id: &str,
    run_ids: &BTreeSet<String>,
) -> Result<BTreeMap<String, RecordedSoFar>, WorkspaceError> {
    let mut out: BTreeMap<String, RecordedSoFar> = run_ids
        .iter()
        .map(|id| (id.clone(), RecordedSoFar::default()))
        .collect();
    if run_ids.is_empty() {
        return Ok(out);
    }
    let files_dir = ws.project_data_dir(project_id)?.join("files");
    let mut paths = Vec::new();
    match collect_json_files(&files_dir, &mut paths) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound && paths.is_empty() => return Ok(out),
        Err(source) => {
            return Err(WorkspaceError::Io {
                operation: "read file records directory",
                path: files_dir,
                source,
            });
        }
    }
    let reader = DataReader::new(&ws.data_root);
    for path in &paths {
        let Ok(Value::Object(rec)) = reader
            .read(path)
            .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| json_error(&e)))
        else {
            continue;
        };
        add_record(&rec, &mut out);
    }
    Ok(out)
}

fn add_record(rec: &serde_json::Map<String, Value>, out: &mut BTreeMap<String, RecordedSoFar>) {
    let mut analyzed = BTreeSet::new();
    let entries = rec.get("analysisHistory").and_then(Value::as_array);
    for entry in entries.into_iter().flatten() {
        let Some(id) = entry.get("runId").and_then(Value::as_str) else {
            continue;
        };
        let Some(sum) = out.get_mut(id) else { continue };
        if analyzed.insert(id) {
            sum.files_analyzed += 1;
        }
        if entry.get("phase").and_then(Value::as_str) != Some("revalidate") {
            match entry.get("reinvestigateMarker").and_then(Value::as_u64) {
                Some(m) => {
                    sum.markers.insert(m);
                }
                None => sum.unmarked += 1,
            }
        }
        match entry
            .get("costUsd")
            .and_then(Value::as_f64)
            .filter(|c| c.is_finite() && *c >= 0.0)
        {
            Some(c) => sum.cost_usd = Some(sum.cost_usd.unwrap_or(0.0) + c),
            None => sum.entries_without_cost += 1,
        }
    }
    let findings = rec.get("findings").and_then(Value::as_array);
    for f in findings.into_iter().flatten() {
        if let Some(sum) = f
            .get("producedByRunId")
            .and_then(Value::as_str)
            .and_then(|id| out.get_mut(id))
        {
            sum.findings += 1;
        }
    }
}
