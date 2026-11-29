//! Facts about a project's file records for the "what now" advice: counts by
//! status, unchecked findings by severity, and whether a file's current
//! content is the version deepsec reviewed.
//!
//! # Content check
//!
//! deepsec stores in each file record the `fileHash` of the content it
//! scanned (cli.mjs `scanFiles` for direct mode, the regex scanner for a
//! full scan): the file is read as UTF-8 text (`readFileSync(path,
//! "utf-8")`: invalid bytes become U+FFFD, a byte-order mark is kept),
//! every CRLF becomes LF, and the SHA-256 of that text's UTF-8 bytes is
//! stored as 64 lowercase hex digits. Direct mode stores `""` for an empty
//! file. A full scan writes a record only for files a matcher hit; direct
//! mode writes one for every file it is given, except those its ignore list
//! skips (cli.mjs `IGNORE_DIRS`, unless `--no-ignore`).
//!
//! A scan overwrites `fileHash` and `lastScannedAt` but never sets an
//! analyzed record back to pending, so "reviewed in its current
//! version" needs three things: the hash matches, the status is
//! `analyzed`, and the newest process entry of `analysisHistory` is not
//! older than `lastScannedAt`. When the file was scanned again after its
//! last review, deepsec does not record which version was reviewed; the
//! answer is then [`Reviewed::Unknown`].
//!
//! # Two questions
//!
//! 1. May this path go on a list at all? No ([`Reviewed::Refused`]) when the
//!    name is not a plain path inside the project, the path is or passes a
//!    symbolic link (deepsec's list reader follows links, cli.mjs
//!    78883-78885, so it could read a file outside the project), it is not
//!    a regular file, it is larger than the per-file cap, or it cannot be
//!    read. Such a file is never passed and the caller says why.
//! 2. Was it reviewed in its current version? Yes, no, or
//!    [`Reviewed::Unknown`]. An unknown file is offered to a check: its
//!    one cause after the refusals is "scanned again after its last
//!    review" (or a record without times), and a direct-mode run reviews
//!    every file it is given again (`inForceMode`, cli.mjs 72809), so the
//!    check pays again for it; after that review the record has a review
//!    newer than its scan and the file is judged again. A path past a
//!    limit of [`check_paths`], or whose record cannot be read, is "not
//!    checked" and is not offered.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Component, Path};

use serde_json::Value;

use super::discovery::Workspace;
use super::error::WorkspaceError;
use super::findings::collect_json_files;
use super::model::{FileStatus, LoadWarning, RunPhase, RunRecord, Severity, Verdict};
use super::read::{DataReader, json_error, open_record, read_record};
use super::sha256::sha256_hex;

/// Counts over a project's file records, from [`summarize_files`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FileSummary {
    /// `.json` files found under `files/`.
    pub record_files: usize,
    /// Records that could not be read or parsed (see `warnings`).
    pub unreadable: usize,
    pub pending: usize,
    pub analyzed: usize,
    pub error: usize,
    /// `processing` records per `lockedByRunId`, for records that also
    /// carry `lockedAt`.
    pub processing_by_run: BTreeMap<String, usize>,
    /// The newest `lockedAt` of those records per run, in seconds since
    /// the epoch (deepsec takes a lock back an hour after it was taken).
    pub newest_lock_by_run: BTreeMap<String, i64>,
    /// `processing` records without a lock owner or lock time; deepsec's
    /// `isReclaimableLock` hands them to the next `process`.
    pub processing_unlocked: usize,
    /// Records with a missing or unknown status.
    pub other_status: usize,
    /// Findings without a `revalidation` object, per severity (what plain
    /// `revalidate` takes: cli.mjs `if (!force && f2.revalidation) return
    /// false`).
    pub unchecked_by_severity: BTreeMap<Severity, usize>,
    /// Open findings per severity, as the findings browser's "open" filter
    /// keeps them: a finding with a title and a severity whose
    /// `revalidation.verdict` is not fixed, false-positive, accepted-risk
    /// or duplicate (deepsec export leaves those out without
    /// --include-resolved, cli.mjs 74447).
    pub open_by_severity: BTreeMap<Severity, usize>,
    pub warnings: Vec<LoadWarning>,
    /// `filePath` of every record with status `error`, sorted, no repeats.
    pub error_paths: Vec<String>,
    /// The `--reinvestigate` waves (see [`Passes`]).
    pub passes: Passes,
    /// The version fields of every record, by the record's path below
    /// `files/` without `.json` (cli.mjs fileRecordPath), or why they
    /// cannot be used. Lets [`check_paths_in`] judge files without reading
    /// the records again (one parse per gathering).
    pub versions: BTreeMap<String, Result<RecordVersion, String>>,
}

/// The agent every run of deepsec-tui uses (`--agent pi`); deepsec counts
/// a wave per agent.
pub const PASS_AGENT: &str = "pi";

/// The waves of `process --reinvestigate <N>` over a project's records.
/// deepsec takes every record without a productive entry of wave N by the
/// same agent: `usage.outputTokens > 0`, the same `agentType`, not a
/// revalidation, `reinvestigateMarker === N` (cli.mjs 72737-72746).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Passes {
    /// The highest marker of an entry of [`PASS_AGENT`] that is not a
    /// revalidation (the newest pass that was started).
    pub top: Option<u64>,
    /// Per wave, the records done in it by deepsec's rule.
    pub done: BTreeMap<u64, usize>,
    /// Records read (each is in a wave or not).
    pub records: usize,
}

/// The pass a new-pass recipe runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pass {
    pub wave: u64,
    /// True: wave `wave` was started and some record is not done in it, so
    /// the run continues it; false: a new pass.
    pub continues: bool,
    /// Records the pass still takes (`--limit` cuts each run).
    pub left: usize,
    pub records: usize,
}

impl Passes {
    /// Continue the newest pass while a record is left in it, else start
    /// the next one (1 when none was started).
    pub fn next(&self) -> Pass {
        match self.top {
            Some(m) => {
                let done = self.done.get(&m).copied().unwrap_or(0);
                if done < self.records {
                    Pass {
                        wave: m,
                        continues: true,
                        left: self.records - done,
                        records: self.records,
                    }
                } else {
                    Pass {
                        wave: m.saturating_add(1),
                        continues: false,
                        left: self.records,
                        records: self.records,
                    }
                }
            }
            None => Pass {
                wave: 1,
                continues: false,
                left: self.records,
                records: self.records,
            },
        }
    }
}

/// Files by what `process` will do with them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileCounts {
    /// `pending`, plus `processing` records whose lock is abandoned:
    /// what a plain `process` takes besides the `error` ones (cli.mjs
    /// process2: pending, error, or processing with a reclaimable lock).
    pub waiting: usize,
    /// `processing` under a run that is still going.
    pub in_progress: usize,
    pub analyzed: usize,
    pub error: usize,
    /// Records with no known status, plus unreadable records.
    pub unknown: usize,
}

impl FileSummary {
    /// Splits the `processing` records into waiting and in progress, with
    /// deepsec's `isReclaimableLock`: the lock is abandoned when its run has
    /// no record, its run is `done` or `error`, or its process is gone
    /// (`alive` returns false). One difference: a run whose record says
    /// `error` while its process lives still holds its files here (deepsec
    /// writes `error` before such a process ends, then `done`); deepsec
    /// itself would let a new run take them back, which the advice's "wait"
    /// avoids. deepsec also reclaims a lock older than one
    /// hour; here that rule decides per run, for a run on another machine
    /// only (`app::guidance::life_of`: a run whose locks are all that old
    /// is not alive), so a file of a live run counts as in progress.
    pub fn counts(&self, runs: &[RunRecord], alive: impl Fn(&RunRecord) -> bool) -> FileCounts {
        let mut c = FileCounts {
            waiting: self.pending + self.processing_unlocked,
            in_progress: 0,
            analyzed: self.analyzed,
            error: self.error,
            unknown: self.other_status + self.unreadable,
        };
        for (run_id, n) in &self.processing_by_run {
            let owner = runs.iter().find(|r| &r.run_id == run_id);
            // A run whose record says error while its process lives still
            // holds its files (deepsec writes done later): the process is
            // the authority while it lives.
            let held = owner.is_some_and(|r| {
                RunPhase::life_if_open(r.phase.as_ref(), || alive(r)).unwrap_or(false)
            });
            if held {
                c.in_progress += n;
            } else {
                c.waiting += n;
            }
        }
        c
    }

    /// Unchecked findings of `severity` or more severe (deepsec's order,
    /// [`Severity::rank`]; unknown severities are not counted).
    pub fn unchecked_at_least(&self, severity: &Severity) -> usize {
        self.unchecked_by_severity
            .iter()
            .filter(|(s, _)| !matches!(s, Severity::Other(_)) && s.rank() <= severity.rank())
            .map(|(_, n)| n)
            .sum()
    }

    /// Files still locked by `run_id` (the unfinished part of that run).
    pub fn locked_by(&self, run_id: &str) -> usize {
        self.processing_by_run.get(run_id).copied().unwrap_or(0)
    }
}

/// Reads every file record of a project once and counts statuses and
/// unchecked findings. Records are read through the bounded reader; an
/// unreadable one is counted and warned about, and the pass goes on.
pub fn summarize_files(ws: &Workspace, project_id: &str) -> Result<FileSummary, WorkspaceError> {
    summarize_files_while(ws, project_id, &|| true).map(Option::unwrap_or_default)
}

/// [`summarize_files`] that asks `keep_going` before each record and
/// stops with `Ok(None)` when it says no (a superseded job).
pub fn summarize_files_while(
    ws: &Workspace,
    project_id: &str,
    keep_going: &dyn Fn() -> bool,
) -> Result<Option<FileSummary>, WorkspaceError> {
    let files_dir = ws.project_data_dir(project_id)?.join("files");
    let mut paths = Vec::new();
    match collect_json_files(&files_dir, &mut paths) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound && paths.is_empty() => {
            return Ok(Some(FileSummary::default()));
        }
        Err(source) => {
            return Err(WorkspaceError::Io {
                operation: "read file records directory",
                path: files_dir,
                source,
            });
        }
    }
    let mut sum = FileSummary {
        record_files: paths.len(),
        ..FileSummary::default()
    };
    let reader = DataReader::new(&ws.data_root);
    let mut error_paths = std::collections::BTreeSet::new();
    for path in &paths {
        if !keep_going() {
            return Ok(None);
        }
        let key = path
            .strip_prefix(&files_dir)
            .ok()
            .and_then(Path::to_str)
            .and_then(|s| s.strip_suffix(".json"))
            .map(str::to_string);
        let parsed = reader
            .read(path)
            .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| json_error(&e)));
        let obj = match parsed {
            Ok(Value::Object(o)) => o,
            Ok(_) => {
                sum.unreadable += 1;
                sum.warnings.push(LoadWarning {
                    path: path.clone(),
                    message: "expected a JSON object".to_string(),
                });
                if let Some(k) = key {
                    sum.versions
                        .insert(k, Err("record is not a JSON object".to_string()));
                }
                continue;
            }
            Err(message) => {
                sum.unreadable += 1;
                if let Some(k) = key {
                    sum.versions.insert(k, Err(message.clone()));
                }
                sum.warnings.push(LoadWarning {
                    path: path.clone(),
                    message,
                });
                continue;
            }
        };
        if let Some(k) = key {
            sum.versions.insert(k, version_of(&obj));
        }
        sum.passes.records += 1;
        count_passes(&obj, &mut sum.passes);
        let text = |k: &str| obj.get(k).and_then(Value::as_str);
        match text("status").map(FileStatus::parse) {
            Some(FileStatus::Pending) => sum.pending += 1,
            Some(FileStatus::Analyzed) => sum.analyzed += 1,
            Some(FileStatus::Error) => {
                sum.error += 1;
                if let Some(p) = text("filePath") {
                    error_paths.insert(p.to_string());
                }
            }
            Some(FileStatus::Processing) => match (text("lockedByRunId"), text("lockedAt")) {
                (Some(run), Some(at)) => {
                    *sum.processing_by_run.entry(run.to_string()).or_insert(0) += 1;
                    if let Some(t) = crate::ui::time::parse_iso(at) {
                        let newest = sum.newest_lock_by_run.entry(run.to_string()).or_insert(t);
                        *newest = (*newest).max(t);
                    }
                }
                _ => sum.processing_unlocked += 1,
            },
            Some(FileStatus::Other(_)) | None => sum.other_status += 1,
        }
        for finding in obj
            .get("findings")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            let checked = finding.get("revalidation").is_some_and(|r| !r.is_null());
            let severity = finding.get("severity").and_then(Value::as_str);
            if let (false, Some(sev)) = (checked, severity) {
                *sum.unchecked_by_severity
                    .entry(Severity::parse(sev))
                    .or_insert(0) += 1;
            }
            let titled = finding.get("title").is_some_and(Value::is_string);
            let verdict = finding
                .get("revalidation")
                .and_then(|r| r.get("verdict"))
                .and_then(Value::as_str)
                .map(Verdict::parse);
            let resolved = matches!(
                verdict,
                Some(
                    Verdict::Fixed
                        | Verdict::FalsePositive
                        | Verdict::AcceptedRisk
                        | Verdict::Duplicate
                )
            );
            if let (true, false, Some(sev)) = (titled, resolved, severity) {
                *sum.open_by_severity
                    .entry(Severity::parse(sev))
                    .or_insert(0) += 1;
            }
        }
    }
    sum.error_paths = error_paths.into_iter().collect();
    Ok(Some(sum))
}

/// Adds one record to the wave counts (see [`Passes`]).
fn count_passes(obj: &serde_json::Map<String, Value>, passes: &mut Passes) {
    let mut done = std::collections::BTreeSet::new();
    for h in obj
        .get("analysisHistory")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let ours = h.get("agentType").and_then(Value::as_str) == Some(PASS_AGENT)
            && h.get("phase").and_then(Value::as_str) != Some("revalidate");
        let Some(m) = h.get("reinvestigateMarker").and_then(Value::as_u64) else {
            continue;
        };
        if !ours {
            continue;
        }
        passes.top = Some(passes.top.map_or(m, |t| t.max(m)));
        let tokens = h
            .get("usage")
            .and_then(|u| u.get("outputTokens"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if tokens > 0.0 {
            done.insert(m);
        }
    }
    for m in done {
        *passes.done.entry(m).or_insert(0) += 1;
    }
}

/// The fields of a file record that tell which version deepsec reviewed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordVersion {
    /// `fileHash`: SHA-256 hex of the scanned text, or `""` (see the
    /// module comment).
    pub file_hash: String,
    pub status: Option<FileStatus>,
    pub last_scanned_at: Option<String>,
    /// `investigatedAt` of the newest process entry of `analysisHistory`
    /// (entries without `phase` are process entries).
    pub last_review_at: Option<String>,
}

/// Reads the record of one source file, `files/<relative_path>.json`
/// (cli.mjs fileRecordPath). `Ok(None)` when there is no record.
pub fn read_record_version(
    ws: &Workspace,
    project_id: &str,
    relative_path: &str,
) -> Result<Option<RecordVersion>, String> {
    let rel = checked_relative(relative_path)?;
    let dir = ws
        .project_data_dir(project_id)
        .map_err(|e| e.to_string())?
        .join("files");
    let path = dir.join(format!("{rel}.json"));
    let bytes = match read_record(&ws.data_root, &path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("record cannot be read: {e}")),
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|e| json_error(&e))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "record is not a JSON object".to_string())?;
    version_of(obj).map(Some)
}

/// The version fields of a parsed record.
fn version_of(obj: &serde_json::Map<String, Value>) -> Result<RecordVersion, String> {
    let text = |k: &str| obj.get(k).and_then(Value::as_str).map(str::to_string);
    let file_hash = text("fileHash").ok_or_else(|| "record has no fileHash".to_string())?;
    let last_review_at = obj
        .get("analysisHistory")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|h| {
            matches!(
                h.get("phase").and_then(Value::as_str),
                None | Some("process")
            )
        })
        .filter_map(|h| h.get("investigatedAt").and_then(Value::as_str))
        .filter(|t| is_iso_instant(t))
        .max()
        .map(str::to_string);
    Ok(RecordVersion {
        file_hash,
        status: text("status").map(|s| FileStatus::parse(&s)),
        last_scanned_at: text("lastScannedAt"),
        last_review_at,
    })
}

/// The answer of the content check for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reviewed {
    /// deepsec reviewed this exact content.
    Reviewed,
    /// The record describes other content.
    Changed,
    /// The record has this content, but no review covers it (waiting,
    /// failed, or in progress).
    NotReviewed,
    /// deepsec has no record of the file.
    NoRecord,
    /// deepsec's direct mode skips this path by default (tests, docs,
    /// build output; cli.mjs `IGNORE_DIRS`), and there is no record.
    Skipped,
    /// The file does not exist (deleted); nothing to review.
    Gone,
    /// Cannot tell; the text says why. The file may still be passed (see
    /// the module docs).
    Unknown(String),
    /// The path may not go on a list (see the module docs); the text says
    /// why.
    Refused(String),
}

/// Largest source file the content check reads by default (8 MiB).
pub const DEFAULT_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Whether deepsec reviewed `relative_path` (relative to `project_root`,
/// `/`-separated, as in `FileRecord.filePath`) in its current content.
/// `record` is the file's record ([`read_record_version`]), `None` when
/// there is none. The file is opened as the data loaders open records: no
/// symbolic link below `project_root` is followed, only a regular file of
/// at most [`DEFAULT_MAX_FILE_BYTES`] is read.
pub fn reviewed_in_current_version(
    project_root: &Path,
    relative_path: &str,
    record: Option<&RecordVersion>,
) -> Reviewed {
    check_one(project_root, relative_path, record, DEFAULT_MAX_FILE_BYTES).0
}

/// The check, with the size cap; also returns the bytes read.
fn check_one(
    project_root: &Path,
    relative_path: &str,
    record: Option<&RecordVersion>,
    max_bytes: u64,
) -> (Reviewed, u64) {
    let rel = match checked_relative(relative_path) {
        Ok(r) => r,
        Err(why) => return (Reviewed::Refused(why), 0),
    };
    // deepsec's list reader drops an ignored path whether or not it has a
    // record (resolveFiles 78884).
    if deepsec_skips_path(&rel) {
        return (Reviewed::Skipped, 0);
    }
    let (file, meta) = match open_record(project_root, Path::new(&rel)) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (Reviewed::Gone, 0),
        Err(e) => return (Reviewed::Refused(open_problem(&e)), 0),
    };
    if meta.len() > max_bytes {
        return (
            Reviewed::Refused(format!("larger than {max_bytes} bytes")),
            0,
        );
    }
    let Some(record) = record else {
        return (Reviewed::NoRecord, 0);
    };
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    if let Err(e) = file.take(max_bytes + 1).read_to_end(&mut bytes) {
        return (Reviewed::Refused(format!("cannot be read: {e}")), 0);
    }
    let read = bytes.len() as u64;
    if read > max_bytes {
        return (
            Reviewed::Unknown(format!("grew past {max_bytes} bytes while read")),
            read,
        );
    }
    (judge(record, &deepsec_content_hash(&bytes)), read)
}

fn judge(record: &RecordVersion, current_hash: &str) -> Reviewed {
    if record.file_hash != current_hash {
        return Reviewed::Changed;
    }
    if record.status != Some(FileStatus::Analyzed) {
        return Reviewed::NotReviewed;
    }
    let (Some(scanned), Some(reviewed)) = (&record.last_scanned_at, &record.last_review_at) else {
        return Reviewed::Unknown("the record has no scan or review time".to_string());
    };
    if !is_iso_instant(scanned) {
        return Reviewed::Unknown("the record's scan time is not a timestamp".to_string());
    }
    // Same fixed-width ISO form (Date.toISOString), so text order is time order.
    if reviewed.as_str() >= scanned.as_str() {
        Reviewed::Reviewed
    } else {
        Reviewed::Unknown(
            "scanned again after its last review; deepsec does not record which version it reviewed"
                .to_string(),
        )
    }
}

fn open_problem(e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::ELOOP) | Some(libc::ENOTDIR) => {
            "is or is reached through a symbolic link".to_string()
        }
        _ if e.kind() == io::ErrorKind::InvalidData => "is not a regular file".to_string(),
        _ => format!("cannot be opened: {e}"),
    }
}

/// `YYYY-MM-DDTHH:MM:SS.sssZ`, the form of JavaScript's `toISOString`.
fn is_iso_instant(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() == 24
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b'T',
            13 | 16 => *c == b':',
            19 => *c == b'.',
            23 => *c == b'Z',
            _ => c.is_ascii_digit(),
        })
}

/// A `/`-separated path of plain components, or why not.
fn checked_relative(path: &str) -> Result<String, String> {
    let p = Path::new(path);
    let plain = !path.is_empty()
        && !path.contains('\\')
        && !path.contains('\0')
        && p.components().all(|c| matches!(c, Component::Normal(_)));
    if plain {
        Ok(path.to_string())
    } else {
        Err(format!("{path:?} is not a plain path inside the project"))
    }
}

/// deepsec's `fileHash` of file content (see the module comment): `""` for
/// empty content, else SHA-256 hex of the UTF-8 text after lossy decoding
/// and CRLF -> LF. Rust's lossy decoding replaces invalid bytes as the
/// WHATWG decoder Node uses does (maximal subparts); tests pin this with
/// digests from Node.
pub fn deepsec_content_hash(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    if text.is_empty() {
        String::new()
    } else {
        sha256_hex(text.as_bytes())
    }
}

/// Whether deepsec's direct mode skips `rel` by default: cli.mjs
/// `IGNORE_DIRS` matched with minimatch (`dot: true`). The patterns are of
/// three forms, reproduced here: `**/<dir>/**` (a folder anywhere on the
/// path, not the file itself), `**/<a>/<b>/**`, and `**/<name pattern>`.
pub fn deepsec_skips_path(rel: &str) -> bool {
    const DIRS: [&str; 13] = [
        "node_modules",
        ".git",
        "dist",
        "build",
        "target",
        ".next",
        "coverage",
        ".turbo",
        "__tests__",
        "test",
        "tests",
        "fixtures",
        "testserver",
    ];
    const DIR_PAIRS: [[&str; 2]; 3] = [
        [".deepsec", "data"],
        ["content", "docs"],
        ["content", "docs-wip"],
    ];
    const SUFFIXES: [&str; 11] = [
        ".test.ts",
        ".test.tsx",
        ".test.js",
        ".test.jsx",
        ".spec.ts",
        ".spec.tsx",
        ".spec.js",
        ".spec.jsx",
        ".d.ts",
        ".mdx",
        ".md",
    ];
    let parts: Vec<&str> = rel.split('/').collect();
    let Some((name, dirs)) = parts.split_last() else {
        return false;
    };
    dirs.iter().any(|d| DIRS.contains(d))
        || dirs
            .windows(2)
            .any(|w| DIR_PAIRS.iter().any(|p| p[0] == w[0] && p[1] == w[1]))
        || SUFFIXES.iter().any(|s| name.ends_with(s))
        || name.starts_with("jest-setup.")
}

/// Bounds for [`check_paths`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckLimits {
    /// Most paths checked; the rest count as unknown.
    pub max_files: usize,
    /// Most source bytes read in total; a file that would pass it is not
    /// read and counts as unknown (a smaller file after it may still fit).
    pub max_total_bytes: u64,
    /// Largest single file read.
    pub max_file_bytes: u64,
}

impl Default for CheckLimits {
    fn default() -> Self {
        CheckLimits {
            max_files: 2000,
            max_total_bytes: 64 * 1024 * 1024,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
        }
    }
}

/// Result of [`check_paths`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReviewCounts {
    /// Paths given (after removing duplicates).
    pub total: usize,
    pub reviewed: usize,
    /// Changed, not reviewed, or without a record, in input order.
    pub not_reviewed: Vec<String>,
    /// Paths deepsec skips by default and has no record of.
    pub skipped: usize,
    /// Paths that no longer exist.
    pub gone: usize,
    /// Paths that could not be judged but may be passed (see the module
    /// docs), with the reason.
    pub unknown: Vec<(String, String)>,
    /// Paths that may not go on a list, with the reason.
    pub refused: Vec<(String, String)>,
    /// Paths not checked (a limit was reached, or the record cannot be
    /// read), with the reason; not offered.
    pub not_checked: Vec<(String, String)>,
    /// How many of `not_checked` were not checked because a limit was
    /// reached.
    pub over_limit: usize,
}

/// Checks a list of paths (relative to the project root) against the
/// project's records, within `limits`.
pub fn check_paths(
    ws: &Workspace,
    project_id: &str,
    project_root: &Path,
    paths: &[String],
    limits: CheckLimits,
) -> ReviewCounts {
    check_paths_in(ws, project_id, project_root, paths, limits, None)
}

/// The one liveness rule of a run record (the waiting-files count, the
/// resume check, the refresh's process list and `advice::RunState::of`,
/// which Past runs' re-check before a re-run calls too): a record that
/// says `running` or `error` is open, and its process decides while it
/// lives (deepsec writes `error` into the record of an interrupted run
/// before its process ends, and `done` later). An inherent impl here,
/// next to its first user.
impl RunPhase {
    /// `Some(life())` for an open record (running or error; `life` is
    /// asked only then), None for any other phase or none.
    pub fn life_if_open<L>(phase: Option<&RunPhase>, life: impl FnOnce() -> L) -> Option<L> {
        match phase {
            Some(RunPhase::Running | RunPhase::Error) => Some(life()),
            _ => None,
        }
    }
}

/// How many windows of records [check_paths_in] reads ahead for its order
/// when no versions are given.
pub const PRELOAD_PER_WINDOW: usize = 4;

/// [`check_paths`] with the records' versions already read
/// ([`FileSummary::versions`]); `None` reads each record.
///
/// The window (`limits`) is taken in a stable order that lets repeated
/// runs work through a set larger than it: first the
/// files that may need a review, then those that look reviewed (the record
/// says analyzed, its review is not older than its scan, and the file was
/// not modified after that review); each group in byte order of the
/// names, the order of the 50-file cut. A file a run reviewed moves to the
/// second group, so the files past the window come into it on later runs.
/// The order only decides which files fit; every file in the window is
/// still judged by its content.
///
/// Names that need no reading take no place in the window: a name that is
/// not a plain relative path (refused) and a path deepsec skips by default
/// (skipped) are counted before it. Without `versions`, the records of at
/// most [PRELOAD_PER_WINDOW] times the window are read for the order (in
/// byte order of the names); a file past them is ordered as one that may
/// need a review and its record is read only when it falls in the window.
pub fn check_paths_in(
    ws: &Workspace,
    project_id: &str,
    project_root: &Path,
    paths: &[String],
    limits: CheckLimits,
    versions: Option<&BTreeMap<String, Result<RecordVersion, String>>>,
) -> ReviewCounts {
    let mut out = ReviewCounts::default();
    let unique: std::collections::BTreeSet<&str> = paths.iter().map(String::as_str).collect();
    let mut window: Vec<&str> = Vec::new();
    for p in unique {
        match checked_relative(p) {
            Err(why) => {
                out.total += 1;
                out.refused.push((p.to_string(), why));
            }
            Ok(rel) if deepsec_skips_path(&rel) => {
                out.total += 1;
                out.skipped += 1;
            }
            Ok(_) => window.push(p),
        }
    }
    let given = versions.is_some();
    let mut read_versions = BTreeMap::new();
    // Names whose record was looked for in the preload (found or not).
    let mut preloaded = std::collections::BTreeSet::new();
    let versions = match versions {
        Some(v) => v,
        None => {
            let most = limits.max_files.saturating_mul(PRELOAD_PER_WINDOW);
            for p in window.iter().take(most) {
                let Ok(rel) = checked_relative(p) else {
                    continue;
                };
                match read_record_version(ws, project_id, p) {
                    Ok(Some(v)) => {
                        read_versions.insert(rel.clone(), Ok(v));
                    }
                    Ok(None) => {}
                    Err(e) => {
                        read_versions.insert(rel.clone(), Err(e));
                    }
                }
                preloaded.insert(rel);
            }
            &read_versions
        }
    };
    let mut ordered: Vec<(bool, &str)> = window
        .into_iter()
        .map(|p| (looks_reviewed(project_root, p, versions), p))
        .collect();
    // bool false (may need a review) first; then byte order (BTreeSet
    // order of str is byte order).
    ordered.sort();
    let mut bytes_used = 0u64;
    let mut checked = 0usize;
    for (_, path) in ordered {
        let path = &path.to_string();
        out.total += 1;
        if checked >= limits.max_files {
            out.over_limit += 1;
            out.not_checked
                .push((path.clone(), "too many files to check at once".to_string()));
            continue;
        }
        checked += 1;
        let looked_up = match checked_relative(path) {
            Ok(rel) if given || preloaded.contains(&rel) => versions.get(&rel).cloned().transpose(),
            // Past the preload: read here, inside the window only.
            Ok(_) => read_record_version(ws, project_id, path),
            Err(why) => Err(why),
        };
        let record = match looked_up {
            Ok(r) => r,
            // A name that is not a plain path is refused by check_one.
            Err(_) if checked_relative(path).is_err() => None,
            Err(why) => {
                out.not_checked
                    .push((path.clone(), format!("its deepsec record: {why}")));
                continue;
            }
        };
        let room = limits.max_total_bytes.saturating_sub(bytes_used);
        if record.is_some()
            && size_of(project_root, path).is_some_and(|n| n > room && n <= limits.max_file_bytes)
        {
            out.over_limit += 1;
            out.not_checked
                .push((path.clone(), "too many bytes to check at once".to_string()));
            continue;
        }
        let (answer, read) = check_one(project_root, path, record.as_ref(), limits.max_file_bytes);
        bytes_used += read;
        match answer {
            Reviewed::Reviewed => out.reviewed += 1,
            Reviewed::Skipped => out.skipped += 1,
            Reviewed::Gone => out.gone += 1,
            Reviewed::Unknown(why) => out.unknown.push((path.clone(), why)),
            Reviewed::Refused(why) => out.refused.push((path.clone(), why)),
            Reviewed::Changed | Reviewed::NotReviewed | Reviewed::NoRecord => {
                out.not_reviewed.push(path.clone())
            }
        }
    }
    out
}

/// Whether the record says the file was reviewed and the file was not
/// modified after that review: such a file most likely needs nothing and
/// goes to the end of the window ([check_paths_in]). Never a verdict.
fn looks_reviewed(
    project_root: &Path,
    path: &str,
    versions: &BTreeMap<String, Result<RecordVersion, String>>,
) -> bool {
    let Ok(rel) = checked_relative(path) else {
        return false;
    };
    let Some(Ok(v)) = versions.get(&rel) else {
        return false;
    };
    let (Some(scanned), Some(reviewed)) = (&v.last_scanned_at, &v.last_review_at) else {
        return false;
    };
    if v.status != Some(FileStatus::Analyzed) || reviewed.as_str() < scanned.as_str() {
        return false;
    }
    let Some(at) = crate::ui::time::parse_iso(reviewed) else {
        return false;
    };
    let modified = std::fs::symlink_metadata(project_root.join(&rel))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok());
    modified.is_some_and(|m| m <= at)
}

/// Size of the regular file, without following links (`None` when it
/// cannot be opened; the check then reports why).
fn size_of(project_root: &Path, rel: &str) -> Option<u64> {
    open_record(project_root, Path::new(rel))
        .ok()
        .map(|(_, m)| m.len())
}
