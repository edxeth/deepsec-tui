//! Tests for the facts the advice reads: run scope, setup checkpoint, file
//! counts, and the content check. Synthetic workspaces in temp folders.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use proptest::prelude::*;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn write_json(path: &Path, value: &Value) {
    write(
        path,
        serde_json::to_string_pretty(value).unwrap().as_bytes(),
    );
}

/// A workspace with project "demo" whose code lives in <tmp>/code.
fn workspace() -> (TempDir, Workspace) {
    let tmp = TempDir::new().unwrap();
    write(
        &tmp.path().join("ws/deepsec.config.ts"),
        br#"export default defineConfig({ projects: [{ id: "demo", root: "../code" }] });"#,
    );
    fs::create_dir_all(tmp.path().join("ws/data/demo")).unwrap();
    fs::create_dir_all(tmp.path().join("code")).unwrap();
    let ws = discover_with_data_root(&tmp.path().join("ws"), None).unwrap();
    (tmp, ws)
}

fn run_json(id: &str, extra: Value) -> Value {
    let mut v = json!({
        "runId": id, "projectId": "demo", "rootPath": "/x",
        "createdAt": "2026-01-01T00:00:00.000Z", "phase": "done", "stats": {}
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

// ---- run records ----

// "never scanned" means no full scan; a full scan has no
// scannerConfig.mode (cli.mjs scan), the scan inside a direct process run
// has mode "files" (cli.mjs scanFiles).
#[test]
fn run_scope_tells_full_scans_from_direct_runs() {
    let (_t, ws) = workspace();
    let runs = ws.data_root.join("demo/runs");
    let pc = |mode: Value| json!({"agentType": "pi", "model": "m", "modelConfig": {}, "invocationMode": mode, "source": "git-diff:HEAD"});
    write_json(
        &runs.join("a1.json"),
        &run_json(
            "a1",
            json!({"type": "scan", "scannerConfig": {"matcherSlugs": []}}),
        ),
    );
    write_json(
        &runs.join("a2.json"),
        &run_json(
            "a2",
            json!({"type": "scan", "scannerConfig": {"matcherSlugs": [], "mode": "files", "source": "files:cli", "fileCount": 3}}),
        ),
    );
    write_json(
        &runs.join("a3.json"),
        &run_json(
            "a3",
            json!({"type": "process", "processorConfig": pc(json!("direct"))}),
        ),
    );
    write_json(
        &runs.join("a4.json"),
        &run_json(
            "a4",
            json!({"type": "process", "processorConfig": pc(json!("scan"))}),
        ),
    );
    write_json(
        &runs.join("a5.json"),
        &run_json(
            "a5",
            json!({"type": "process", "processorConfig": {"agentType": "pi", "model": "m", "modelConfig": {}}}),
        ),
    );
    write_json(
        &runs.join("a6.json"),
        &run_json(
            "a6",
            json!({"type": "revalidate", "processorConfig": {"agentType": "triage", "model": "m", "modelConfig": {}}}),
        ),
    );
    let list = list_runs(&ws, "demo").unwrap();
    assert!(list.warnings.is_empty(), "{:?}", list.warnings);
    let by = |id: &str| list.runs.iter().find(|r| r.run_id == id).unwrap().clone();
    assert!(by("a1").is_full_scan());
    assert_eq!(
        by("a2").scope(),
        RunScope::Direct {
            source: Some("files:cli".into())
        }
    );
    assert!(!by("a2").is_full_scan());
    assert_eq!(by("a2").scan_file_count, Some(3.0));
    assert_eq!(
        by("a3").scope(),
        RunScope::Direct {
            source: Some("git-diff:HEAD".into())
        }
    );
    assert_eq!(by("a4").scope(), RunScope::Full);
    assert_eq!(
        by("a5").scope(),
        RunScope::Full,
        "no invocationMode: older deepsec, standard mode"
    );
    assert!(by("a6").is_triage());
    assert_eq!(by("a6").scope(), RunScope::Findings);
}

// ---- setup state ----

fn setup_path(ws: &Workspace) -> std::path::PathBuf {
    ws.data_root.join("demo/setup/setup-state.json")
}

fn phases(done: &[&str]) -> Value {
    let mut m = serde_json::Map::new();
    for p in done {
        m.insert(
            p.to_string(),
            json!({"status": "complete", "startedAt": "t", "completedAt": "t"}),
        );
    }
    Value::Object(m)
}

fn state(extra: Value) -> Value {
    let mut v = json!({"version": 1, "projectId": "demo", "targetRoot": "/x", "phases": {}, "matcherAttempts": []});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn progress(ws: &Workspace, alive: bool) -> Result<SetupProgress, String> {
    match read_setup_state(ws, "demo", &mut Vec::new()).unwrap() {
        SetupRead::Read(s) => Ok(s.progress(alive)),
        SetupRead::Missing => Err("missing".into()),
        SetupRead::Unreadable(why) => Err(why),
    }
}

const BEFORE_PROCESS: [&str; 6] = [
    "scaffold",
    "install",
    "login",
    "info",
    "baseline-scan",
    "coverage",
];

// Setup state: every stop deepsec records maps to a reason.
#[test]
fn setup_progress_from_checkpoints() {
    let (_t, ws) = workspace();
    let p = setup_path(&ws);
    assert_eq!(progress(&ws, false), Err("missing".into()));

    let mut all = BEFORE_PROCESS.to_vec();
    all.push("process");
    write_json(
        &p,
        &state(json!({"phases": phases(&all), "processRunId": "r"})),
    );
    assert_eq!(progress(&ws, false), Ok(SetupProgress::Complete));

    // init --through coverage: matchers and final-scan never ran, so the
    // next open phase is the AI review.
    write_json(&p, &state(json!({"phases": phases(&BEFORE_PROCESS)})));
    assert_eq!(
        progress(&ws, false),
        Ok(SetupProgress::Stopped {
            at: Some(SetupPhase::Process),
            why: SetupStop::NotFinished
        })
    );

    // Coverage gate (cli.mjs: lastError written with its own code).
    write_json(
        &p,
        &state(json!({"phases": phases(&BEFORE_PROCESS),
        "lastError": {"phase": "coverage", "code": "SCAN_COVERAGE_INSUFFICIENT", "message": "m", "at": "t"}})),
    );
    assert_eq!(
        progress(&ws, false),
        Ok(SetupProgress::Stopped {
            at: Some(SetupPhase::Coverage),
            why: SetupStop::NeedsInput
        })
    );

    // Cost limit inside the process phase: failPhase writes error.name.
    let mut ph = phases(&BEFORE_PROCESS);
    ph["process"] = json!({"status": "error", "startedAt": "t"});
    write_json(
        &p,
        &state(json!({"phases": ph.clone(),
        "lastError": {"phase": "process", "code": "SetupProtocolError", "message": "m", "at": "t"}})),
    );
    assert_eq!(
        progress(&ws, false),
        Ok(SetupProgress::Stopped {
            at: Some(SetupPhase::Process),
            why: SetupStop::Limit
        })
    );

    // A login question.
    write_json(
        &p,
        &state(json!({"phases": {"login": {"status": "error"}},
        "lastError": {"phase": "login", "code": "SetupProtocolError", "message": "m", "at": "t"}})),
    );
    assert_eq!(
        progress(&ws, false),
        Ok(SetupProgress::Stopped {
            at: Some(SetupPhase::Login),
            why: SetupStop::NeedsInput
        })
    );

    // Any other error.
    write_json(
        &p,
        &state(json!({"phases": {"info": {"status": "error"}},
        "lastError": {"phase": "info", "code": "Error", "message": "m", "at": "t"}})),
    );
    assert_eq!(
        progress(&ws, false),
        Ok(SetupProgress::Stopped {
            at: Some(SetupPhase::Info),
            why: SetupStop::Failed
        })
    );

    // A phase left running: interrupted unless a live setup holds the lock.
    ph["process"] = json!({"status": "running", "startedAt": "t"});
    write_json(&p, &state(json!({"phases": ph, "currentPhase": "process"})));
    assert_eq!(
        progress(&ws, false),
        Ok(SetupProgress::Stopped {
            at: Some(SetupPhase::Process),
            why: SetupStop::Interrupted
        })
    );
    assert_eq!(
        progress(&ws, true),
        Ok(SetupProgress::Running {
            phase: Some(SetupPhase::Process)
        })
    );
}

// A half-written, foreign or hostile checkpoint is "unreadable", not "no
// setup" (deepsec would start over; the advice must say it does not know).
#[test]
fn setup_state_that_cannot_be_used_is_unreadable() {
    let (tmp, ws) = workspace();
    let p = setup_path(&ws);
    let cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "half",
            br#"{"version": 1, "projectId": "demo", "pha"#.to_vec(),
        ),
        (
            "version",
            serde_json::to_vec(&json!({"version": 2, "projectId": "demo", "phases": {}})).unwrap(),
        ),
        (
            "project",
            serde_json::to_vec(&json!({"version": 1, "projectId": "other", "phases": {}})).unwrap(),
        ),
        (
            "phases",
            serde_json::to_vec(&json!({"version": 1, "projectId": "demo"})).unwrap(),
        ),
        ("array", b"[]".to_vec()),
    ];
    for (name, bytes) in cases {
        write(&p, &bytes);
        assert!(
            progress(&ws, false).is_err_and(|e| e != "missing"),
            "{name}"
        );
    }
    fs::remove_file(&p).unwrap();
    write(
        &tmp.path().join("elsewhere.json"),
        &serde_json::to_vec(&state(json!({}))).unwrap(),
    );
    symlink(tmp.path().join("elsewhere.json"), &p).unwrap();
    let err = progress(&ws, false).unwrap_err();
    assert!(err.contains("cannot read"), "{err}");
}

// The setup lock (cli.mjs acquireSetupLock) gives the pid to check.
#[test]
fn setup_lock_pid_is_read_from_the_workspace_folder() {
    let (_t, ws) = workspace();
    assert_eq!(read_setup_lock_pid(&ws), None);
    write_json(
        &ws.dir.join(SETUP_LOCK_FILE),
        &json!({"pid": 4242, "startedAt": "t", "command": []}),
    );
    assert_eq!(read_setup_lock_pid(&ws), Some(4242));
    write(&ws.dir.join(SETUP_LOCK_FILE), b"{\"pid\": ");
    assert_eq!(read_setup_lock_pid(&ws), None);
}

// ---- file summary ----

fn file_record(path: &str, status: &str, extra: Value) -> Value {
    let mut v = json!({
        "filePath": path, "projectId": "demo", "candidates": [],
        "lastScannedAt": "2026-01-02T00:00:00.000Z", "lastScannedRunId": "s",
        "fileHash": "", "findings": [], "analysisHistory": [], "status": status
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn put(ws: &Workspace, value: &Value) {
    let rel = value["filePath"].as_str().unwrap();
    write_json(
        &ws.data_root.join("demo/files").join(format!("{rel}.json")),
        value,
    );
}

// Plan D closing line: open findings per severity are those the findings
// browser's "open" filter keeps: no verdict, true positive, uncertain or an
// unknown verdict; not fixed, false positive, accepted risk or duplicate
// (deepsec export without --include-resolved). A finding the browser skips
// (no title) is not counted.
#[test]
fn file_summary_counts_open_findings_by_severity() {
    let (_t, ws) = workspace();
    let f = |sev: &str, verdict: Option<&str>| {
        let mut v = json!({"severity": sev, "title": "t"});
        if let Some(x) = verdict {
            v["revalidation"] = json!({"verdict": x});
        }
        v
    };
    put(
        &ws,
        &file_record(
            "a.ts",
            "analyzed",
            json!({"findings": [
                f("CRITICAL", None),
                f("HIGH", Some("true-positive")),
                f("HIGH", Some("uncertain")),
                f("HIGH", Some("fixed")),
                f("HIGH", Some("false-positive")),
                f("MEDIUM", Some("accepted-risk")),
                f("MEDIUM", Some("duplicate")),
                f("MEDIUM", Some("later")),
                {"severity": "MEDIUM", "title": "t", "revalidation": {}},
                {"severity": "BUG"},
                f("HIGH_BUG", None),
                f("BUG", None),
                f("LOW", None),
            ]}),
        ),
    );
    let sum = summarize_files(&ws, "demo").unwrap();
    let open = |s: Severity| sum.open_by_severity.get(&s).copied().unwrap_or(0);
    assert_eq!(open(Severity::Critical), 1);
    assert_eq!(open(Severity::High), 2);
    assert_eq!(open(Severity::Medium), 2);
    assert_eq!(open(Severity::HighBug), 1);
    assert_eq!(open(Severity::Bug), 1);
    assert_eq!(open(Severity::Low), 1);
}

// Waiting = what plain process takes besides errors (cli.mjs process2:
// pending, or processing with a reclaimable lock); unchecked = findings
// without revalidation (what plain revalidate takes).
#[test]
fn file_summary_counts_waiting_files_and_unchecked_findings() {
    let (_t, ws) = workspace();
    put(&ws, &file_record("a.ts", "pending", json!({})));
    put(&ws, &file_record("b.ts", "error", json!({})));
    put(
        &ws,
        &file_record(
            "c.ts",
            "processing",
            json!({"lockedByRunId": "live", "lockedAt": "t"}),
        ),
    );
    put(
        &ws,
        &file_record(
            "d.ts",
            "processing",
            json!({"lockedByRunId": "dead", "lockedAt": "t"}),
        ),
    );
    put(
        &ws,
        &file_record(
            "e.ts",
            "processing",
            json!({"lockedByRunId": "gone", "lockedAt": "t"}),
        ),
    );
    put(&ws, &file_record("f.ts", "processing", json!({})));
    put(
        &ws,
        &file_record(
            "g.ts",
            "analyzed",
            json!({"findings": [
                {"severity": "CRITICAL", "title": "x"},
                {"severity": "HIGH", "title": "y"},
                {"severity": "HIGH", "title": "z", "revalidation": {"verdict": "true-positive"}},
                {"severity": "MEDIUM", "title": "w"},
            ]}),
        ),
    );
    write(
        &ws.data_root.join("demo/files/h.ts.json"),
        b"{\"filePath\": ",
    );
    let sum = summarize_files(&ws, "demo").unwrap();
    assert_eq!(sum.record_files, 8);
    assert_eq!(sum.unreadable, 1);
    assert_eq!(sum.unchecked_at_least(&Severity::High), 2);
    assert_eq!(sum.unchecked_at_least(&Severity::Low), 3);

    let run = |id: &str, phase: &str| {
        let mut r = list_runs_fixture(id);
        r.phase = Some(RunPhase::parse(phase));
        r
    };
    let runs = vec![run("live", "running"), run("dead", "running")];
    let counts = sum.counts(&runs, |r| r.run_id == "live");
    assert_eq!(
        counts,
        FileCounts {
            waiting: 4,
            in_progress: 1,
            analyzed: 1,
            error: 1,
            unknown: 1
        }
    );
    assert_eq!(sum.locked_by("dead"), 1);
    // Real run: a run whose record says error while its process lives
    // still holds its files (deepsec writes done later).
    let runs = vec![run("live", "error"), run("dead", "error")];
    assert_eq!(sum.counts(&runs, |r| r.run_id == "live"), counts);
}

fn list_runs_fixture(id: &str) -> RunRecord {
    let (_t, ws) = workspace();
    write_json(
        &ws.data_root.join(format!("demo/runs/{id}.json")),
        &run_json(id, json!({"type": "process"})),
    );
    list_runs(&ws, "demo").unwrap().runs.remove(0)
}

// ---- content hash ----

// deepsec's fileHash (cli.mjs scanFiles): readFileSync(utf-8), CRLF -> LF,
// sha256 hex. Expected digests computed with Node 26 (fs.readFileSync of
// the same bytes, then crypto), independent of this code.
#[test]
fn content_hash_matches_node() {
    let cases: [(&[u8], &str); 11] = [
        (
            b"abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            b"a\r\nb\r\n",
            "911169ddaaf146aff539f58c26c489af3b892dff0fe283c1c264c65ae5aa59a2",
        ),
        (
            b"a\rb\r\r\nc",
            "b44663cc451b949b1006b0663c233b03fbd711548fc6e64e9a9ee79f871579b2",
        ),
        (
            &[0x61, 0xff, 0x62],
            "05087813392efc16fe8ff448920c6328e53af865df39419436659d9ffda90f7b",
        ),
        (
            &[0xef, 0xbb, 0xbf, 0x78],
            "84144a41283d6dc344addf4e83189d83fdd656439675abf54e6f44ccb73b4eb6",
        ),
        (
            &[0xe2, 0x82, 0x61],
            "94b964456d33b6a0fb82bd59fb16d700eb6d2fea5366d4974e28980cc9c7144e",
        ),
        (
            &[0xf0, 0x9f, 0x98],
            "83d544ccc223c057d2bf80d3f2a32982c32c3c0db8e2674820da5064783fb097",
        ),
        (
            &[0xc0, 0xaf, 0x61],
            "85c19ece421fc0dd7f225342a4b573b06f825cb4dc6930b18c7f5768592868dd",
        ),
        (
            &[0xed, 0xa0, 0x80, 0x61],
            "abd2a8ebf3826450e43dbde66993c353a84d2abba4e432970d92f9a88799c463",
        ),
        (
            &[0xf0, 0x9f, 0x98, 0x80, 0x0d, 0x0a, 0xe2, 0x82, 0xac, 0x0d],
            "06eea82eeaf46dafc78dc946929c7d76f82a17423b6a9ef17261683066875e36",
        ),
        (
            &[0x0d, 0xff, 0x0a],
            "bf7135cbd432968b959fffc69d6234e3456e0371902e984955c43e489eac339d",
        ),
    ];
    for (bytes, want) in cases {
        assert_eq!(deepsec_content_hash(bytes), want, "{bytes:?}");
    }
    // Direct mode stores "" for an empty file.
    assert_eq!(deepsec_content_hash(b""), "");
}

// deepsec's direct-mode ignore list (cli.mjs IGNORE_DIRS with minimatch
// dot:true). Expected values from minimatch itself (deepsec's copy, run
// under Node), independent of this code.
#[test]
fn skip_list_matches_minimatch() {
    let cases = [
        ("src/a.ts", false),
        ("dist", false),
        ("dist/a.js", true),
        ("a/dist/b.js", true),
        ("a/dist", false),
        ("README.md", true),
        (".md", true),
        ("docs/x.mdx", true),
        ("a.test.ts", true),
        ("a.test.mjs", false),
        ("x/a.spec.jsx", true),
        ("types.d.ts", true),
        ("jest-setup.js", true),
        ("jest-setup", false),
        ("test/a.go", true),
        ("tests", false),
        ("src/tests/b.py", true),
        ("content/docs/a.ts", true),
        ("content/docs", false),
        ("a/content/docs-wip/x", true),
        ("content/doc/a", false),
        ("node_modules/x/y.js", true),
        (".git/config", true),
        (".deepsec/data/p/f.json", true),
        (".deepsec/x.ts", false),
        ("a/.next/b", true),
        ("x.MD", false),
        ("Test/a.ts", false),
        ("src/fixtures", false),
        ("src/fixtures/a", true),
        ("a.tsx.test.ts", true),
        ("foo.test.tsx", true),
        ("__tests__/a.js", true),
        ("target/debug/x", true),
        ("b/build/c", true),
        ("coverage/lcov.info", true),
        (".turbo/x", true),
        ("testserver/a", true),
    ];
    for (path, want) in cases {
        assert_eq!(deepsec_skips_path(path), want, "{path}");
    }
}

// ---- content check ----

const SCANNED: &str = "2026-01-02T00:00:00.000Z";
const LATER: &str = "2026-01-03T00:00:00.000Z";
const EARLIER: &str = "2026-01-01T00:00:00.000Z";

fn version(content: &[u8], status: &str, review_at: Option<&str>) -> RecordVersion {
    RecordVersion {
        file_hash: deepsec_content_hash(content),
        status: Some(FileStatus::parse(status)),
        last_scanned_at: Some(SCANNED.to_string()),
        last_review_at: review_at.map(str::to_string),
    }
}

// "not reviewed in its current version" from the record's
// hash, status and times (a scan never resets analyzed).
#[test]
fn reviewed_in_current_version_cases() {
    let (tmp, _ws) = workspace();
    let root = tmp.path().join("code");
    write(&root.join("src/a.ts"), b"let a = 1;\r\n");
    let same = version(b"let a = 1;\n", "analyzed", Some(LATER));
    let check =
        |rel: &str, rec: Option<&RecordVersion>| reviewed_in_current_version(&root, rel, rec);

    assert_eq!(
        check("src/a.ts", Some(&same)),
        Reviewed::Reviewed,
        "CRLF normalised as deepsec does"
    );
    assert_eq!(
        check(
            "src/a.ts",
            Some(&version(b"let a = 2;\n", "analyzed", Some(LATER)))
        ),
        Reviewed::Changed
    );
    assert_eq!(
        check("src/a.ts", Some(&version(b"let a = 1;\n", "pending", None))),
        Reviewed::NotReviewed
    );
    assert_eq!(
        check(
            "src/a.ts",
            Some(&version(b"let a = 1;\n", "error", Some(LATER)))
        ),
        Reviewed::NotReviewed
    );
    assert!(matches!(
        check("src/a.ts", Some(&version(b"let a = 1;\n", "analyzed", Some(EARLIER)))),
        Reviewed::Unknown(w) if w.contains("scanned again")
    ));
    assert_eq!(check("src/a.ts", None), Reviewed::NoRecord);
    assert_eq!(check("src/gone.ts", Some(&same)), Reviewed::Gone);
    assert_eq!(check("docs/readme.md", None), Reviewed::Skipped);
    // deepsec's list reader drops an ignored path also when it has a record
    // (resolveFiles 78884: the ignore filter does not look at records), so
    // passing it again would never review it.
    write(&root.join("docs/readme.md"), b"x");
    assert_eq!(
        check(
            "docs/readme.md",
            Some(&version(b"y", "analyzed", Some(LATER)))
        ),
        Reviewed::Skipped
    );
    // A name that is not a plain path inside the project
    // may not go on a list at all: refused, not "unknown".
    for bad in [
        "../code/src/a.ts",
        "/etc/passwd",
        "",
        "src/../src/a.ts",
        "a\\b",
    ] {
        assert!(
            matches!(check(bad, Some(&same)), Reviewed::Refused(_)),
            "{bad:?}"
        );
    }
}

// Bounded reads (brief): no symlink out of (or inside) the project root, no
// FIFO or device, no file over the size cap.
#[test]
fn content_check_does_not_follow_links_or_read_special_or_huge_files() {
    let (tmp, ws) = workspace();
    let root = tmp.path().join("code");
    write(&tmp.path().join("secret.ts"), b"x");
    symlink(tmp.path().join("secret.ts"), root.join("link.ts")).unwrap();
    fs::create_dir_all(tmp.path().join("outdir")).unwrap();
    write(&tmp.path().join("outdir/b.ts"), b"x");
    symlink(tmp.path().join("outdir"), root.join("dirlink")).unwrap();
    let rec = version(b"x", "analyzed", Some(LATER));
    for rel in ["link.ts", "dirlink/b.ts"] {
        let got = reviewed_in_current_version(&root, rel, Some(&rec));
        assert!(
            matches!(&got, Reviewed::Refused(w) if w.contains("symbolic link")),
            "{rel}: {got:?}"
        );
        // Also without a record: such a file is never passed
        // (deepsec follows the link, 78883-78885).
        let got = reviewed_in_current_version(&root, rel, None);
        assert!(matches!(&got, Reviewed::Refused(_)), "{rel}: {got:?}");
    }
    let fifo = root.join("pipe.ts");
    let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: mkfifo with a valid C string.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let got = reviewed_in_current_version(&root, "pipe.ts", Some(&rec));
    assert!(
        matches!(&got, Reviewed::Refused(w) if w.contains("regular")),
        "{got:?}"
    );

    // Size cap through check_paths' per-file limit.
    write(&root.join("big.ts"), &[b'a'; 100]);
    put(
        &ws,
        &file_record(
            "big.ts",
            "analyzed",
            json!({"fileHash": deepsec_content_hash(&[b'a'; 100])}),
        ),
    );
    let limits = CheckLimits {
        max_files: 10,
        max_total_bytes: 1000,
        max_file_bytes: 99,
    };
    write(&root.join("big-new.ts"), &[b'a'; 100]);
    let names = ["big.ts".to_string(), "big-new.ts".to_string()];
    let got = check_paths(&ws, "demo", &root, &names, limits);
    // Too large is refused, with or without a record (it can
    // never be judged, so it must not come back on every run).
    assert!(got.unknown.is_empty(), "{got:?}");
    assert_eq!(got.refused.len(), 2, "{got:?}");
    assert!(got.refused[0].1.contains("larger than"), "{got:?}");
}

// Requirement: names that need no reading (refused, skipped by
// deepsec) take no place in the check window, so a real source sorting
// after them is still checked.
#[test]
fn refused_and_skipped_names_take_no_place_in_the_window() {
    let (tmp, ws) = workspace();
    let root = tmp.path().join("code");
    write(&root.join("z.ts"), b"z");
    write(&root.join("a/node_modules/x.ts"), b"x");
    let paths: Vec<String> = ["../bad.ts", "a/node_modules/x.ts", "b/test/y.ts", "z.ts"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let one = CheckLimits {
        max_files: 1,
        ..CheckLimits::default()
    };
    let got = check_paths(&ws, "demo", &root, &paths, one);
    assert_eq!(got.not_reviewed, vec!["z.ts".to_string()], "{got:?}");
    assert_eq!((got.skipped, got.refused.len(), got.over_limit), (2, 1, 0));
    assert_eq!(got.total, 4);
}

// Batch check (brief): counts, the paths not reviewed, and an honest
// "unknown for n" when the file or byte cap is hit.
#[test]
fn check_paths_counts_and_caps() {
    let (tmp, ws) = workspace();
    let root = tmp.path().join("code");
    let review = |content: &[u8]| {
        json!({
            "fileHash": deepsec_content_hash(content),
            "lastScannedAt": SCANNED,
            "analysisHistory": [{"runId": "r", "investigatedAt": LATER, "agentType": "pi", "model": "m"}],
        })
    };
    write(&root.join("ok.ts"), b"same");
    put(&ws, &file_record("ok.ts", "analyzed", review(b"same")));
    write(&root.join("changed.ts"), b"new");
    put(&ws, &file_record("changed.ts", "analyzed", review(b"old")));
    write(&root.join("new.ts"), b"n");
    write(&root.join("notes.md"), b"n");
    let paths: Vec<String> = [
        "ok.ts",
        "changed.ts",
        "new.ts",
        "notes.md",
        "deleted.ts",
        "ok.ts",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let got = check_paths(&ws, "demo", &root, &paths, CheckLimits::default());
    assert_eq!(got.total, 5);
    assert_eq!(got.reviewed, 1);
    assert_eq!(
        got.not_reviewed,
        vec!["changed.ts".to_string(), "new.ts".to_string()]
    );
    assert_eq!(
        (got.skipped, got.gone, got.unknown.len(), got.over_limit),
        (1, 1, 0, 0)
    );
    assert!(got.refused.is_empty() && got.not_checked.is_empty());

    let few = CheckLimits {
        max_files: 2,
        ..CheckLimits::default()
    };
    // The window is taken in byte order of the names (every file here was
    // written after its review time, so none looks reviewed): changed.ts
    // and deleted.ts fit; notes.md, which deepsec skips, takes no place in
    // it and is counted as skipped.
    let got = check_paths(&ws, "demo", &root, &paths, few);
    assert_eq!(
        (
            got.reviewed,
            got.not_reviewed.len(),
            got.over_limit,
            got.skipped
        ),
        (0, 1, 2, 1)
    );
    // Past a limit is "not checked", never offered as unknown.
    assert_eq!((got.unknown.len(), got.not_checked.len()), (0, 2));

    let small = CheckLimits {
        max_total_bytes: 5,
        ..CheckLimits::default()
    };
    let got = check_paths(&ws, "demo", &root, &paths, small);
    // In byte order: changed.ts (3 bytes) fits, new.ts has no record to
    // compare (nothing read); ok.ts (4 more) would pass 5.
    assert_eq!((got.reviewed, got.over_limit), (0, 1), "{got:?}");
    assert_eq!(
        got.not_reviewed,
        vec!["changed.ts".to_string(), "new.ts".to_string()],
        "{got:?}"
    );
    assert_eq!(got.not_checked.len(), 1, "{got:?}");
}

proptest! {
    // Brief: a file hashed, then unchanged, is Reviewed; one changed byte
    // makes it Changed. Content without CR so that the byte change cannot
    // be undone by CRLF normalisation; arbitrary bytes for the unchanged
    // half.
    #[test]
    fn unchanged_is_reviewed_and_one_changed_byte_is_changed(
        any_bytes in prop::collection::vec(any::<u8>(), 0..300),
        text in prop::collection::vec(prop::sample::select(b"ab\n z{}".to_vec()), 1..300),
        at in any::<prop::sample::Index>(),
        to in prop::sample::select(b"ab\n z{}".to_vec()),
    ) {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        for (name, content) in [("any.bin", &any_bytes), ("text.ts", &text)] {
            fs::write(root.join(name), content).unwrap();
            let rec = version(content, "analyzed", Some(LATER));
            prop_assert_eq!(reviewed_in_current_version(root, name, Some(&rec)), Reviewed::Reviewed);
        }
        let i = at.index(text.len());
        prop_assume!(text[i] != to);
        let rec = version(&text, "analyzed", Some(LATER));
        let mut changed = text.clone();
        changed[i] = to;
        fs::write(root.join("text.ts"), &changed).unwrap();
        prop_assert_eq!(reviewed_in_current_version(root, "text.ts", Some(&rec)), Reviewed::Changed);
    }
}

// A set larger than the content check's window. Each run reviews the first
// files the cut takes (here 2, as a check takes 50); the window (here 4 files) must reach the
// files past it on later runs, so repeated runs review the whole set. With the window always
// taking the same first files, the run after the second finds nothing to do while 8 files were
// never checked.
#[test]
fn repeated_runs_work_through_a_set_larger_than_the_window() {
    let (tmp, ws) = workspace();
    let root = tmp.path().join("code");
    let names: Vec<String> = (0..12).map(|i| format!("f{i:02}.ts")).collect();
    for n in &names {
        write(&root.join(n), n.as_bytes());
    }
    let window = CheckLimits {
        max_files: 4,
        ..CheckLimits::default()
    };
    let mut reviewed = std::collections::BTreeSet::new();
    for _run in 0..6 {
        let got = check_paths(&ws, "demo", &root, &names, window);
        let mut cut = got.not_reviewed.clone();
        cut.sort();
        for n in cut.into_iter().take(2) {
            // deepsec writes the review after the file was read; a time
            // after the file's modification.
            put(
                &ws,
                &file_record(
                    &n,
                    "analyzed",
                    json!({
                        "fileHash": deepsec_content_hash(n.as_bytes()),
                        "lastScannedAt": SCANNED,
                        "analysisHistory": [{"runId": "r", "investigatedAt": "2999-01-01T00:00:00.000Z", "agentType": "pi", "model": "m"}],
                    }),
                ),
            );
            reviewed.insert(n);
        }
    }
    assert_eq!(reviewed.len(), 12, "reviewed after 6 runs: {reviewed:?}");
    let got = check_paths(&ws, "demo", &root, &names, window);
    assert!(got.not_reviewed.is_empty(), "{got:?}");
}
