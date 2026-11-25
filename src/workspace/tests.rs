//! Example tests on synthetic workspaces built in temp directories.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn write_json(path: &Path, value: &Value) {
    write(path, &serde_json::to_string_pretty(value).unwrap());
}

/// A workspace directory with a config and an empty data root.
fn workspace(config: &str) -> (TempDir, Workspace) {
    let tmp = TempDir::new().unwrap();
    write(&tmp.path().join("deepsec.config.ts"), config);
    fs::create_dir_all(tmp.path().join("data")).unwrap();
    let ws = discover_with_data_root(tmp.path(), None).unwrap();
    (tmp, ws)
}

const ONE_PROJECT_CONFIG: &str =
    r#"export default defineConfig({ projects: [{ id: "demo", root: "../src" }] });"#;

fn finding(title: &str, severity: &str, extra: Value) -> Value {
    let mut f = json!({
        "findingId": format!("finding_{:0>16}", title.len()),
        "severity": severity,
        "vulnSlug": "xss",
        "title": title,
        "description": "synthetic description",
        "lineNumbers": [3, 9],
        "recommendation": "synthetic recommendation",
        "confidence": "high",
        "producedByRunId": "20260101000000-aaaaaaaaaaaaaaaa"
    });
    if let (Some(base), Some(add)) = (f.as_object_mut(), extra.as_object()) {
        for (k, v) in add {
            base.insert(k.clone(), v.clone());
        }
    }
    f
}

fn process_entry(run_id: &str, at: &str) -> Value {
    json!({
        "runId": run_id, "investigatedAt": at, "durationMs": 1000,
        "agentType": "pi", "model": "synthetic/model", "modelConfig": {},
        "findingCount": 1, "phase": "process", "costUsd": 0.25
    })
}

fn record(file_path: &str, status: &str, findings: Vec<Value>, history: Vec<Value>) -> Value {
    json!({
        "filePath": file_path,
        "projectId": "demo",
        "candidates": [{"vulnSlug": "xss", "lineNumbers": [3], "snippet": "x", "matchedPattern": "p"}],
        "lastScannedAt": "2026-01-01T00:00:00.000Z",
        "lastScannedRunId": "20260101000000-ffffffffffffffff",
        "fileHash": "00",
        "findings": findings,
        "analysisHistory": history,
        "status": status
    })
}

fn files_dir(ws: &Workspace) -> PathBuf {
    ws.data_root.join("demo").join("files")
}

fn put_record(ws: &Workspace, value: &Value) {
    let rel = value["filePath"].as_str().unwrap();
    write_json(&files_dir(ws).join(format!("{rel}.json")), value);
}

// ---------- discovery ----------

#[test]
fn discovery_walks_up_from_a_nested_directory_to_the_config() {
    let (tmp, _) = workspace("");
    let nested = tmp.path().join("a/b/c");
    fs::create_dir_all(&nested).unwrap();
    let ws = discover_with_data_root(&nested, None).unwrap();
    assert_eq!(ws.dir, tmp.path());
    assert_eq!(ws.config_file, Some(tmp.path().join("deepsec.config.ts")));
    assert_eq!(ws.data_root, tmp.path().join("data"));
}

#[test]
fn discovery_from_a_repo_root_finds_the_dot_deepsec_workspace() {
    let tmp = TempDir::new().unwrap();
    write(&tmp.path().join(".deepsec/deepsec.config.mjs"), "");
    let ws = discover_with_data_root(tmp.path(), None).unwrap();
    assert_eq!(ws.dir, tmp.path().join(".deepsec"));
    assert_eq!(
        ws.config_file,
        Some(tmp.path().join(".deepsec/deepsec.config.mjs"))
    );
    assert_eq!(ws.data_root, tmp.path().join(".deepsec/data"));
}

#[test]
fn discovery_accepts_a_dot_deepsec_with_data_but_no_config() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join(".deepsec/data")).unwrap();
    let ws = discover_with_data_root(tmp.path(), None).unwrap();
    assert_eq!(ws.dir, tmp.path().join(".deepsec"));
    assert_eq!(ws.config_file, None);
}

#[test]
fn discovery_ignores_an_empty_dot_deepsec_and_reports_not_found() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join(".deepsec")).unwrap();
    let err = discover_with_data_root(tmp.path(), None).unwrap_err();
    assert!(matches!(err, WorkspaceError::NotFound { .. }), "{err}");
}

#[test]
fn discovery_prefers_a_config_in_the_start_dir_over_dot_deepsec() {
    let tmp = TempDir::new().unwrap();
    write(&tmp.path().join("deepsec.config.js"), "");
    write(&tmp.path().join(".deepsec/deepsec.config.ts"), "");
    let ws = discover_with_data_root(tmp.path(), None).unwrap();
    assert_eq!(ws.dir, tmp.path());
}

#[test]
fn discovery_checks_config_names_in_deepsec_order() {
    // CONFIG_FILENAMES order in cli.mjs: ts, mjs, js, cjs.
    let tmp = TempDir::new().unwrap();
    write(&tmp.path().join("deepsec.config.cjs"), "");
    write(&tmp.path().join("deepsec.config.mjs"), "");
    let ws = discover_with_data_root(tmp.path(), None).unwrap();
    assert_eq!(ws.config_file, Some(tmp.path().join("deepsec.config.mjs")));
}

#[test]
fn discovery_honours_deepsec_data_root_relative_absolute_and_empty() {
    let (tmp, _) = workspace("");
    let rel = discover_with_data_root(tmp.path(), Some(OsStr::new("alt/data"))).unwrap();
    assert_eq!(rel.data_root, tmp.path().join("alt/data"));
    let abs_dir = TempDir::new().unwrap();
    let abs = discover_with_data_root(tmp.path(), Some(abs_dir.path().as_os_str())).unwrap();
    assert_eq!(abs.data_root, abs_dir.path());
    // JavaScript `"" || "data"` is "data".
    let empty = discover_with_data_root(tmp.path(), Some(OsStr::new(""))).unwrap();
    assert_eq!(empty.data_root, tmp.path().join("data"));
}

// ---------- projects ----------

#[test]
fn projects_lists_scanned_projects_and_config_only_ids_as_not_scanned_yet() {
    let config = r#"
import { defineConfig } from "deepsec/config";
// projects: [{ id: "commented-out", root: "." }]
export default defineConfig({
  defaultAgent: "pi", // <deepsec:default-agent>
  projects: [
    { id: "scanned", root: ".." },
    { "id": 'fresh', root: "../fresh", priorityPaths: ["a/", "b/"] },
    /* { id: "blocked", root: "x" }, */
    // <deepsec:projects-insert-above>
  ],
});
"#;
    let (tmp, ws) = workspace(config);
    let data = ws.data_root.join("scanned");
    write_json(
        &data.join("project.json"),
        &json!({"projectId": "scanned", "rootPath": "/src/scanned", "createdAt": "2026-01-01T00:00:00.000Z", "extra": 1}),
    );
    write(&data.join("files/a/b.ts.json"), "{}");
    write(&data.join("files/c.ts.json"), "{}");
    write(&data.join("files/notes.txt"), "");
    write(&data.join("runs/r1.json"), "{}");
    // Data dir without project.json and not declared: deepsec does not list it.
    write(&ws.data_root.join("orphan/files/x.json"), "{}");

    let list = list_projects(&ws).unwrap();
    assert!(list.warnings.is_empty(), "{:?}", list.warnings);
    let ids: Vec<&str> = list.projects.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["fresh", "scanned"]);

    let scanned = &list.projects[1];
    assert!(scanned.has_project_json && scanned.declared_in_config && !scanned.not_scanned_yet());
    assert_eq!(scanned.root_path, Some(PathBuf::from("/src/scanned")));
    assert_eq!((scanned.file_record_count, scanned.run_count), (2, 1));

    let fresh = &list.projects[0];
    assert!(fresh.not_scanned_yet() && fresh.declared_in_config);
    assert_eq!(fresh.root_path, Some(tmp.path().join("../fresh")));
    assert_eq!((fresh.file_record_count, fresh.run_count), (0, 0));
}

#[test]
fn projects_warns_on_non_literal_ids_invalid_ids_and_id_mismatch() {
    let config = r#"
const name = "x";
export default { projects: [
  { id: name, root: "." },
  { id: `p-${name}`, root: "." },
  { id: "../escape", root: "." },
  { id: "ok", root: process.cwd() },
] };
"#;
    let (_tmp, ws) = workspace(config);
    write_json(
        &ws.data_root.join("dir-name/project.json"),
        &json!({"projectId": "other-name", "rootPath": "/r"}),
    );
    let list = list_projects(&ws).unwrap();
    let ids: Vec<&str> = list.projects.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["dir-name", "ok"]);
    assert_eq!(list.projects[1].root_path, None);
    let messages: Vec<&str> = list.warnings.iter().map(|w| w.message.as_str()).collect();
    assert_eq!(
        messages
            .iter()
            .filter(|m| m.contains("`id` is not a plain string literal"))
            .count(),
        2,
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|m| m.contains("\"../escape\" is not a valid deepsec id"))
    );
    assert!(
        messages
            .iter()
            .any(|m| m.contains("`root` is not a plain string literal"))
    );
    assert!(
        messages
            .iter()
            .any(|m| m.starts_with("projectId: \"other-name\" differs"))
    );
}

#[test]
fn config_scan_reports_a_config_without_a_projects_list() {
    let scan = scan_config_projects("export default {};");
    assert!(scan.projects.is_empty());
    assert_eq!(scan.problems.len(), 1);
}

// ---------- findings ----------

#[test]
fn findings_load_all_six_verdicts_and_the_unrevalidated_case() {
    let (_tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    let verdicts = [
        "true-positive",
        "false-positive",
        "fixed",
        "uncertain",
        "accepted-risk",
        "duplicate",
    ];
    let mut findings: Vec<Value> = verdicts
        .iter()
        .map(|v| {
            finding(
                &format!("t-{v}"),
                "HIGH",
                json!({"revalidation": {"verdict": v, "reasoning": "r", "revalidatedAt": "2026-01-02T00:00:00.000Z", "runId": "rv", "model": "m"}}),
            )
        })
        .collect();
    findings.push(finding("t-none", "HIGH", json!({})));
    put_record(&ws, &record("a.ts", "analyzed", findings, vec![]));

    let load = load_findings(&ws, "demo").unwrap();
    assert!(load.warnings.is_empty(), "{:?}", load.warnings);
    let got: Vec<Option<Verdict>> = load.findings.iter().map(|f| f.verdict().cloned()).collect();
    assert_eq!(
        got,
        vec![
            Some(Verdict::TruePositive),
            Some(Verdict::FalsePositive),
            Some(Verdict::Fixed),
            Some(Verdict::Uncertain),
            Some(Verdict::AcceptedRisk),
            Some(Verdict::Duplicate),
            None,
        ]
    );
}

#[test]
fn findings_survive_a_truncated_record_with_a_warning_naming_the_file() {
    let (_tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    put_record(
        &ws,
        &record(
            "ok.ts",
            "analyzed",
            vec![finding("t", "LOW", json!({}))],
            vec![],
        ),
    );
    let full = serde_json::to_string_pretty(&record(
        "cut.ts",
        "analyzed",
        vec![finding("u", "LOW", json!({}))],
        vec![],
    ))
    .unwrap();
    let cut_path = files_dir(&ws).join("cut.ts.json");
    write(&cut_path, &full[..full.len() / 2]);

    let load = load_findings(&ws, "demo").unwrap();
    assert_eq!(load.record_files, 2);
    assert_eq!(load.findings.len(), 1);
    assert_eq!(load.findings[0].file_path, "ok.ts");
    assert_eq!(load.warnings.len(), 1);
    assert_eq!(load.warnings[0].path, cut_path);
    assert!(load.warnings[0].message.contains("invalid JSON"));
}

#[test]
fn findings_keep_an_unknown_severity_as_text_ranked_after_low() {
    let (_tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    put_record(
        &ws,
        &record(
            "a.ts",
            "analyzed",
            vec![finding("t", "SEVERE_NEW", json!({"newField": [1, 2]}))],
            vec![],
        ),
    );
    let load = load_findings(&ws, "demo").unwrap();
    assert!(
        load.warnings.is_empty(),
        "unknown fields must be ignored: {:?}",
        load.warnings
    );
    let sev = &load.findings[0].severity;
    assert_eq!(sev, &Severity::Other("SEVERE_NEW".to_string()));
    assert!(sev.rank() > Severity::Low.rank());
}

#[test]
fn findings_expose_error_status_records() {
    let (_tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    put_record(&ws, &record("good.ts", "analyzed", vec![], vec![]));
    put_record(
        &ws,
        &record(
            "dir/broken.ts",
            "error",
            vec![],
            vec![process_entry("run-1", "2026-01-03T00:00:00.000Z")],
        ),
    );
    let load = load_findings(&ws, "demo").unwrap();
    assert_eq!(load.error_records.len(), 1);
    let err = &load.error_records[0];
    assert_eq!(err.file_path, "dir/broken.ts");
    assert_eq!(err.candidate_count, 1);
    assert_eq!(
        err.last_analysis.as_ref().unwrap().run_id.as_deref(),
        Some("run-1")
    );
    assert_eq!(load.status_counts.get("error"), Some(&1));
    assert_eq!(load.status_counts.get("analyzed"), Some(&1));
}

#[test]
fn findings_name_the_missing_required_field_and_skip_only_unusable_findings() {
    let (_tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    let mut no_title = finding("x", "HIGH", json!({}));
    no_title.as_object_mut().unwrap().remove("title");
    let mut no_description = finding("kept", "HIGH", json!({}));
    no_description
        .as_object_mut()
        .unwrap()
        .remove("description");
    let mut rec = record("a.ts", "analyzed", vec![no_title, no_description], vec![]);
    rec.as_object_mut().unwrap().remove("filePath");
    put_record_at(&ws, "a.ts", &rec);

    let load = load_findings(&ws, "demo").unwrap();
    let messages: Vec<&str> = load.warnings.iter().map(|w| w.message.as_str()).collect();
    assert!(
        messages.contains(&"filePath: missing required field"),
        "{messages:?}"
    );
    assert!(
        messages.contains(&"findings[0].title: missing required field"),
        "{messages:?}"
    );
    assert!(
        messages.contains(&"findings[1].description: missing required field"),
        "{messages:?}"
    );
    assert_eq!(load.findings.len(), 1);
    assert_eq!(load.findings[0].title, "kept");
    assert_eq!(load.findings[0].index_in_file, 1);
    // filePath falls back to the record location.
    assert_eq!(load.findings[0].file_path, "a.ts");
}

fn put_record_at(ws: &Workspace, rel: &str, value: &Value) {
    write_json(&files_dir(ws).join(format!("{rel}.json")), value);
}

#[test]
fn findings_take_agent_model_marker_and_cost_from_the_producing_run_not_the_latest_entry() {
    let (_tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    let mut producing = process_entry(
        "20260101000000-aaaaaaaaaaaaaaaa",
        "2026-01-01T01:00:00.000Z",
    );
    producing["reinvestigateMarker"] = json!(2);
    let mut other_process = process_entry("other", "2026-01-01T00:30:00.000Z");
    other_process["agentType"] = json!("codex");
    let revalidate = json!({
        "runId": "rv", "investigatedAt": "2026-01-05T00:00:00.000Z", "durationMs": 1,
        "agentType": "pi", "model": "reval/model", "modelConfig": {}, "findingCount": 1,
        "phase": "revalidate", "costUsd": 9.0
    });
    let mut rec = record(
        "a.ts",
        "analyzed",
        vec![finding(
            "t",
            "MEDIUM",
            json!({"triage": {"priority": "P1", "exploitability": "trivial", "impact": "high", "reasoning": "r", "triagedAt": "2026-01-06T00:00:00.000Z", "model": "m"}}),
        )],
        vec![other_process, producing, revalidate],
    );
    rec["gitInfo"] = json!({
        "recentCommitters": [{"name": "Ann Example", "email": "ann@example.invalid", "date": "2026-01-01T00:00:00+00:00"}],
        "enrichedAt": "2026-01-01T00:00:00.000Z",
        "ownership": {"contributors": [], "approvers": [], "fetchedAt": "x",
            "escalationTeams": [{"name": "Team A", "slug": "team-a"}]}
    });
    put_record(&ws, &rec);

    let load = load_findings(&ws, "demo").unwrap();
    assert!(load.warnings.is_empty(), "{:?}", load.warnings);
    let f = &load.findings[0];
    let d = f.discovery.as_ref().unwrap();
    assert_eq!(f.agent_type(), Some("pi"));
    assert_eq!(d.model.as_deref(), Some("synthetic/model"));
    assert_eq!(d.reinvestigate_marker, Some(2));
    assert_eq!(d.cost_usd, Some(0.25));
    assert_eq!(f.discovered_at(), Some("2026-01-01T01:00:00.000Z"));
    assert_eq!(f.triage.as_ref().unwrap().priority, TriagePriority::P1);
    assert_eq!(
        f.owners.recent_committers[0].email.as_deref(),
        Some("ann@example.invalid")
    );
    assert_eq!(f.owners.teams, ["team-a"]);
    assert_eq!(f.line_numbers, [3, 9]);
    assert_eq!(f.confidence, Some(Confidence::High));
}

#[test]
fn findings_of_a_project_without_files_dir_are_empty_and_bad_ids_are_rejected() {
    let (_tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    let load = load_findings(&ws, "never-scanned").unwrap();
    assert_eq!(load, FindingsLoad::default());
    let err = load_findings(&ws, "../etc").unwrap_err();
    assert!(
        matches!(err, WorkspaceError::InvalidProjectId { .. }),
        "{err}"
    );
}

/// Writes `n` analyzed records (record `i` holds `i % 3` findings) spread
/// over 50 folders, each record padded with a snippet of `padding` bytes.
fn write_records(ws: &Workspace, n: usize, padding: usize) {
    let dir = files_dir(ws);
    let snippet = "x".repeat(padding);
    for i in 0..n {
        let findings = (0..(i % 3))
            .map(|k| finding(&format!("t{i}-{k}"), "HIGH", json!({})))
            .collect();
        let history = vec![process_entry(
            "20260101000000-aaaaaaaaaaaaaaaa",
            "2026-01-01T00:00:00.000Z",
        )];
        let mut rec = record(
            &format!("src/m{}/f{i}.ts", i % 50),
            "analyzed",
            findings,
            history,
        );
        rec["candidates"][0]["snippet"] = json!(snippet);
        write(
            &dir.join(format!("src/m{}/f{i}.ts.json", i % 50)),
            &serde_json::to_string_pretty(&rec).unwrap(),
        );
    }
}

/// A project of `n` records, written once.
fn project_of(n: usize) -> (TempDir, Workspace) {
    let (tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    write_records(&ws, n, 0);
    (tmp, ws)
}

/// Loads the project, checks that every record and finding arrived, and
/// returns the load time.
fn time_load(ws: &Workspace, n: usize) -> std::time::Duration {
    let start = Instant::now();
    let load = load_findings(ws, "demo").unwrap();
    let elapsed = start.elapsed();
    assert_eq!(load.record_files, n);
    assert_eq!(load.findings.len(), (0..n).map(|i| i % 3).sum::<usize>());
    assert!(load.warnings.is_empty());
    elapsed
}

// A large project loads whole: every record and every finding of 4000
// records arrives, with no warnings. Deterministic; runs by default.
#[test]
fn findings_load_of_many_records_is_complete() {
    const LARGE: usize = 4000;
    let (_b, large_ws) = project_of(LARGE);
    time_load(&large_ws, LARGE);
}

// The load time grows about linearly with the number of records: 8 times the
// records may take at most 16 times as long. Linear measures 5 to 9; a scan of
// the record list for every record (a quadratic step) measured about 30.
// A quadratic step much cheaper than that per pair stays hidden at this size.
// A ratio, not an absolute time, so a slow machine does not fail it. The two
// sizes are loaded in turns and the fastest of five loads of each counts, so
// other tests running at the same time slow both alike; a ratio above the
// bound is measured again (up to three times), since a quadratic step stays
// above it every time and a burst of load from other tests does not.
// Ignored by default: a wall-clock ratio can still fail by chance on a
// loaded machine, and the loader has no seam to count work deterministically.
#[test]
#[ignore = "wall-clock ratio, can fail by chance on a loaded machine; run with --ignored to check growth"]
fn findings_load_of_many_records_is_not_quadratic() {
    const SMALL: usize = 500;
    const LARGE: usize = 4000;
    let (_a, small_ws) = project_of(SMALL);
    let (_b, large_ws) = project_of(LARGE);
    let mut attempts = Vec::new();
    for _ in 0..3 {
        let (mut small, mut large) = (std::time::Duration::MAX, std::time::Duration::MAX);
        for _ in 0..5 {
            small = small.min(time_load(&small_ws, SMALL));
            large = large.min(time_load(&large_ws, LARGE));
        }
        let ratio = large.as_secs_f64() / small.as_secs_f64().max(1e-6);
        attempts.push(format!(
            "{SMALL}: {small:?}, {LARGE}: {large:?}, ratio {ratio:.1}"
        ));
        if ratio < 16.0 {
            return;
        }
    }
    panic!(
        "load time grows faster than linear (linear is about 8):\n{}",
        attempts.join("\n")
    );
}

/// Measurement, not a check: writes about 220 MB of temporary files (5000
/// records padded to about 44 KB, the average size of real records) and
/// prints the load time. Ignored because it takes many seconds and a lot of
/// disk. Run with
/// `cargo test --release findings_load_5000 -- --ignored --nocapture`.
#[test]
#[ignore = "slow measurement with 220 MB of temp files; see the comment"]
fn findings_load_5000_records_and_report_the_time() {
    let (_tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    write_records(&ws, 5000, 40_000);
    let start = Instant::now();
    let load = load_findings(&ws, "demo").unwrap();
    let elapsed = start.elapsed();
    eprintln!(
        "load_findings: 5000 records, {} findings in {elapsed:?}",
        load.findings.len()
    );
    assert_eq!(load.record_files, 5000);
    assert_eq!(load.findings.len(), (0..5000).map(|i| i % 3).sum::<usize>());
    assert!(load.warnings.is_empty());
}

// ---------- runs ----------

#[test]
fn runs_parse_records_mark_resumable_ones_and_sort_newest_first() {
    let (_tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    let runs = ws.data_root.join("demo/runs");
    let meta = |id: &str, kind: &str, phase: &str, created: &str| {
        json!({"runId": id, "projectId": "demo", "rootPath": "/r", "createdAt": created,
               "type": kind, "phase": phase, "pid": 42, "hostname": "h", "stats": {}})
    };
    let cases = [
        (
            "p-running",
            "process",
            "running",
            "2026-01-01T00:00:01.000Z",
            true,
        ),
        (
            "p-error",
            "process",
            "error",
            "2026-01-01T00:00:02.000Z",
            true,
        ),
        (
            "p-done",
            "process",
            "done",
            "2026-01-01T00:00:03.000Z",
            false,
        ),
        (
            "r-error",
            "revalidate",
            "error",
            "2026-01-01T00:00:04.000Z",
            true,
        ),
        (
            "r-done",
            "revalidate",
            "done",
            "2026-01-01T00:00:05.000Z",
            false,
        ),
        (
            "s-running",
            "scan",
            "running",
            "2026-01-01T00:00:06.000Z",
            false,
        ),
        (
            "p-paused",
            "process",
            "paused",
            "2026-01-01T00:00:07.000Z",
            false,
        ),
    ];
    for (id, kind, phase, created, _) in cases {
        write_json(
            &runs.join(format!("{id}.json")),
            &meta(id, kind, phase, created),
        );
    }
    let mut with_stats = meta("p-stats", "process", "done", "2026-01-01T00:00:00.000Z");
    with_stats["stats"] = json!({"filesProcessed": 3, "totalCostUsd": 1.5, "findingsCount": 2});
    with_stats["processorConfig"] = json!({"agentType": "pi", "model": "m", "modelConfig": {}});
    write_json(&runs.join("p-stats.json"), &with_stats);
    write(&runs.join("cut.json"), "{\"runId\": \"cut\", \"type");

    let list = list_runs(&ws, "demo").unwrap();
    assert_eq!(list.warnings.len(), 1);
    assert_eq!(list.warnings[0].path, runs.join("cut.json"));
    let ids: Vec<&str> = list.runs.iter().map(|r| r.run_id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "p-paused",
            "s-running",
            "r-done",
            "r-error",
            "p-done",
            "p-error",
            "p-running",
            "p-stats"
        ]
    );
    for (id, _, _, _, resumable) in cases {
        let run = list.runs.iter().find(|r| r.run_id == id).unwrap();
        assert_eq!(run.resumable(), resumable, "{id}");
    }
    let paused = &list.runs[0];
    assert_eq!(paused.phase, Some(RunPhase::Other("paused".to_string())));
    let stats = list.runs.last().unwrap();
    assert_eq!(stats.cost_usd(), Some(1.5));
    assert_eq!(stats.stats.files_processed, Some(3.0));
    assert_eq!(stats.agent_type.as_deref(), Some("pi"));
    assert_eq!(stats.pid, Some(42));
}

// ---------- slugs ----------

fn fake_dist(registered: usize, slug_lines: &[&str]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let mut text = String::from("// bundle\n");
    for slug in slug_lines {
        text.push_str(&format!(
            "var m = {{\n  slug: \"{slug}\",\n  description: \"d\"\n}};\n"
        ));
    }
    text.push_str(
        "function createDefaultRegistry() {\n  const registry = new MatcherRegistry();\n",
    );
    for i in 0..registered {
        text.push_str(&format!("  registry.register(m{i});\n"));
    }
    text.push_str("  return registry;\n}\n");
    write(&tmp.path().join("config.mjs"), &text);
    tmp
}

#[test]
fn slugs_come_from_the_bundle_when_its_layout_is_recognised() {
    let dist = fake_dist(2, &["xss", "auth-bypass"]);
    let list = matcher_slugs(Some(dist.path()), &FindingsLoad::default());
    assert_eq!(list.slugs, ["auth-bypass", "xss"]);
    assert_eq!(
        list.source,
        SlugSource::Builtin {
            bundle: dist.path().join("config.mjs")
        }
    );
}

#[test]
fn slugs_fall_back_to_data_when_the_bundle_does_not_match() {
    let dist = fake_dist(3, &["xss", "auth-bypass"]);
    let (_tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    put_record(
        &ws,
        &record(
            "a.ts",
            "analyzed",
            vec![finding("t", "LOW", json!({"vulnSlug": "other-logic"}))],
            vec![],
        ),
    );
    let load = load_findings(&ws, "demo").unwrap();
    let list = matcher_slugs(Some(dist.path()), &load);
    assert_eq!(list.slugs, ["other-logic", "xss"]);
    match list.source {
        SlugSource::SeenInData { reason } => assert!(reason.contains("2 slug lines"), "{reason}"),
        other => panic!("expected fallback, got {other:?}"),
    }
    let none = matcher_slugs(None, &load);
    assert!(matches!(none.source, SlugSource::SeenInData { .. }));
}

#[cfg(unix)]
#[test]
fn slugs_locate_the_dist_dir_through_a_symlinked_deepsec_on_path() {
    let dist = fake_dist(1, &["xss"]);
    write(&dist.path().join("cli.mjs"), "#!/usr/bin/env node\n");
    let bin = TempDir::new().unwrap();
    std::os::unix::fs::symlink(dist.path().join("cli.mjs"), bin.path().join("deepsec")).unwrap();
    let empty = TempDir::new().unwrap();
    let path_env = std::env::join_paths([empty.path(), bin.path()]).unwrap();
    let found = locate_deepsec_dist(Some(&path_env)).unwrap();
    assert_eq!(found, fs::canonicalize(dist.path()).unwrap());
    assert_eq!(locate_deepsec_dist(Some(empty.path().as_os_str())), None);
}

/// Machine check, not hermetic: reads the deepsec installed on PATH.
/// Run with `cargo test installed_bundle -- --ignored --nocapture`.
#[test]
#[ignore = "depends on the deepsec installed on this machine"]
fn installed_bundle_slugs_are_read() {
    let dist = locate_deepsec_dist(std::env::var_os("PATH").as_deref()).expect("deepsec on PATH");
    let slugs = builtin_slugs(&dist).unwrap();
    eprintln!("{} built-in slugs from {}", slugs.len(), dist.display());
    assert!(!slugs.is_empty());
}

// ---------- hostile data (audit 3) ----------

/// Runs f on another thread and fails when it does not finish within 5 s (a FIFO
/// read would block for ever).
fn within_5s<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .expect("the load blocked")
}

fn mkfifo(path: &Path) {
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: a valid NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
}

// A record or project file that is not a regular file (here a FIFO) is
// skipped with a warning naming it; the load never blocks (audit 3).
#[test]
fn hostile_fifo_records_are_skipped_with_a_warning() {
    let (tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    put_record(&ws, &record("src/a.ts", "analyzed", vec![], vec![]));
    let fifo = files_dir(&ws).join("src/b.ts.json");
    mkfifo(&fifo);
    fs::create_dir_all(ws.data_root.join("p2")).unwrap();
    mkfifo(&ws.data_root.join("p2/project.json"));
    fs::create_dir_all(ws.data_root.join("demo/runs")).unwrap();
    mkfifo(
        &ws.data_root
            .join("demo/runs/20260101000000-aaaaaaaaaaaaaaaa.json"),
    );
    let w = ws.clone();
    let load = within_5s(move || load_findings(&w, "demo").unwrap());
    assert_eq!(load.findings.len(), 0);
    assert!(
        load.warnings
            .iter()
            .any(|w| w.path == fifo && w.message.contains("not a regular file")),
        "{:?}",
        load.warnings
    );
    let w = ws.clone();
    let list = within_5s(move || list_projects(&w).unwrap());
    assert!(
        list.warnings
            .iter()
            .any(|w| w.message.contains("not a regular file")),
        "{:?}",
        list.warnings
    );
    let w = ws.clone();
    let runs = within_5s(move || list_runs(&w, "demo").unwrap());
    assert!(runs.runs.is_empty());
    drop(tmp);
}

// A symlink that leads outside the data root is not followed (warning; audit 3).
// One that stays inside is not followed either: no symlink below the data root
// is followed (a link that leads inside now could be swapped for one that
// leads outside), so it is a warning as well (review F16).
#[test]
fn hostile_symlinks_outside_the_data_root_are_not_followed() {
    let (tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    let outside = tmp.path().join("outside");
    write_json(
        &outside.join("record.json"),
        &record(
            "src/out.ts",
            "analyzed",
            vec![finding("leak", "HIGH", json!({}))],
            vec![],
        ),
    );
    write_json(
        &outside.join("project.json"),
        &json!({"projectId": "p2", "rootPath": "/etc"}),
    );
    put_record(
        &ws,
        &record(
            "src/in.ts",
            "analyzed",
            vec![finding("inside", "HIGH", json!({}))],
            vec![],
        ),
    );
    let link = files_dir(&ws).join("src/out.ts.json");
    std::os::unix::fs::symlink(outside.join("record.json"), &link).unwrap();
    std::os::unix::fs::symlink(
        files_dir(&ws).join("src/in.ts.json"),
        files_dir(&ws).join("src/in2.ts.json"),
    )
    .unwrap();
    fs::create_dir_all(ws.data_root.join("p2")).unwrap();
    std::os::unix::fs::symlink(
        outside.join("project.json"),
        ws.data_root.join("p2/project.json"),
    )
    .unwrap();
    let load = load_findings(&ws, "demo").unwrap();
    let titles: Vec<&str> = load.findings.iter().map(|f| f.title.as_str()).collect();
    assert_eq!(titles, vec!["inside"], "{:?}", load.warnings);
    let in2 = files_dir(&ws).join("src/in2.ts.json");
    assert!(
        load.warnings
            .iter()
            .any(|w| w.path == in2 && w.message.contains("symbolic link")),
        "{:?}",
        load.warnings
    );
    assert!(
        load.warnings
            .iter()
            .any(|w| w.path == link && w.message.contains("outside the data folder")),
        "{:?}",
        load.warnings
    );
    let list = list_projects(&ws).unwrap();
    let p2 = list.projects.iter().find(|p| p.id == "p2");
    assert!(p2.is_none_or(|p| p.root_path.is_none()), "{p2:?}");
    assert!(
        list.warnings
            .iter()
            .any(|w| w.message.contains("outside the data folder")),
        "{:?}",
        list.warnings
    );
}

// A record larger than the cap is skipped with a warning that states the cap;
// JSON nested deeper than the limit is a warning, not a crash (audit 3).
#[test]
fn hostile_oversized_and_deeply_nested_records_are_warnings() {
    let (_tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    let big = files_dir(&ws).join("big.json");
    fs::create_dir_all(big.parent().unwrap()).unwrap();
    let f = fs::File::create(&big).unwrap();
    f.set_len(super::read::MAX_RECORD_BYTES + 1).unwrap();
    let deep = files_dir(&ws).join("deep.json");
    write(
        &deep,
        &format!("{}{}", "[".repeat(100_000), "]".repeat(100_000)),
    );
    let load = load_findings(&ws, "demo").unwrap();
    assert!(
        load.warnings
            .iter()
            .any(|w| w.path == big && w.message.contains("larger than")),
        "{:?}",
        load.warnings
    );
    assert!(
        load.warnings.iter().any(|w| w.path == deep),
        "{:?}",
        load.warnings
    );
}

// A run id or project id read from data that does not have its format is
// never used (no path can be built from it): such records and folders are skipped
// with a warning (audit 3).
#[test]
fn hostile_ids_from_data_are_never_used() {
    let (_tmp, ws) = workspace(ONE_PROJECT_CONFIG);
    let runs = ws.data_root.join("demo/runs");
    write_json(
        &runs.join("20260101000000-aaaaaaaaaaaaaaaa.json"),
        &json!({"runId": "../../../outside", "projectId": "demo", "type": "process",
                "phase": "done", "createdAt": "2026-01-01T00:00:00Z", "stats": {}}),
    );
    write_json(
        &runs.join("bad id.json"),
        &json!({"runId": "bad id", "projectId": "demo", "type": "process",
                "phase": "done", "createdAt": "2026-01-01T00:00:00Z", "stats": {}}),
    );
    let list = list_runs(&ws, "demo").unwrap();
    let ids: Vec<&str> = list.runs.iter().map(|r| r.run_id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["20260101000000-aaaaaaaaaaaaaaaa"],
        "{:?}",
        list.warnings
    );
    assert!(is_valid_run_id("20261124131502-a1b2c3d4e5f60718"));
    for bad in ["", ".", "..", "../x", "/abs", "a b", "a\u{1b}b", "-x"] {
        assert!(!is_valid_run_id(bad), "{bad:?}");
    }
    write_json(
        &ws.data_root.join(" spaced/project.json"),
        &json!({"projectId": " spaced", "rootPath": "/x"}),
    );
    let projects = list_projects(&ws).unwrap();
    let spaced = projects
        .projects
        .iter()
        .find(|p| p.id == " spaced")
        .unwrap();
    assert_eq!(spaced.root_path, None, "its project.json is not read");
    assert!(
        projects
            .warnings
            .iter()
            .any(|w| w.message.contains("not a valid deepsec project id")),
        "{:?}",
        projects.warnings
    );
}
