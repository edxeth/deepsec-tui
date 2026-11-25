//! Watches a deepsec run from disk: the run record and the per-file records.
//!
//! Layout (cli.mjs 43650-43708, packages/core/src/paths.ts): the data root is
//! `DEEPSEC_DATA_ROOT` or `data` relative to deepsec's cwd; run records are
//! `<root>/<project>/runs/<runId>.json`, file records
//! `<root>/<project>/files/<filePath>.json`. Both are written with
//! `writeFileSync` (not atomic), so a read can see a half-written file; such
//! a file is retried on the next poll and never reported as an error.
//!
//! The run record is written at start (`phase: "running"`, `pid`) and at the
//! end; file records change when a batch finishes. Progress from disk is
//! therefore per batch, like the output lines.
//!
//! Records are untrusted files (audit 3): a run id read from a record must
//! have deepsec's run id format and be the record's own file name before
//! it is used; the folders below the data root must be real folders, not
//! symlinks; a record is opened without following a symlink and without
//! blocking, read only when it is a regular file, and at most
//! [`MAX_RECORD_BYTES`]. The open walks from the data root one component
//! at a time with `openat` and `O_NOFOLLOW` (review F16), so a folder
//! swapped for a symlink between the check and the open is refused too.
//!
//! The serde structs here hold only the fields this watcher needs. A full
//! workspace reader lives in a sibling module; the two are joined later.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use serde::Deserialize;

/// What to watch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskWatchConfig {
    /// Absolute data root (workspace `data` dir, or `DEEPSEC_DATA_ROOT`).
    pub data_root: PathBuf,
    pub project_id: String,
    /// Pid of the deepsec child; deepsec stores `process.pid` in the run record.
    pub pid: u32,
    /// Run records last modified before this time are ignored, so an old run
    /// whose pid was reused cannot match. Use the child's spawn time.
    pub not_before: SystemTime,
    /// Time between polls (spawned watcher only).
    pub interval: Duration,
    /// A resume (`--run-id`): the run to watch. deepsec keeps the run's
    /// record (and the pid in it) and writes no new one when it resumes
    /// (cli.mjs 72664-72674), so the watcher reads `runs/<id>.json` at once
    /// instead of waiting for a record with `pid` (review F20). None: a
    /// fresh run, found by `pid`.
    pub resume_run_id: Option<String>,
}

/// An observation from disk.
#[derive(Debug, Clone, PartialEq)]
pub enum DiskEvent {
    /// The run record with the child's pid was found.
    RunFound { run_id: String, kind: String },
    /// Totals changed.
    Progress(DiskProgress),
    /// A finding produced by this run appeared.
    Finding(DiskFinding),
    /// The run record left `running` (`done` or `error`). The watcher polls
    /// the file records once more, then stops.
    RunEnded {
        phase: String,
        stats: RunRecordStats,
    },
}

/// Totals for the run, from the file records.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DiskProgress {
    /// Files locked by this run and still `processing`.
    pub files_in_progress: u32,
    /// Files with an analysis entry for this run.
    pub files_analyzed: u32,
    /// Findings with `producedByRunId` = this run, by severity.
    pub findings_by_severity: BTreeMap<String, u32>,
    /// Findings with a revalidation verdict from this run.
    pub verdicts: u32,
    /// Sum of `analysisHistory[].costUsd` for this run; `None` when no entry
    /// has a cost.
    pub cost_usd: Option<f64>,
    /// Analysis entries for this run without a cost (some agents report none).
    pub entries_without_cost: u32,
    /// Files that did not parse in this poll (being written); retried.
    pub unreadable_files: u32,
}

impl DiskProgress {
    pub fn findings(&self) -> u32 {
        self.findings_by_severity.values().sum()
    }
}

/// One finding produced by the watched run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskFinding {
    pub file_path: String,
    pub severity: String,
    pub vuln_slug: String,
    pub title: String,
}

/// `stats` of a finished run record (all optional in deepsec's schema).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRecordStats {
    pub files_processed: Option<u64>,
    pub findings_count: Option<u64>,
    pub total_cost_usd: Option<f64>,
    pub findings_revalidated: Option<u64>,
}

// --- minimal serde views (cli.mjs runMetaSchema 47960, fileRecordSchema 47876)

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunRecord {
    run_id: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    phase: Option<String>,
    pid: Option<u64>,
    created_at: Option<String>,
    /// Set by deepsec's completeRun at every end, also of a resume.
    completed_at: Option<String>,
    #[serde(default)]
    stats: RunRecordStats,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileRecord {
    file_path: String,
    status: Option<String>,
    locked_by_run_id: Option<String>,
    #[serde(default)]
    analysis_history: Vec<AnalysisEntry>,
    /// Parsed one by one, as deepsec salvages valid findings (47943).
    #[serde(default)]
    findings: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnalysisEntry {
    run_id: Option<String>,
    cost_usd: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Finding {
    finding_id: Option<String>,
    severity: Option<String>,
    vuln_slug: Option<String>,
    title: Option<String>,
    produced_by_run_id: Option<String>,
    revalidation: Option<Revalidation>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Revalidation {
    run_id: Option<String>,
}

/// What one file record contributes to the run totals.
#[derive(Debug, Clone, Default)]
struct Contribution {
    in_progress: bool,
    analyzed: bool,
    /// Analysis entries for the run, and those with a cost.
    entries: u32,
    entries_with_cost: u32,
    cost_usd: Option<f64>,
    entries_without_cost: u32,
    verdicts: u32,
    findings: Vec<(String, DiskFinding)>,
}

fn contribution(rec: &FileRecord, run_id: &str) -> Contribution {
    let mut c = Contribution {
        in_progress: rec.status.as_deref() == Some("processing")
            && rec.locked_by_run_id.as_deref() == Some(run_id),
        ..Contribution::default()
    };
    for entry in rec
        .analysis_history
        .iter()
        .filter(|e| e.run_id.as_deref() == Some(run_id))
    {
        c.analyzed = true;
        c.entries += 1;
        match entry.cost_usd.filter(|v| v.is_finite()) {
            Some(cost) => {
                c.entries_with_cost += 1;
                c.cost_usd = Some(c.cost_usd.unwrap_or(0.0) + cost);
            }
            None => c.entries_without_cost += 1,
        }
    }
    for value in &rec.findings {
        let Ok(f) = Finding::deserialize(value) else {
            continue;
        };
        if f.revalidation.as_ref().and_then(|r| r.run_id.as_deref()) == Some(run_id) {
            c.verdicts += 1;
        }
        if f.produced_by_run_id.as_deref() != Some(run_id) {
            continue;
        }
        let title = f.title.unwrap_or_default();
        let vuln_slug = f.vuln_slug.unwrap_or_default();
        let key = format!(
            "{}\u{0}{}",
            rec.file_path,
            f.finding_id
                .unwrap_or_else(|| format!("{vuln_slug}::{title}"))
        );
        c.findings.push((
            key,
            DiskFinding {
                file_path: rec.file_path.clone(),
                severity: f.severity.unwrap_or_else(|| "UNKNOWN".into()),
                vuln_slug,
                title,
            },
        ));
    }
    c
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

#[derive(Debug)]
struct WatchedRun {
    run_id: String,
    /// The record file it was found in, `runs/<run_id>.json`.
    path: PathBuf,
    ended: bool,
    /// A resume: the record's completedAt when the watch began. The phase
    /// the record had then belongs to the earlier attempt; only a new
    /// completedAt (deepsec's completeRun) ends this one.
    resumed_from: Option<Option<String>>,
}

/// What a file contributes minus what it contributed when a resume began
/// (review F20): the counts and the cost of this resume only.
fn since(cur: &Contribution, base: Option<&Contribution>) -> Contribution {
    let Some(b) = base else {
        return cur.clone();
    };
    let entries = cur.entries.saturating_sub(b.entries);
    let with_cost = cur.entries_with_cost.saturating_sub(b.entries_with_cost);
    Contribution {
        in_progress: cur.in_progress,
        analyzed: entries > 0,
        entries,
        entries_with_cost: with_cost,
        cost_usd: (with_cost > 0).then(|| cur.cost_usd.unwrap_or(0.0) - b.cost_usd.unwrap_or(0.0)),
        entries_without_cost: cur
            .entries_without_cost
            .saturating_sub(b.entries_without_cost),
        verdicts: cur.verdicts.saturating_sub(b.verdicts),
        findings: cur
            .findings
            .iter()
            .filter(|(k, _)| !b.findings.iter().any(|(bk, _)| bk == k))
            .cloned()
            .collect(),
    }
}

/// Largest record the watcher reads; deepsec's records are far smaller.
pub const MAX_RECORD_BYTES: u64 = crate::workspace::MAX_RECORD_BYTES;

/// deepsec's run id (generateRunId, cli.mjs 48011): the UTC time as 14
/// digits, '-', 16 lowercase hex digits. Nothing else may name a run file.
pub fn is_run_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 31
        && b[..14].iter().all(u8::is_ascii_digit)
        && b[14] == b'-'
        && b[15..]
            .iter()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// True for a folder that is not a symlink.
fn real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// Reads a record below the data root `root`: opened by walking from the
/// root one component at a time without following a symlink (review F16,
/// crate::workspace::open_record), read only when it is a regular file of
/// at most MAX_RECORD_BYTES.
fn read_record(root: &Path, path: &Path) -> io::Result<(Vec<u8>, fs::Metadata)> {
    let (file, meta) = crate::workspace::open_record(root, path)?;
    let mut bytes = Vec::new();
    file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is larger than {MAX_RECORD_BYTES} bytes", path.display()),
        ));
    }
    Ok((bytes, meta))
}

fn read_json<T: for<'de> Deserialize<'de>>(
    root: &Path,
    path: &Path,
) -> io::Result<(T, fs::Metadata)> {
    let (bytes, meta) = read_record(root, path)?;
    let value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    Ok((value, meta))
}

/// Synchronous watcher: call [`DiskWatcher::poll`] on your own schedule, or
/// use [`spawn`] for a thread.
#[derive(Debug)]
pub struct DiskWatcher {
    cfg: DiskWatchConfig,
    run: Option<WatchedRun>,
    files: HashMap<PathBuf, (FileStamp, Contribution)>,
    last_progress: Option<DiskProgress>,
    seen_findings: HashSet<String>,
    /// A resume: each file's contribution when the watch began.
    baseline: Option<HashMap<PathBuf, Contribution>>,
    done: bool,
}

/// Slack for coarse file timestamps when comparing with `not_before`.
const MTIME_SLACK: Duration = Duration::from_secs(2);

impl DiskWatcher {
    pub fn new(cfg: DiskWatchConfig) -> Self {
        DiskWatcher {
            cfg,
            run: None,
            files: HashMap::new(),
            last_progress: None,
            seen_findings: HashSet::new(),
            baseline: None,
            done: false,
        }
    }

    /// The run id once the run record was found.
    /// The run view takes the id from its events; the disk tests read it here.
    pub fn run_id(&self) -> Option<&str> {
        self.run.as_ref().map(|r| r.run_id.as_str())
    }

    /// True after the run ended and the final file poll was made.
    pub fn is_done(&self) -> bool {
        self.done
    }

    fn project_dir(&self) -> PathBuf {
        self.cfg.data_root.join(&self.cfg.project_id)
    }

    /// `<project>/<name>` when it and the project folder are real folders.
    fn sub_dir(&self, name: &str) -> Option<PathBuf> {
        let project = self.project_dir();
        let dir = project.join(name);
        (real_dir(&project) && real_dir(&dir)).then_some(dir)
    }

    /// One poll: find the run record, then read changed file records.
    pub fn poll(&mut self) -> Vec<DiskEvent> {
        let mut events = Vec::new();
        if self.done {
            return events;
        }
        if self.run.is_none() {
            match self.find_run() {
                Some((rec, path)) => {
                    events.push(DiskEvent::RunFound {
                        run_id: rec.run_id.clone(),
                        kind: rec.kind.clone().unwrap_or_default(),
                    });
                    let resumed_from = self.cfg.resume_run_id.is_some().then_some(rec.completed_at);
                    self.run = Some(WatchedRun {
                        run_id: rec.run_id,
                        path,
                        ended: false,
                        resumed_from,
                    });
                }
                None => return events,
            }
        }
        // Read the run record before the files: if it already says "done",
        // the file records read below are complete.
        let ended = self.check_run_end();
        self.poll_files(&mut events);
        if let Some(e) = ended {
            events.push(e);
            self.done = true;
        }
        events
    }

    /// The newest run record with the child's pid, and its path. A record
    /// counts only when its run id is a deepsec run id and its file is
    /// `runs/<run id>.json`: a regular file, not a symlink.
    fn find_run(&self) -> Option<(RunRecord, PathBuf)> {
        let dir = self.sub_dir("runs")?;
        if let Some(id) = &self.cfg.resume_run_id {
            // A resume: the named run's own record, whatever pid and age.
            if !is_run_id(id) {
                return None;
            }
            let path = dir.join(format!("{id}.json"));
            let (rec, _) = read_json::<RunRecord>(&self.cfg.data_root, &path).ok()?;
            return (rec.run_id == *id).then_some((rec, path));
        }
        let earliest = self
            .cfg
            .not_before
            .checked_sub(MTIME_SLACK)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let entries = fs::read_dir(&dir).ok()?;
        entries
            .filter_map(Result::ok)
            // file_type does not follow a symlink.
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .filter_map(|p| {
                let (rec, meta) = read_json::<RunRecord>(&self.cfg.data_root, &p).ok()?;
                let fresh = meta.modified().is_ok_and(|t| t >= earliest);
                let named = is_run_id(&rec.run_id)
                    && p.file_stem().is_some_and(|s| s == rec.run_id.as_str());
                (fresh && named && rec.pid == Some(u64::from(self.cfg.pid))).then_some((rec, p))
            })
            .max_by(|a, b| a.0.created_at.cmp(&b.0.created_at))
    }

    fn check_run_end(&mut self) -> Option<DiskEvent> {
        let run = self.run.as_mut()?;
        if run.ended {
            return None;
        }
        let project = self.cfg.data_root.join(&self.cfg.project_id);
        if !real_dir(&project) || !real_dir(&project.join("runs")) {
            return None;
        }
        // The file the run was found in (never a path built from a record).
        // Half-written or missing: try again next poll.
        let (rec, _) = read_json::<RunRecord>(&self.cfg.data_root, &run.path).ok()?;
        if rec.run_id != run.run_id {
            return None;
        }
        if let Some(start) = &run.resumed_from
            && *start == rec.completed_at
        {
            // Still the phase of the attempt before the resume.
            return None;
        }
        match rec.phase.as_deref() {
            Some("running") | None => None,
            Some(phase) => {
                run.ended = true;
                // After a resume the record's stats are merged into the old
                // ones (completeRun's Object.assign) with no way to tell which
                // part is this resume: left out.
                let stats = if run.resumed_from.is_some() {
                    RunRecordStats::default()
                } else {
                    rec.stats
                };
                Some(DiskEvent::RunEnded {
                    phase: phase.to_string(),
                    stats,
                })
            }
        }
    }

    fn poll_files(&mut self, events: &mut Vec<DiskEvent>) {
        let Some(run_id) = self.run.as_ref().map(|r| r.run_id.clone()) else {
            return;
        };
        let mut paths = Vec::new();
        if let Some(dir) = self.sub_dir("files") {
            collect_json_files(&dir, &mut paths);
        }
        let present: HashSet<&PathBuf> = paths.iter().collect();
        self.files.retain(|p, _| present.contains(p));

        let mut unreadable = 0;
        for path in &paths {
            let Ok(meta) = fs::symlink_metadata(path) else {
                continue;
            };
            let stamp = FileStamp {
                modified: meta.modified().ok(),
                len: meta.len(),
            };
            if self.files.get(path).is_some_and(|(s, _)| *s == stamp) {
                continue;
            }
            match read_json::<FileRecord>(&self.cfg.data_root, path) {
                Ok((rec, _)) => {
                    self.files
                        .insert(path.clone(), (stamp, contribution(&rec, &run_id)));
                }
                // Keep the previous contribution and the old stamp, so the
                // file is read again next time.
                Err(_) => unreadable += 1,
            }
        }

        if self.cfg.resume_run_id.is_some() && self.baseline.is_none() {
            // The first look at a resumed run: what is there is from before.
            let base: HashMap<PathBuf, Contribution> = self
                .files
                .iter()
                .map(|(p, (_, c))| (p.clone(), c.clone()))
                .collect();
            for c in base.values() {
                for (key, _) in &c.findings {
                    self.seen_findings.insert(key.clone());
                }
            }
            self.baseline = Some(base);
        }
        let mut progress = DiskProgress {
            unreadable_files: unreadable,
            ..DiskProgress::default()
        };
        let mut sorted: Vec<&PathBuf> = self.files.keys().collect();
        sorted.sort();
        for path in sorted {
            let (_, full) = &self.files[path];
            let c = &match &self.baseline {
                Some(base) => since(full, base.get(path)),
                None => full.clone(),
            };
            progress.files_in_progress += u32::from(c.in_progress);
            progress.files_analyzed += u32::from(c.analyzed);
            progress.verdicts += c.verdicts;
            progress.entries_without_cost += c.entries_without_cost;
            if let Some(cost) = c.cost_usd {
                progress.cost_usd = Some(progress.cost_usd.unwrap_or(0.0) + cost);
            }
            for (key, f) in &c.findings {
                *progress
                    .findings_by_severity
                    .entry(f.severity.clone())
                    .or_default() += 1;
                if self.seen_findings.insert(key.clone()) {
                    events.push(DiskEvent::Finding(f.clone()));
                }
            }
        }
        if self.last_progress.as_ref() != Some(&progress) {
            events.push(DiskEvent::Progress(progress.clone()));
            self.last_progress = Some(progress);
        }
    }
}

/// All `*.json` regular files below `dir`; symlinks (to files or folders)
/// are not followed, unreadable directories are skipped (they may be
/// created while we walk).
fn collect_json_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() => collect_json_files(&path, out),
            Ok(t) if t.is_file() && path.extension().is_some_and(|x| x == "json") => out.push(path),
            _ => {}
        }
    }
}

/// A watcher running on its own thread. The run view polls [`DiskWatcher`]
/// from its own background job instead; this form is kept, with its tests,
/// for callers without such a loop.
#[derive(Debug)]
pub struct DiskWatch {
    pub events: Receiver<DiskEvent>,
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl DiskWatch {
    /// Stops the thread and waits for it. Also done on drop.
    pub fn stop(&mut self) {
        self.stop.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for DiskWatch {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts polling every `cfg.interval`. The receiver disconnects after the
/// run ended (final poll done) or after [`DiskWatch::stop`].
pub fn spawn(cfg: DiskWatchConfig) -> io::Result<DiskWatch> {
    let (tx, rx) = mpsc::channel();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let interval = cfg.interval;
    let pid = cfg.pid;
    let thread = thread::Builder::new()
        .name(format!("deepsec-{pid}-disk"))
        .spawn(move || {
            let mut watcher = DiskWatcher::new(cfg);
            loop {
                for e in watcher.poll() {
                    if tx.send(e).is_err() {
                        return;
                    }
                }
                if watcher.is_done() {
                    return;
                }
                match stop_rx.recv_timeout(interval) {
                    Err(RecvTimeoutError::Timeout) => {}
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        })?;
    Ok(DiskWatch {
        events: rx,
        stop: Some(stop_tx),
        thread: Some(thread),
    })
}

#[cfg(test)]
mod tests;
