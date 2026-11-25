//! Loading the per-file records (`files/**/*.json`) of a project.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::discovery::Workspace;
use super::error::WorkspaceError;
use super::json::Fields;
use super::model::{
    AnalysisInfo, AnalysisPhase, Confidence, ErrorRecord, FileStatus, Finding, LoadWarning, Owners,
    Person, Revalidation, Severity, Triage, TriagePriority, Verdict,
};
use super::read::{DataReader, json_error};

/// Everything read from a project's file records.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FindingsLoad {
    /// All findings, in file path order, then in file order.
    pub findings: Vec<Finding>,
    /// Records with `status: "error"`.
    pub error_records: Vec<ErrorRecord>,
    /// Number of `.json` files found under `files/`, parsed or not.
    pub record_files: usize,
    /// Records per status text (`pending`, `analyzed`, ...); records
    /// without a readable status are counted under `"(missing)"`.
    pub status_counts: BTreeMap<String, usize>,
    /// Slugs seen in `candidates[].vulnSlug` (matcher slugs that fired).
    pub candidate_slugs: BTreeSet<String>,
    /// One entry per file or field problem; the load continues past them.
    pub warnings: Vec<LoadWarning>,
}

/// Loads all findings of a project from `<data_root>/<project_id>/files/`.
///
/// A missing `files/` directory gives an empty result. A file that cannot be
/// read or parsed (deepsec writes records in place, so a read during a run can
/// see a partial file) becomes a warning. Unknown fields are ignored; unknown
/// enum values are kept as text.
pub fn load_findings(ws: &Workspace, project_id: &str) -> Result<FindingsLoad, WorkspaceError> {
    let files_dir = ws.project_data_dir(project_id)?.join("files");
    let mut paths = Vec::new();
    match collect_json_files(&files_dir, &mut paths) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound && paths.is_empty() => {
            return Ok(FindingsLoad::default());
        }
        Err(source) => {
            return Err(WorkspaceError::Io {
                operation: "read file records directory",
                path: files_dir,
                source,
            });
        }
    }
    paths.sort();

    let mut load = FindingsLoad {
        record_files: paths.len(),
        ..FindingsLoad::default()
    };
    let reader = DataReader::new(&ws.data_root);
    for path in &paths {
        let relative = fallback_file_path(&files_dir, path);
        read_record(&reader, path, &relative, &mut load);
    }
    Ok(load)
}

pub(super) fn collect_json_files(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect_json_files(&entry.path(), out)?;
        } else if entry.file_name().to_string_lossy().ends_with(".json") {
            out.push(entry.path());
        }
    }
    Ok(())
}

/// The source path implied by the record location: `files/<path>.json`.
fn fallback_file_path(files_dir: &Path, record: &Path) -> String {
    let rel = record.strip_prefix(files_dir).unwrap_or(record);
    let text = rel.to_string_lossy().replace('\\', "/");
    text.strip_suffix(".json").unwrap_or(&text).to_string()
}

fn read_record(reader: &DataReader, path: &Path, fallback_path: &str, load: &mut FindingsLoad) {
    let bytes = match reader.read(path) {
        Ok(b) => b,
        Err(message) => {
            load.warnings.push(LoadWarning {
                path: path.to_path_buf(),
                message,
            });
            return;
        }
    };
    let value: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => {
            load.warnings.push(LoadWarning {
                path: path.to_path_buf(),
                message: json_error(&e),
            });
            return;
        }
    };
    let Some(obj) = value.as_object() else {
        load.warnings.push(LoadWarning {
            path: path.to_path_buf(),
            message: "expected a JSON object".to_string(),
        });
        return;
    };

    let warnings = &mut load.warnings;
    let mut f = Fields::new(obj, String::new(), path, warnings);
    let file_path = f
        .string("filePath", true)
        .unwrap_or_else(|| fallback_path.to_string());
    let status = f.string("status", true).map(|s| FileStatus::parse(&s));
    let last_scanned_at = f.string("lastScannedAt", false);
    let last_scanned_run_id = f.string("lastScannedRunId", false);

    let candidates = f
        .array("candidates", false)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    for candidate in candidates {
        if let Some(slug) = candidate.get("vulnSlug").and_then(Value::as_str) {
            load.candidate_slugs.insert(slug.to_string());
        }
    }

    let history: Vec<AnalysisInfo> = f
        .array("analysisHistory", false)
        .map(|items| {
            items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| {
                    let prefix = format!("analysisHistory[{i}]");
                    match item.as_object() {
                        Some(o) => Some(read_analysis(o, prefix, path, f.warnings())),
                        None => {
                            f.warn(&format!("analysisHistory[{i}]"), "expected an object");
                            None
                        }
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let owners = f
        .object("gitInfo", false)
        .map(|git| read_owners(git, path, f.warnings()))
        .unwrap_or_default();

    let raw_findings = f.array("findings", true).map(Vec::as_slice).unwrap_or(&[]);
    let finding_count = raw_findings.len();
    let base = FileContext {
        file_path: &file_path,
        record_path: path,
        status: status.as_ref(),
        last_scanned_at: last_scanned_at.as_deref(),
        history: &history,
        owners: &owners,
    };
    for (index, raw) in raw_findings.iter().enumerate() {
        let prefix = format!("findings[{index}]");
        match raw.as_object() {
            Some(o) => {
                if let Some(finding) = read_finding(o, index, prefix, &base, f.warnings()) {
                    load.findings.push(finding);
                }
            }
            None => f.warn(&prefix, "expected an object; finding skipped"),
        }
    }

    let status_key = status
        .as_ref()
        .map(|s| s.as_str().to_string())
        .unwrap_or_else(|| "(missing)".to_string());
    *load.status_counts.entry(status_key).or_insert(0) += 1;

    if status == Some(FileStatus::Error) {
        load.error_records.push(ErrorRecord {
            file_path,
            record_path: path.to_path_buf(),
            last_scanned_at,
            last_scanned_run_id,
            candidate_count: candidates.len(),
            finding_count,
            last_analysis: history.last().cloned(),
        });
    }
}

struct FileContext<'a> {
    file_path: &'a str,
    record_path: &'a Path,
    status: Option<&'a FileStatus>,
    last_scanned_at: Option<&'a str>,
    history: &'a [AnalysisInfo],
    owners: &'a Owners,
}

fn read_analysis(
    obj: &Map<String, Value>,
    prefix: String,
    path: &Path,
    warnings: &mut Vec<LoadWarning>,
) -> AnalysisInfo {
    let mut f = Fields::new(obj, prefix, path, warnings);
    AnalysisInfo {
        run_id: f.string("runId", true),
        investigated_at: f.string("investigatedAt", true),
        agent_type: f.string("agentType", true),
        model: f.string("model", true),
        phase: f.string("phase", false).map(|p| AnalysisPhase::parse(&p)),
        reinvestigate_marker: f.integer("reinvestigateMarker", false),
        cost_usd: f.number("costUsd", false),
        finding_count: f.number("findingCount", false),
    }
}

fn read_person(value: &Value) -> Option<Person> {
    let obj = value.as_object()?;
    let text = |k: &str| obj.get(k).and_then(Value::as_str).map(str::to_string);
    Some(Person {
        name: text("name"),
        email: text("email"),
    })
}

fn read_owners(git: &Map<String, Value>, path: &Path, warnings: &mut Vec<LoadWarning>) -> Owners {
    let mut f = Fields::new(git, "gitInfo".to_string(), path, warnings);
    let recent_committers = f
        .array("recentCommitters", false)
        .map(|items| items.iter().filter_map(read_person).collect())
        .unwrap_or_default();
    let mut owners = Owners {
        recent_committers,
        ..Owners::default()
    };
    if let Some(ownership) = f.object("ownership", false) {
        let mut o = Fields::new(ownership, f.child_prefix("ownership"), path, f.warnings());
        owners.contributors = o
            .array("contributors", false)
            .map(|items| items.iter().filter_map(read_person).collect())
            .unwrap_or_default();
        owners.teams = o
            .array("escalationTeams", false)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|t| {
                        t.get("slug")
                            .and_then(Value::as_str)
                            .or_else(|| t.get("name").and_then(Value::as_str))
                            .map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
    owners
}

fn read_finding(
    obj: &Map<String, Value>,
    index: usize,
    prefix: String,
    ctx: &FileContext<'_>,
    warnings: &mut Vec<LoadWarning>,
) -> Option<Finding> {
    let mut f = Fields::new(obj, prefix, ctx.record_path, warnings);
    let title = f.string("title", true);
    let severity = f.string("severity", true).map(|s| Severity::parse(&s));
    let (Some(title), Some(severity)) = (title, severity) else {
        f.warn("", "finding skipped: it has no usable title or severity");
        return None;
    };
    let vuln_slug = f.string("vulnSlug", true).unwrap_or_default();
    let description = f.string("description", true).unwrap_or_default();
    let recommendation = f.string("recommendation", true).unwrap_or_default();
    let line_numbers = f.line_numbers("lineNumbers", true);
    let confidence = f.string("confidence", true).map(|c| Confidence::parse(&c));
    let finding_id = f.string("findingId", false);
    let produced_by_run_id = f.string("producedByRunId", false);

    let revalidation = f.object("revalidation", false).and_then(|r| {
        let prefix = f.child_prefix("revalidation");
        let path = f.path();
        read_revalidation(r, prefix, path, f.warnings())
    });
    let triage = f.object("triage", false).and_then(|t| {
        let prefix = f.child_prefix("triage");
        let path = f.path();
        read_triage(t, prefix, path, f.warnings())
    });

    let discovery = discovery_entry(ctx.history, produced_by_run_id.as_deref()).cloned();

    Some(Finding {
        finding_id,
        file_path: ctx.file_path.to_string(),
        record_path: ctx.record_path.to_path_buf(),
        index_in_file: index,
        severity,
        vuln_slug,
        title,
        description,
        recommendation,
        line_numbers,
        confidence,
        revalidation,
        triage,
        produced_by_run_id,
        discovery,
        file_status: ctx.status.cloned(),
        last_scanned_at: ctx.last_scanned_at.map(str::to_string),
        owners: ctx.owners.clone(),
    })
}

/// The process entry of the producing run; without `producedByRunId` (older
/// records), the first process entry of the file.
fn discovery_entry<'a>(
    history: &'a [AnalysisInfo],
    run_id: Option<&str>,
) -> Option<&'a AnalysisInfo> {
    match run_id {
        Some(id) => history
            .iter()
            .find(|h| h.is_process() && h.run_id.as_deref() == Some(id)),
        None => history.iter().find(|h| h.is_process()),
    }
}

fn read_revalidation(
    obj: &Map<String, Value>,
    prefix: String,
    path: &Path,
    warnings: &mut Vec<LoadWarning>,
) -> Option<Revalidation> {
    let mut f = Fields::new(obj, prefix, path, warnings);
    let verdict = f.string("verdict", true).map(|v| Verdict::parse(&v));
    let Some(verdict) = verdict else {
        f.warn("", "revalidation ignored: it has no verdict");
        return None;
    };
    Some(Revalidation {
        verdict,
        reasoning: f.string("reasoning", true).unwrap_or_default(),
        adjusted_severity: f
            .string("adjustedSeverity", false)
            .map(|s| Severity::parse(&s)),
        duplicate_of: f.string("duplicateOf", false),
        revalidated_at: f.string("revalidatedAt", true),
        run_id: f.string("runId", true),
        model: f.string("model", true),
    })
}

fn read_triage(
    obj: &Map<String, Value>,
    prefix: String,
    path: &Path,
    warnings: &mut Vec<LoadWarning>,
) -> Option<Triage> {
    let mut f = Fields::new(obj, prefix, path, warnings);
    let priority = f
        .string("priority", true)
        .map(|p| TriagePriority::parse(&p));
    let Some(priority) = priority else {
        f.warn("", "triage ignored: it has no priority");
        return None;
    };
    Some(Triage {
        priority,
        exploitability: f.string("exploitability", true),
        impact: f.string("impact", true),
        reasoning: f.string("reasoning", true).unwrap_or_default(),
        triaged_at: f.string("triagedAt", true),
        model: f.string("model", true),
    })
}
