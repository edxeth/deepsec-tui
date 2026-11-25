//! Disk watcher tests on synthetic data roots (shapes from cli.mjs
//! runMetaSchema 47960 and fileRecordSchema 47876).

use std::path::Path;
use std::time::{Duration, SystemTime};

use serde_json::json;

use super::{DiskEvent, DiskFinding, DiskProgress, DiskWatchConfig, DiskWatcher, RunRecordStats};

const RUN: &str = "20261124101010-0123456789abcdef";
const PID: u32 = 4242;

fn write(path: &Path, value: &serde_json::Value) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

fn run_record(run_id: &str, pid: u32, phase: &str, created: &str) -> serde_json::Value {
    json!({
        "runId": run_id, "projectId": "demo", "rootPath": "/src", "createdAt": created,
        "type": "process", "phase": phase, "pid": pid, "hostname": "h", "stats": {}
    })
}

fn file_record(
    path: &str,
    status: &str,
    locked: Option<&str>,
    history: serde_json::Value,
    findings: serde_json::Value,
) -> serde_json::Value {
    let mut v = json!({
        "filePath": path, "projectId": "demo", "candidates": [], "lastScannedAt": "x",
        "lastScannedRunId": "s", "fileHash": "h", "findings": findings,
        "analysisHistory": history, "status": status
    });
    if let Some(l) = locked {
        v["lockedByRunId"] = json!(l);
    }
    v
}

fn finding(sev: &str, slug: &str, title: &str, run: Option<&str>) -> serde_json::Value {
    let mut f = json!({
        "severity": sev, "vulnSlug": slug, "title": title, "description": "d",
        "lineNumbers": [1], "recommendation": "r", "confidence": "high"
    });
    if let Some(r) = run {
        f["producedByRunId"] = json!(r);
    }
    f
}

fn cfg(root: &Path) -> DiskWatchConfig {
    DiskWatchConfig {
        data_root: root.to_path_buf(),
        project_id: "demo".into(),
        pid: PID,
        not_before: SystemTime::now() - Duration::from_secs(60),
        interval: Duration::from_millis(10),
        resume_run_id: None,
    }
}

fn runs(root: &Path) -> std::path::PathBuf {
    root.join("demo").join("runs")
}

fn files(root: &Path) -> std::path::PathBuf {
    root.join("demo").join("files")
}

fn progress_of(events: &[DiskEvent]) -> Option<DiskProgress> {
    events.iter().rev().find_map(|e| match e {
        DiskEvent::Progress(p) => Some(p.clone()),
        _ => None,
    })
}

// A resumed run is watched from its run id at once: deepsec
// keeps the old record (old pid, old phase) and writes no new one. The work
// recorded before the resume is left out (the counts and the cost are those
// of this resume), the old phase is not taken for the end, and the record's
// stats (whose scope after a resume is not known) are left out of the end (review F20).
#[test]
fn resumed_run_is_watched_from_its_run_id() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut old = run_record(RUN, 1111, "error", "2026-11-24T10:10:10Z");
    old["completedAt"] = json!("2026-11-24T10:20:00Z");
    old["stats"] = json!({ "totalCostUsd": 2.5 });
    write(&runs(root).join(format!("{RUN}.json")), &old);
    let before = json!([{ "runId": RUN, "costUsd": 1.0 }]);
    write(
        &files(root).join("a.ts.json"),
        &file_record(
            "a.ts",
            "analyzed",
            None,
            before.clone(),
            json!([finding("HIGH", "x", "old", Some(RUN))]),
        ),
    );
    let mut c = cfg(root);
    c.pid = 4321;
    c.not_before = SystemTime::now() + Duration::from_secs(60);
    c.resume_run_id = Some(RUN.into());
    let mut w = DiskWatcher::new(c);
    let events = w.poll();
    assert_eq!(
        events.first(),
        Some(&DiskEvent::RunFound {
            run_id: RUN.into(),
            kind: "process".into()
        }),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, DiskEvent::RunMarked { .. } | DiskEvent::Finding(_))),
        "{events:?}"
    );
    if let Some(p) = progress_of(&events) {
        assert_eq!(
            (p.findings(), p.files_analyzed, p.cost_usd),
            (0, 0, None),
            "{p:?}"
        );
    }
    // This resume analyses b.ts (cost 0.5, one finding).
    write(
        &files(root).join("b.ts.json"),
        &file_record(
            "b.ts",
            "analyzed",
            None,
            json!([{ "runId": RUN, "costUsd": 0.5 }]),
            json!([finding("CRITICAL", "y", "new", Some(RUN))]),
        ),
    );
    let events = w.poll();
    let p = progress_of(&events).expect("progress after the resume's batch");
    assert_eq!(
        (p.findings(), p.files_analyzed, p.cost_usd),
        (1, 1, Some(0.5)),
        "{p:?}"
    );
    let titles: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            DiskEvent::Finding(f) => Some(f.title.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(titles, vec!["new"]);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, DiskEvent::RunMarked { .. }))
    );
    // deepsec's completeRun: a new phase and completedAt.
    let mut done = run_record(RUN, 1111, "done", "2026-11-24T10:10:10Z");
    done["completedAt"] = json!("2026-11-25T09:00:00Z");
    done["stats"] = json!({ "totalCostUsd": 3.0 });
    write(&runs(root).join(format!("{RUN}.json")), &done);
    let events = w.poll();
    assert!(
        events.contains(&DiskEvent::RunMarked {
            phase: "done".into(),
            stats: super::RunRecordStats::default()
        }),
        "{events:?}"
    );
}

// A resume id that is not a run id, or whose record is missing
// or names another run, is not watched (review F20).
#[test]
fn resume_of_an_invalid_or_missing_run_is_not_watched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        &runs(root).join(format!("{RUN}.json")),
        &run_record(
            "20261124101010-ffffffffffffffff",
            PID,
            "running",
            "2026-11-24T10:10:10Z",
        ),
    );
    for id in [RUN, "../demo/runs/x", "20261124101010-0000000000000000"] {
        let mut c = cfg(root);
        c.resume_run_id = Some(id.into());
        let (events, run_id) = poll_events(c);
        assert_eq!((events, run_id), (vec![], None), "{id}");
    }
}

// Requirement: the run is found by the child's pid among other runs.
#[test]
fn finds_run_by_pid() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &runs(dir.path()).join("other.json"),
        &run_record("other", 1111, "running", "2026-11-24T11:00:00Z"),
    );
    write(
        &runs(dir.path()).join(format!("{RUN}.json")),
        &run_record(RUN, PID, "running", "2026-11-24T10:10:10Z"),
    );
    let mut w = DiskWatcher::new(cfg(dir.path()));
    let events = w.poll();
    assert_eq!(
        events[0],
        DiskEvent::RunFound {
            run_id: RUN.into(),
            kind: "process".into()
        }
    );
    assert_eq!(w.run_id(), Some(RUN));
}

/// A data root at <tmp>/data and a done run record outside it, with a cost
/// that must never show.
fn root_and_outside(dir: &Path) -> std::path::PathBuf {
    let root = dir.join("data");
    std::fs::create_dir_all(runs(&root)).unwrap();
    std::fs::create_dir_all(dir.join("elsewhere")).unwrap();
    let mut done = run_record(RUN, PID, "done", "2026-11-24T10:10:10Z");
    done["stats"] = json!({ "totalCostUsd": 123.5 });
    write(&dir.join("outside.json"), &done);
    write(&dir.join("elsewhere").join(format!("{RUN}.json")), &done);
    root
}

/// Polls a few times on another thread (a FIFO would block a read).
fn poll_events(c: DiskWatchConfig) -> (Vec<DiskEvent>, Option<String>) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut w = DiskWatcher::new(c);
        let mut all = Vec::new();
        for _ in 0..3 {
            all.extend(w.poll());
        }
        let _ = tx.send((all, w.run_id().map(str::to_string)));
    });
    rx.recv_timeout(Duration::from_secs(5))
        .expect("the watcher blocked on a record")
}

// A run id read from a record must have deepsec's run id format
// before it names a file: an id that walks out of the data root, or is
// absolute, is never joined into a path; the record is skipped (audit 3).
#[test]
fn run_id_that_is_a_path_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let root = root_and_outside(dir.path());
    let absolute = dir.path().join("outside");
    for id in [
        "../../../outside",
        absolute.to_str().unwrap(),
        "x/../../../../outside",
    ] {
        write(
            &runs(&root).join("evil.json"),
            &run_record(id, PID, "running", "2026-11-24T10:10:10Z"),
        );
        let (events, run_id) = poll_events(cfg(&root));
        assert_eq!(events, vec![], "{id}");
        assert_eq!(run_id, None, "{id}");
    }
}

// A record that names another run's file is skipped: the run id
// must be the record's own file name, so a sibling symlink cannot stand in (audit 3).
#[test]
fn run_record_named_after_another_run_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let root = root_and_outside(dir.path());
    let other = "20261124101010-fedcba9876543210";
    write(
        &runs(&root).join(format!("{RUN}.json")),
        &run_record(other, PID, "running", "2026-11-24T10:10:10Z"),
    );
    std::os::unix::fs::symlink(
        dir.path().join("outside.json"),
        runs(&root).join(format!("{other}.json")),
    )
    .unwrap();
    let (events, run_id) = poll_events(cfg(&root));
    assert_eq!(events, vec![]);
    assert_eq!(run_id, None);
}

// The watcher does not follow a symlink out of the data root
// (record file or runs folder) and skips a record that is not a regular
// file (a FIFO would block the read for good; audit 3).
#[test]
fn symlinked_or_special_run_records_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let root = root_and_outside(dir.path());
    let record = runs(&root).join(format!("{RUN}.json"));
    std::os::unix::fs::symlink(dir.path().join("outside.json"), &record).unwrap();
    assert_eq!(poll_events(cfg(&root)), (vec![], None), "symlinked record");

    std::fs::remove_file(&record).unwrap();
    let fifo = std::ffi::CString::new(record.to_str().unwrap()).unwrap();
    // SAFETY: mkfifo reads a valid NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert_eq!(poll_events(cfg(&root)), (vec![], None), "FIFO record");

    std::fs::remove_dir_all(runs(&root)).unwrap();
    std::os::unix::fs::symlink(dir.path().join("elsewhere"), runs(&root)).unwrap();
    assert_eq!(
        poll_events(cfg(&root)),
        (vec![], None),
        "symlinked runs folder"
    );
}

// The watcher reads a record by walking from the data root
// without following a symlink, so a folder on the way that is (or was
// swapped for) a symlink is refused, also one that leads back inside (review F16).
#[test]
fn records_behind_a_symlinked_folder_are_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    write(
        &root.join("demo/runs").join(format!("{RUN}.json")),
        &run_record(RUN, PID, "running", "2026-11-24T10:10:10Z"),
    );
    std::os::unix::fs::symlink(root.join("demo"), root.join("alias")).unwrap();
    let via_link = root.join("alias/runs").join(format!("{RUN}.json"));
    assert!(super::read_record(&root, &via_link).is_err());
    let direct = root.join("demo/runs").join(format!("{RUN}.json"));
    assert!(super::read_record(&root, &direct).is_ok());
}

// Requirement: an old run record whose pid was reused is not taken for this run.
#[test]
fn ignores_run_records_older_than_spawn() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &runs(dir.path()).join("old.json"),
        &run_record("old", PID, "done", "2026-01-01T00:00:00Z"),
    );
    let mut c = cfg(dir.path());
    c.not_before = SystemTime::now() + Duration::from_secs(30);
    let mut w = DiskWatcher::new(c);
    assert_eq!(w.poll(), vec![]);
    assert_eq!(w.run_id(), None);
}

// Requirement: files done, files in flight, findings by severity and cost are
// counted for this run only; each new finding is reported once.
#[test]
fn counts_files_findings_and_cost_for_this_run() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &runs(dir.path()).join(format!("{RUN}.json")),
        &run_record(RUN, PID, "running", "t"),
    );
    write(
        &files(dir.path()).join("src/a.ts.json"),
        &file_record(
            "src/a.ts",
            "analyzed",
            None,
            json!([{ "runId": "older", "costUsd": 9.0 }, { "runId": RUN, "costUsd": 0.25 }]),
            json!([
                finding("HIGH", "xss", "XSS in a", Some(RUN)),
                finding("MEDIUM", "ssrf", "SSRF in a", Some(RUN)),
                finding("CRITICAL", "rce", "old one", Some("older")),
                { "not": "a finding" }
            ]),
        ),
    );
    write(
        &files(dir.path()).join("src/deep/b.ts.json"),
        &file_record(
            "src/deep/b.ts",
            "processing",
            Some(RUN),
            json!([]),
            json!([]),
        ),
    );
    write(
        &files(dir.path()).join("c.ts.json"),
        &file_record(
            "c.ts",
            "analyzed",
            None,
            json!([{ "runId": RUN }]),
            json!([]),
        ),
    );
    let mut w = DiskWatcher::new(cfg(dir.path()));
    let events = w.poll();
    let p = progress_of(&events).expect("progress");
    assert_eq!(p.files_in_progress, 1);
    assert_eq!(p.files_analyzed, 2);
    assert_eq!(p.findings_by_severity.get("HIGH"), Some(&1));
    assert_eq!(p.findings_by_severity.get("MEDIUM"), Some(&1));
    assert_eq!(p.findings(), 2);
    assert_eq!(p.cost_usd, Some(0.25));
    assert_eq!(p.entries_without_cost, 1);
    let found: Vec<&DiskFinding> = events
        .iter()
        .filter_map(|e| match e {
            DiskEvent::Finding(f) => Some(f),
            _ => None,
        })
        .collect();
    assert_eq!(found.len(), 2);
    assert!(
        found
            .iter()
            .any(|f| f.severity == "HIGH" && f.file_path == "src/a.ts" && f.vuln_slug == "xss")
    );
    // Nothing changed: no new events.
    assert_eq!(w.poll(), vec![]);
}

// Requirement: a half-written file is retried on the next poll, not reported.
#[test]
fn half_written_file_is_retried() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &runs(dir.path()).join(format!("{RUN}.json")),
        &run_record(RUN, PID, "running", "t"),
    );
    let full = serde_json::to_vec_pretty(&file_record(
        "a.ts",
        "analyzed",
        None,
        json!([{ "runId": RUN, "costUsd": 0.5 }]),
        json!([finding("LOW", "x", "t", Some(RUN))]),
    ))
    .unwrap();
    let path = files(dir.path()).join("a.ts.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &full[..full.len() / 2]).unwrap();
    let mut w = DiskWatcher::new(cfg(dir.path()));
    let events = w.poll();
    let p = progress_of(&events).unwrap();
    assert_eq!((p.files_analyzed, p.unreadable_files), (0, 1));
    assert!(
        events
            .iter()
            .all(|e| matches!(e, DiskEvent::RunFound { .. } | DiskEvent::Progress(_)))
    );

    std::fs::write(&path, &full).unwrap();
    let p = progress_of(&w.poll()).unwrap();
    assert_eq!((p.files_analyzed, p.unreadable_files), (1, 0));
    assert_eq!(p.cost_usd, Some(0.5));
}

// Requirement: when the run record leaves "running", RunMarked carries its
// stats, once per mark.
#[test]
fn run_end_mark_is_reported_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = runs(dir.path()).join(format!("{RUN}.json"));
    write(&path, &run_record(RUN, PID, "running", "t"));
    let mut w = DiskWatcher::new(cfg(dir.path()));
    w.poll();
    let mut done = run_record(RUN, PID, "done", "t");
    done["stats"] = json!({ "filesProcessed": 3, "findingsCount": 1, "totalCostUsd": 0.75 });
    write(&path, &done);
    let events = w.poll();
    assert_eq!(
        events.last(),
        Some(&DiskEvent::RunMarked {
            phase: "done".into(),
            stats: RunRecordStats {
                files_processed: Some(3),
                findings_count: Some(1),
                total_cost_usd: Some(0.75),
                findings_revalidated: None,
            },
        })
    );
    assert_eq!(w.poll(), vec![]);
}

// Item 2 (real run 20261125163121-9d97a809e7f4d44b, timeline run2 16:31:22
// -> 16:31:37): deepsec wrote phase `error` on the stop's SIGINT, went on,
// then wrote the file record with 3 new findings and phase `done`. The
// watcher must keep reading after the first end mark, so the severities
// and the cost of the batch finished after it are counted, and the newest
// mark wins. Records shortened from the real ones.
#[test]
fn watcher_reads_on_after_an_early_error_mark() {
    const REAL: &str = "20261125163121-9d97a809e7f4d44b";
    const OLD: &str = "20261125162527-225b843abe8d0229";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = runs(root).join(format!("{REAL}.json"));
    let rec = |phase: &str, extra: serde_json::Value| {
        let mut v = run_record(REAL, PID, phase, "2026-11-25T16:31:21.904Z");
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }
        v
    };
    let backup = files(root).join("src/backup.ts.json");
    let old = || {
        vec![
            finding("CRITICAL", "path-traversal", "a", Some(OLD)),
            finding("MEDIUM", "other", "b", Some(OLD)),
            finding("BUG", "other", "c", Some(OLD)),
        ]
    };
    write(&path, &rec("running", json!({})));
    write(
        &backup,
        &file_record(
            "src/backup.ts",
            "processing",
            Some(REAL),
            json!([{ "runId": OLD, "costUsd": 0.00186513 }]),
            json!(old()),
        ),
    );
    let mut w = DiskWatcher::new(cfg(root));
    w.poll();
    // 16:31:30: the SIGINT handler's mark.
    write(
        &path,
        &rec(
            "error",
            json!({ "completedAt": "2026-11-25T16:31:30.061Z" }),
        ),
    );
    let events = w.poll();
    assert!(
        events.contains(&DiskEvent::RunMarked {
            phase: "error".into(),
            stats: RunRecordStats::default()
        }),
        "{events:?}"
    );
    // 16:31:37: the batch finished after the mark, then completeRun.
    let mut all = old();
    all.extend([
        finding("HIGH", "path-traversal", "d", Some(REAL)),
        finding("MEDIUM", "other", "e", Some(REAL)),
        finding("BUG", "other", "f", Some(REAL)),
    ]);
    write(
        &backup,
        &file_record(
            "src/backup.ts",
            "analyzed",
            None,
            json!([
                { "runId": OLD, "costUsd": 0.00186513 },
                { "runId": REAL, "costUsd": 0.0017243249999999999 }
            ]),
            json!(all),
        ),
    );
    write(
        &path,
        &rec(
            "done",
            json!({
                "completedAt": "2026-11-25T16:31:36.957Z",
                "stats": { "filesProcessed": 1, "findingsCount": 3, "totalCostUsd": 0.0017243249999999999 }
            }),
        ),
    );
    let events = w.poll();
    let p = progress_of(&events).expect("progress after the error mark");
    assert_eq!(p.findings(), 3, "{p:?}");
    assert_eq!(p.findings_by_severity.get("HIGH"), Some(&1));
    // Item 5: the file's older findings count in the total.
    assert_eq!(p.findings_in_analyzed_files, 6, "{p:?}");
    let cost = p.cost_usd.expect("cost of the batch");
    assert!((cost - 0.001724325).abs() < 1e-12, "{cost}");
    assert!(
        matches!(events.last(), Some(DiskEvent::RunMarked { phase, .. }) if phase == "done"),
        "{events:?}"
    );
}
