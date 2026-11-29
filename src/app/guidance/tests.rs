//! Tests of the guidance glue with synthetic workspaces and disposable git
//! repositories (no network; config folders in temp folders).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use super::*;
use crate::advice::{
    REMINDER_BRANCH, REMINDER_GIT_HINTS_OFF, REMINDER_UNCOMMITTED, REMINDER_UNPUSHED,
    STEP_CONTINUE_SETUP, STEP_PROCESS_WAITING, STEP_WAIT_RUNNING,
};
use crate::workspace::deepsec_content_hash;

thread_local! {
    /// The content check's window for readings on this thread.
    static CHECK_WINDOW: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The window set by [set_check_window] on this thread.
pub(super) fn check_window() -> Option<usize> {
    CHECK_WINDOW.with(std::cell::Cell::get)
}

/// A small content check window for readings on this thread (None: the
/// default).
pub(super) fn set_check_window(n: Option<usize>) {
    CHECK_WINDOW.with(|c| c.set(n));
}

const SCANNED: &str = "2026-11-20T10:00:00.000Z";
const LATER: &str = "2026-11-21T10:00:00.000Z";

struct Fx {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    /// The workspace folder (holds deepsec.config.ts and data/).
    ws_dir: PathBuf,
    /// The repository's top folder.
    repo: PathBuf,
    /// The project's code folder (the repository, or a folder in it).
    code: PathBuf,
    home: PathBuf,
    config: PathBuf,
    /// A bin folder whose git leaves a marker each time it runs, then runs
    /// the real git.
    bin: PathBuf,
}

fn real_git() -> PathBuf {
    crate::gitfacts::Git::locate(
        std::env::var_os("PATH").as_deref(),
        Vec::<(OsString, OsString)>::new(),
        std::time::Duration::from_secs(10),
        1 << 20,
    )
    .expect("git on PATH")
    .program()
    .to_path_buf()
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn write_json(path: &Path, v: &Value) {
    write(path, &v.to_string());
}

impl Fx {
    /// [Fx::new], or None (after a line on stderr) without a git new enough.
    fn new_or_skip(test: &str, sub: &str) -> Option<Fx> {
        crate::gitfacts::testgit::git_or_skip(test)?;
        Some(Fx::new(sub))
    }

    /// A workspace with project "app" whose code folder is `sub` inside a
    /// fresh repository ("" for the repository itself).
    fn new(sub: &str) -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let repo = base.join("repo");
        let code = if sub.is_empty() {
            repo.clone()
        } else {
            repo.join(sub)
        };
        std::fs::create_dir_all(&code).unwrap();
        let home = base.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let ws_dir = base.join("ws");
        // The declared root is the code folder: deepsec reads a list there
        // (resolveProjectIdForDirect 74063-74081).
        let declared = if sub.is_empty() {
            "../repo".to_string()
        } else {
            format!("../repo/{sub}")
        };
        write(
            &ws_dir.join("deepsec.config.ts"),
            &format!(r#"export default {{ projects: [{{ id: "app", root: "{declared}" }}] }};"#),
        );
        write_json(
            &ws_dir.join("data/app/project.json"),
            &json!({"projectId": "app", "rootPath": code.to_str().unwrap()}),
        );
        // A finished full scan, so the advice does not ask for setup.
        write_json(
            &ws_dir.join("data/app/runs/scan.json"),
            &json!({"runId": "20261120100000-scan", "projectId": "app", "type": "scan",
                "phase": "done", "createdAt": SCANNED, "stats": {}}),
        );
        let bin = base.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let marker = base.join("git-ran");
        crate::testprog::write_program(
            &bin.join("git"),
            &format!(
                "#!/bin/sh\ntouch '{}'\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
                marker.display(),
                base.join("git-log").display(),
                real_git().display()
            ),
        );
        let fx = Fx {
            _tmp: tmp,
            config: base.join("config"),
            base,
            ws_dir,
            repo,
            code,
            home,
            bin,
        };
        fx.git(&fx.repo, &["init", "-q"]);
        fx
    }

    fn git(&self, dir: &Path, args: &[&str]) {
        let out = Command::new(real_git())
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn commit_all(&self, msg: &str) {
        self.git(&self.repo, &["add", "-A"]);
        self.git(&self.repo, &["commit", "-q", "--allow-empty", "-m", msg]);
    }

    fn git_ran(&self) -> bool {
        self.base.join("git-ran").exists()
    }

    fn forget_git_ran(&self) {
        let _ = std::fs::remove_file(self.base.join("git-ran"));
    }

    fn request(&self, generation: u64) -> Request {
        let ws = crate::workspace::discover_with_data_root(&self.ws_dir, None).unwrap();
        let path = std::env::join_paths(
            std::iter::once(self.bin.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        Request {
            generation,
            deepsec_found: true,
            workspace: Some(ws),
            project: Some("app".into()),
            root: Some(self.code.clone()),
            trust_dir: Ok(self.config.clone()),
            path_env: Some(path.clone()),
            git_env: Some(vec![
                (OsString::from("HOME"), self.home.clone().into_os_string()),
                (OsString::from("PATH"), path),
            ]),
            latest: None,
        }
    }

    fn trust(&self) {
        crate::trust::TrustStore::new(&self.config)
            .trust(&self.code)
            .unwrap();
    }

    /// A file record reviewed in this exact content (relative to the code
    /// folder).
    fn reviewed(&self, rel: &str, content: &str) {
        self.record(rel, "analyzed", content);
    }

    fn record(&self, rel: &str, status: &str, content: &str) {
        write_json(
            &self.ws_dir.join(format!("data/app/files/{rel}.json")),
            &json!({"filePath": rel, "projectId": "app", "status": status,
                "fileHash": deepsec_content_hash(content.as_bytes()),
                "lastScannedAt": SCANNED, "findings": [], "candidates": [],
                "analysisHistory": [{"runId": "r1", "investigatedAt": LATER,
                    "agentType": "pi", "model": "m", "phase": "process"}]}),
        );
    }
}

/// Every update of one request, in order.
fn updates(req: &Request) -> Vec<Update> {
    let mut out = Vec::new();
    gather(req, |u| {
        out.push(u);
        true
    });
    out
}

fn last(req: &Request) -> Guidance {
    updates(req).pop().unwrap().guidance
}

fn reminder<'a>(g: &'a Guidance, id: &str) -> Option<&'a advice::Reminder> {
    g.advice.reminders.iter().find(|r| r.id == id)
}

/// A repository with a hostile setting git would act on (an fsmonitor
/// program): it leaves a marker if git ever runs it.
fn hostile(fx: &Fx) -> PathBuf {
    let marker = fx.base.join("fsmonitor-ran");
    let prog = fx.base.join("fsmonitor.sh");
    crate::testprog::write_program(&prog, &format!("#!/bin/sh\ntouch '{}'\n", marker.display()));
    fx.git(
        &fx.repo,
        &["config", "core.fsmonitor", prog.to_str().unwrap()],
    );
    marker
}

// Owner decision (plan revision): git runs only after trust. An untrusted project gets the
// workspace advice and the line that offers git hints, and no git command runs at all: a git
// that leaves a marker stays unused, and so does a hostile fsmonitor program in the repository.
#[test]
fn untrusted_project_runs_no_git() {
    let Some(fx) = Fx::new_or_skip("untrusted_project_runs_no_git", "") else {
        return;
    };
    write(&fx.code.join("a.ts"), "a");
    fx.commit_all("one");
    let fsmonitor = hostile(&fx);
    write(&fx.code.join("b.ts"), "b");
    fx.forget_git_ran();
    let all = updates(&fx.request(1));
    assert_eq!(all.len(), 1, "one update only: no git stage");
    let g = &all[0].guidance;
    assert_eq!(g.git, GitHints::Off);
    assert!(g.advice.next.is_some());
    assert!(reminder(g, REMINDER_GIT_HINTS_OFF).is_some(), "{g:?}");
    assert!(reminder(g, REMINDER_UNCOMMITTED).is_none(), "{g:?}");
    assert!(!fx.git_ran(), "git ran for an untrusted project");
    assert!(!fsmonitor.exists());
    assert_eq!(g.files, FileSets::default());
    // After trust the same request reads git (the marker proves the check
    // above could see it), and the hostile program still never runs.
    fx.trust();
    let all = updates(&fx.request(2));
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].guidance.git, GitHints::Loading);
    assert_eq!(all[1].guidance.git, GitHints::Read);
    assert!(fx.git_ran());
    assert!(!fsmonitor.exists());
}

// The count a reminder shows is the exact set a recipe passes
// (SetList::to_check): files not reviewed in their current version, plus those that cannot be
// judged; a file reviewed in this content is left out of both.
#[test]
fn trusted_reminders_count_the_file_sets() {
    let Some(fx) = Fx::new_or_skip("trusted_reminders_count_the_file_sets", "") else {
        return;
    };
    let origin = fx.base.join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    fx.git(&origin, &["init", "-q", "--bare"]);
    write(&fx.code.join("base.ts"), "base");
    fx.commit_all("base");
    fx.git(
        &fx.repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    fx.git(&fx.repo, &["push", "-q", "-u", "origin", "main"]);
    fx.git(&fx.repo, &["remote", "set-head", "origin", "main"]);
    fx.git(&fx.repo, &["checkout", "-q", "-b", "feature"]);
    write(&fx.code.join("pushed.ts"), "pushed");
    fx.commit_all("pushed");
    fx.git(&fx.repo, &["push", "-q", "-u", "origin", "feature"]);
    write(&fx.code.join("ahead.ts"), "ahead");
    write(&fx.code.join("ahead-reviewed.ts"), "same");
    fx.commit_all("ahead");
    // Uncommitted: one staged, one unstaged, one new, one new and reviewed.
    write(&fx.code.join("staged.ts"), "s");
    fx.git(&fx.repo, &["add", "staged.ts"]);
    write(&fx.code.join("base.ts"), "base changed");
    write(&fx.code.join("new.ts"), "n");
    write(&fx.code.join("new-reviewed.ts"), "r");
    fx.reviewed("new-reviewed.ts", "r");
    fx.reviewed("ahead-reviewed.ts", "same");
    // Reviewed before its last change: counts as not reviewed.
    fx.reviewed("base.ts", "base");
    fx.trust();
    let g = last(&fx.request(1));
    let names = |s: &SetList| -> Vec<String> {
        s.to_check
            .iter()
            .map(|p| p.to_str().unwrap().to_string())
            .collect()
    };
    let unc = g.files.uncommitted.as_ref().unwrap();
    assert_eq!(names(unc), ["base.ts", "new.ts", "staged.ts"]);
    assert_eq!(unc.files.len(), 4);
    let r = reminder(&g, REMINDER_UNCOMMITTED).unwrap();
    assert_eq!(r.count, Some(unc.to_check.len()));
    assert!(
        r.words.starts_with(
            "4 files changed, not committed (1 staged, 1 unstaged, 2 new): 3 not reviewed"
        ),
        "{}",
        r.words
    );
    let up = g.files.unpushed.as_ref().unwrap();
    assert_eq!(names(up), ["ahead.ts"]);
    let r = reminder(&g, REMINDER_UNPUSHED).unwrap();
    assert_eq!(r.count, Some(1));
    assert!(
        r.words.contains("ahead of your copy of origin/feature"),
        "{}",
        r.words
    );
    let br = g.files.branch.as_ref().unwrap();
    assert_eq!(names(br), ["ahead.ts", "pushed.ts"]);
    let r = reminder(&g, REMINDER_BRANCH).unwrap();
    assert_eq!(r.count, Some(2));
    assert!(r.words.contains("origin/main"), "{}", r.words);
    assert_eq!(names(g.files.staged.as_ref().unwrap()), ["staged.ts"]);
}

// A project in a sub-folder of the repository counts only its own
// files, with paths relative to its folder.
#[test]
fn subfolder_project_counts_only_its_own_files() {
    let Some(fx) = Fx::new_or_skip("subfolder_project_counts_only_its_own_files", "app") else {
        return;
    };
    write(&fx.repo.join("app/in.ts"), "1");
    write(&fx.repo.join("other/out.ts"), "1");
    fx.commit_all("one");
    write(&fx.repo.join("app/in.ts"), "2");
    write(&fx.repo.join("app/lib/new.ts"), "n");
    write(&fx.repo.join("other/out.ts"), "2");
    write(&fx.repo.join("top.ts"), "t");
    fx.trust();
    let g = last(&fx.request(1));
    let unc = g.files.uncommitted.as_ref().unwrap();
    let names: Vec<&str> = unc.to_check.iter().map(|p| p.to_str().unwrap()).collect();
    assert_eq!(names, ["in.ts", "lib/new.ts"]);
    assert_eq!(reminder(&g, REMINDER_UNCOMMITTED).unwrap().count, Some(2));
}

/// setup-state.json with these phases complete.
fn setup_state(fx: &Fx, complete: &[&str]) {
    let phases: serde_json::Map<String, Value> = complete
        .iter()
        .map(|p| {
            (
                p.to_string(),
                json!({"status": "complete", "startedAt": SCANNED}),
            )
        })
        .collect();
    write_json(
        &fx.ws_dir.join("data/app/setup/setup-state.json"),
        &json!({"version": 1, "projectId": "app", "phases": phases}),
    );
}

const THROUGH_COVERAGE: [&str; 6] = [
    "scaffold",
    "install",
    "login",
    "info",
    "baseline-scan",
    "coverage",
];

// Recipes report note 6: a first audit stopped on purpose after the coverage
// phase (--through coverage; cli.mjs 77308 returns before the process checkpoint) reads as
// "setup done, files wait", not as "continue setup" forever.
#[test]
fn through_coverage_stop_gives_files_wait() {
    let Some(fx) = Fx::new_or_skip("through_coverage_stop_gives_files_wait", "") else {
        return;
    };
    setup_state(&fx, &THROUGH_COVERAGE);
    fx.record("src/a.ts", "pending", "a");
    fx.record("src/b.ts", "pending", "b");
    let g = last(&fx.request(1));
    let next = g.advice.next.unwrap();
    assert_eq!(next.id, STEP_PROCESS_WAITING, "{next:?}");
    // The advice alone would loop on setup: this is the glue's rule.
    let mut w = Vec::new();
    let ws = crate::workspace::discover_with_data_root(&fx.ws_dir, None).unwrap();
    let read = crate::workspace::read_setup_state(&ws, "app", &mut w).unwrap();
    assert!(matches!(
        advice::setup_fact(&read, false),
        SetupFact::Stopped { .. }
    ));
    assert_eq!(setup_fact(&read, false), SetupFact::Complete);
    // A setup that stopped earlier still says continue setup.
    setup_state(&fx, &THROUGH_COVERAGE[..5]);
    let g = last(&fx.request(2));
    assert_eq!(g.advice.next.unwrap().id, STEP_CONTINUE_SETUP);
}

// Plan D: the guidance job gathers the open counts of the closing line from
// the file records (never in draw), and the closing line opens the open
// critical and high findings, or all open ones when there are none.
#[test]
fn the_closing_line_carries_the_open_counts_the_job_gathered() {
    let Some(fx) = Fx::new_or_skip(
        "the_closing_line_carries_the_open_counts_the_job_gathered",
        "",
    ) else {
        return;
    };
    let checked = |verdict: &str| {
        json!({"verdict": verdict, "reasoning": "r",
        "revalidatedAt": LATER, "runId": "r2", "model": "m"})
    };
    let put = |findings: Value| {
        write_json(
            &fx.ws_dir.join("data/app/files/src/a.ts.json"),
            &json!({"filePath": "src/a.ts", "projectId": "app", "status": "analyzed",
                "fileHash": "", "lastScannedAt": SCANNED, "candidates": [],
                "findings": findings,
                "analysisHistory": [{"runId": "r1", "investigatedAt": LATER,
                    "agentType": "pi", "model": "m", "phase": "process"}]}),
        )
    };
    put(json!([
        {"severity": "CRITICAL", "title": "a", "revalidation": checked("true-positive")},
        {"severity": "HIGH", "title": "b", "revalidation": checked("fixed")},
        {"severity": "MEDIUM", "title": "c"},
        {"severity": "HIGH_BUG", "title": "d"},
        {"severity": "BUG", "title": "e"},
        {"severity": "BUG", "title": "f"},
    ]));
    let next = last(&fx.request(1)).advice.next.unwrap();
    assert_eq!(
        next.words,
        "Nothing to check now. Open: 1 critical or high, 1 medium, 1 high bug, 2 bug (medium and below are not re-checked)."
    );
    assert_eq!(
        next.answer,
        advice::Answer::Screen(advice::SCREEN_FINDINGS_SERIOUS)
    );
    put(json!([
        {"severity": "CRITICAL", "title": "a", "revalidation": checked("false-positive")},
        {"severity": "MEDIUM", "title": "c"},
    ]));
    let next = last(&fx.request(2)).advice.next.unwrap();
    assert!(
        next.words.contains("Open: 0 critical or high, 1 medium,"),
        "{next:?}"
    );
    assert_eq!(next.answer, advice::Answer::Screen(advice::SCREEN_FINDINGS));
}

/// A live process whose command line names deepsec (as `run_life` checks).
struct FakeDeepsec(std::process::Child);

impl FakeDeepsec {
    /// Starts the child and returns once /proc shows it as that shell
    /// (its command line holds the loop), so a check never sees it in
    /// another state. std's spawn already returns after the exec (the
    /// parent waits on posix_spawn's vfork or on a close-on-exec pipe), so
    /// this wait is a guard, not the cure of a known race.
    fn start() -> FakeDeepsec {
        let child = Command::new("sh")
            // A loop keeps sh itself (with "deepsec" in its command
            // line) alive; a lone command would be exec'd in its place.
            .args(["-c", "while :; do sleep 1; done", "deepsec"])
            .spawn()
            .unwrap();
        let me = FakeDeepsec(child);
        let cmdline = format!("/proc/{}/cmdline", me.0.id());
        if std::path::Path::new("/proc/self").exists() {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let cmd = std::fs::read(&cmdline).unwrap_or_default();
                if cmd.windows(7).any(|w| w == b"while :") {
                    break;
                }
                assert!(
                    std::time::Instant::now() < end,
                    "the fake deepsec never showed its command line: {cmd:?}"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        me
    }
}

impl Drop for FakeDeepsec {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// A run of another copy of the tool or of a plain shell counts as running: a
// run record whose pid is a live deepsec process gives "wait", as does a setup lock held by one.
#[test]
fn a_live_run_or_setup_elsewhere_gives_wait() {
    let Some(fx) = Fx::new_or_skip("a_live_run_or_setup_elsewhere_gives_wait", "") else {
        return;
    };
    fx.record("src/a.ts", "pending", "a");
    let child = FakeDeepsec::start();
    write_json(
        &fx.ws_dir.join("data/app/runs/run.json"),
        &json!({"runId": "20261122100000-run", "projectId": "app", "type": "process",
            "phase": "running", "createdAt": LATER, "pid": child.0.id(), "stats": {}}),
    );
    let g = last(&fx.request(1));
    assert_eq!(g.advice.next.as_ref().unwrap().id, STEP_WAIT_RUNNING);
    std::fs::remove_file(fx.ws_dir.join("data/app/runs/run.json")).unwrap();
    assert_eq!(
        last(&fx.request(2)).advice.next.unwrap().id,
        STEP_PROCESS_WAITING
    );
    // Setup started in a shell: its lock names a live deepsec process.
    setup_state(&fx, &["scaffold"]);
    write_json(
        &fx.ws_dir.join(crate::workspace::SETUP_LOCK_FILE),
        &json!({"pid": child.0.id()}),
    );
    assert_eq!(
        last(&fx.request(3)).advice.next.unwrap().id,
        STEP_WAIT_RUNNING
    );
}

// Real run: deepsec writes "error" into the run record after an interrupt while its
// process still lives, and "done" later. The process is the authority while it lives (wait),
// the record once it is gone (the run ended early; a "running" record with no process was killed).
#[test]
fn a_live_process_outranks_its_error_record_and_a_dead_one_does_not() {
    let Some(fx) = Fx::new_or_skip(
        "a_live_process_outranks_its_error_record_and_a_dead_one_does_not",
        "",
    ) else {
        return;
    };
    fx.record("src/a.ts", "pending", "a");
    let mut child = FakeDeepsec::start();
    let run = |phase: &str, pid: u32| {
        write_json(
            &fx.ws_dir.join("data/app/runs/run.json"),
            &json!({"runId": "20261122100000-run", "projectId": "app", "type": "process",
                "phase": phase, "createdAt": LATER, "pid": pid, "stats": {}}),
        );
    };
    run("error", child.0.id());
    let g = last(&fx.request(1));
    assert_eq!(g.advice.next.as_ref().unwrap().id, STEP_WAIT_RUNNING);
    let pid = child.0.id();
    let _ = child.0.kill();
    let _ = child.0.wait();
    let g = last(&fx.request(2));
    assert_ne!(g.advice.next.as_ref().unwrap().id, STEP_WAIT_RUNNING);
    run("running", pid);
    let g = last(&fx.request(3));
    assert_ne!(g.advice.next.as_ref().unwrap().id, STEP_WAIT_RUNNING);
}

// A run recorded as running on another machine holds the
// advice on "wait" only as long as deepsec would: once the newest file lock
// it holds is an hour old, deepsec lets a new run take its files back
// (isReclaimableLock, STALE_LOCK_MS, cli.mjs 72702-72718) and the advice may
// offer the re-run. Both words say it is recorded on another machine.
#[test]
fn a_run_on_another_machine_holds_the_advice_until_its_locks_are_stale() {
    let Some(fx) = Fx::new_or_skip(
        "a_run_on_another_machine_holds_the_advice_until_its_locks_are_stale",
        "",
    ) else {
        return;
    };
    fx.reviewed("src/a.ts", "a");
    write_json(
        &fx.ws_dir.join("data/app/runs/run.json"),
        &json!({"runId": "20261122100000-run", "projectId": "app", "type": "process",
            "phase": "running", "createdAt": LATER, "pid": 1,
            "hostname": "deepsec-tui-test-other-machine", "stats": {}}),
    );
    let locked = |at: &str| {
        write_json(
            &fx.ws_dir.join("data/app/files/src/b.ts.json"),
            &json!({"filePath": "src/b.ts", "projectId": "app", "status": "processing",
                "lockedByRunId": "20261122100000-run", "lockedAt": at,
                "fileHash": deepsec_content_hash(b"b"), "lastScannedAt": SCANNED,
                "findings": [], "candidates": [], "analysisHistory": []}),
        );
    };
    // A lock taken moments ago (a time not yet passed): still running there.
    locked("2999-01-01T00:00:00.000Z");
    let next = last(&fx.request(1)).advice.next.unwrap();
    assert_eq!(next.id, STEP_WAIT_RUNNING, "{next:?}");
    assert!(
        next.words
            .contains("recorded as running on another machine"),
        "{next:?}"
    );
    // Its newest lock is days old: deepsec lets a new run take the file back
    // (the words are checked in a_run_on_another_machine_is_never_called_stopped).
    locked(LATER);
    let next = last(&fx.request(2)).advice.next.unwrap();
    assert_eq!(next.id, advice::STEP_RERUN_PROCESS, "{next:?}");
    assert!(
        next.words
            .contains("recorded as running on deepsec-tui-test-other-machine"),
        "{next:?}"
    );
    // No lock at all: the record's own age decides.
    std::fs::remove_file(fx.ws_dir.join("data/app/files/src/b.ts.json")).unwrap();
    let next = last(&fx.request(3)).advice.next.unwrap();
    assert_eq!(next.id, advice::STEP_RERUN_PROCESS, "{next:?}");
}

// Trust is bound to the repository (trust.rs): when the repository at the trusted path changed
// identity, hints go off, the line says why, and git does not run.
#[test]
fn identity_change_turns_hints_off() {
    let Some(fx) = Fx::new_or_skip("identity_change_turns_hints_off", "") else {
        return;
    };
    fx.trust();
    std::fs::remove_dir_all(fx.repo.join(".git")).unwrap();
    fx.git(&fx.repo, &["init", "-q"]);
    fx.forget_git_ran();
    let all = updates(&fx.request(1));
    assert_eq!(all.len(), 1);
    let g = &all[0].guidance;
    assert_eq!(g.git, GitHints::Changed);
    let r = reminder(g, REMINDER_GIT_HINTS_OFF).unwrap();
    assert!(
        r.words.contains("changed since you trusted it"),
        "{}",
        r.words
    );
    assert!(!fx.git_ran());
}

// The dialog's yes and the list's off key go through set_trust: on reads git, off stops it.
#[test]
fn set_trust_turns_hints_on_and_off() {
    let Some(fx) = Fx::new_or_skip("set_trust_turns_hints_on_and_off", "") else {
        return;
    };
    set_trust(&fx.config, &fx.code, true).unwrap();
    assert_eq!(last(&fx.request(1)).git, GitHints::Read);
    set_trust(&fx.config, &fx.code, false).unwrap();
    assert_eq!(last(&fx.request(2)).git, GitHints::Off);
}

/// The repository commands the marker git ran so far (not the version
/// probes).
fn repo_commands(fx: &Fx) -> usize {
    std::fs::read_to_string(fx.base.join("git-log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.ends_with("version"))
        .count()
}

// Requirement: hints turned off while git is read stop the
// reading at the next command, and nothing of it is shown.
#[test]
fn trust_withdrawn_during_a_reading_stops_it_and_shows_nothing() {
    let Some(fx) = Fx::new_or_skip(
        "trust_withdrawn_during_a_reading_stops_it_and_shows_nothing",
        "",
    ) else {
        return;
    };
    write(&fx.code.join("a.ts"), "a");
    fx.commit_all("one");
    write(&fx.code.join("b.ts"), "b");
    fx.trust();
    let seen = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let (config, code, base, s2) = (
        fx.config.clone(),
        fx.code.clone(),
        fx.base.clone(),
        seen.clone(),
    );
    crate::gitfacts::tests::set_mid_read(Some(Box::new(move || {
        set_trust(&config, &code, false).unwrap();
        s2.set(
            std::fs::read_to_string(base.join("git-log"))
                .unwrap()
                .lines()
                .filter(|l| !l.ends_with("version"))
                .count(),
        );
    })));
    let all = updates(&fx.request(1));
    crate::gitfacts::tests::set_mid_read(None);
    assert!(seen.get() > 0);
    assert_eq!(
        repo_commands(&fx),
        seen.get(),
        "a command ran after the withdrawal"
    );
    assert_eq!(all.len(), 1, "only the workspace update: {all:?}");
    assert_eq!(all[0].guidance.git, GitHints::Loading);
}

// Requirement: a newer request (another project, hints turned
// off on the screen) and a screen that is gone give the cancel signal of
// the readings asked before.
#[test]
fn a_newer_request_or_a_gone_screen_cancels_the_reading() {
    let tmp = tempfile::tempdir().unwrap();
    let grant = crate::trust::TrustEntry::granted(&crate::trust::resolve(tmp.path()).unwrap());
    let ctx = Ctx::for_tests();
    let mut g = Gather::default();
    let first = g.next(&ctx);
    let c1 = cancel_for(&first, tmp.path(), &grant);
    assert!(!c1.is_cancelled());
    let second = g.next(&ctx);
    assert!(c1.is_cancelled(), "a newer request supersedes the reading");
    let c2 = cancel_for(&second, tmp.path(), &grant);
    g.supersede();
    assert!(c2.is_cancelled(), "hints turned off on the screen");
    let third = g.next(&ctx);
    let c3 = cancel_for(&third, tmp.path(), &grant);
    assert!(!c3.is_cancelled());
    drop(g);
    assert!(c3.is_cancelled(), "the screen that asked is gone");
}

/// mkfifo at p.
fn fifo(p: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
    // SAFETY: mkfifo reads the NUL-terminated path, which outlives the call.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
}

// Requirement: a workspace config replaced by a FIFO refuses
// at once instead of stalling the interface (a request is made on it).
#[test]
fn a_config_that_is_a_fifo_refuses_without_waiting() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    let config = dir.join("deepsec.config.ts");
    fifo(&config);
    let ws = Workspace {
        dir: dir.clone(),
        config_file: Some(config),
        data_root: dir.join("data"),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(list_root(&ws, "app"));
    });
    let got = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("list_root waited on the FIFO");
    assert!(got.unwrap_err().contains("cannot be read"));
}

/// Sets the modification time of a file or folder an hour back.
fn age(p: &Path) {
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::open(p).unwrap().set_modified(old).unwrap();
}

// Requirement: the cheap look sees an edit to a
// clean tracked file, and a new file in a tracked folder, without git
// (the work tree stamp); a file written while the facts were read makes
// the next look gather again.
#[test]
fn the_work_tree_stamp_sees_an_edit_to_a_clean_file_without_git() {
    let Some(fx) = Fx::new_or_skip(
        "the_work_tree_stamp_sees_an_edit_to_a_clean_file_without_git",
        "",
    ) else {
        return;
    };
    write(&fx.code.join("src/a.ts"), "a");
    write(&fx.code.join("b.ts"), "b");
    fx.commit_all("one");
    fx.trust();
    // Written just now: as if during the reading.
    let g = last(&fx.request(1));
    assert_eq!(g.git, GitHints::Read);
    let req = fx.request(1);
    assert!(
        watch::changed(&req, &g),
        "a file written during the reading"
    );
    for p in ["src/a.ts", "b.ts", "src", ""] {
        age(&fx.code.join(p));
    }
    let g = last(&fx.request(2));
    assert!(!watch::changed(&req, &g));
    fx.forget_git_ran();
    // An in-place edit of a clean tracked file (the folder's time stays).
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(fx.code.join("src/a.ts"))
        .unwrap();
    std::io::Write::write_all(&mut f, b"more").unwrap();
    drop(f);
    age(&fx.code.join("src"));
    assert!(watch::changed(&req, &g), "an in-place edit");
    age(&fx.code.join("src/a.ts"));
    let g = last(&fx.request(3));
    assert!(!watch::changed(&req, &g));
    // A new file in a tracked folder.
    fx.forget_git_ran();
    write(&fx.code.join("src/new.ts"), "n");
    assert!(watch::changed(&req, &g), "a new file in a tracked folder");
    assert!(!fx.git_ran(), "the look ran git");
}

fn to_check_names(s: &SetList) -> Vec<String> {
    s.to_check
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

// A path that may not go on a list (a symbolic link, whose
// target deepsec would read, cli.mjs 78883-78885; a name deepsec trims, 78875) is never passed,
// is counted as left out with its reason, and the reminder counts only what a check passes.
#[test]
fn refused_paths_are_left_out_with_their_reason() {
    let Some(fx) = Fx::new_or_skip("refused_paths_are_left_out_with_their_reason", "") else {
        return;
    };
    write(&fx.code.join("a.ts"), "a");
    fx.commit_all("one");
    write(&fx.base.join("outside.ts"), "secret");
    std::os::unix::fs::symlink(fx.base.join("outside.ts"), fx.code.join("link.ts")).unwrap();
    write(&fx.code.join(" top.ts"), "t");
    write(&fx.code.join("new.ts"), "n");
    fx.trust();
    let g = last(&fx.request(1));
    let unc = g.files.uncommitted.as_ref().unwrap();
    assert_eq!(to_check_names(unc), ["new.ts"]);
    let left: Vec<(String, &str)> = unc
        .left_out
        .iter()
        .map(|(p, why)| (p.to_string_lossy().into_owned(), why.as_str()))
        .collect();
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(
        left.iter()
            .any(|(p, w)| p == " top.ts" && w.contains("space")),
        "{left:?}"
    );
    assert!(
        left.iter()
            .any(|(p, w)| p == "link.ts" && w.contains("symbolic link")),
        "{left:?}"
    );
    let r = reminder(&g, REMINDER_UNCOMMITTED).unwrap();
    assert_eq!(r.count, Some(1));
    assert!(r.words.contains("1 not reviewed"), "{}", r.words);
    assert!(r.words.contains("2 left out"), "{}", r.words);
}

// A file scanned again after its review is "unknown", offered to the check
// (deepsec's direct mode reviews every given file again, inForceMode 72809), and its words never
// say "not reviewed".
#[test]
fn scanned_again_files_are_offered_as_unknown() {
    let Some(fx) = Fx::new_or_skip("scanned_again_files_are_offered_as_unknown", "") else {
        return;
    };
    write(&fx.code.join("a.ts"), "a");
    fx.commit_all("one");
    write(&fx.code.join("a.ts"), "a2");
    write_json(
        &fx.ws_dir.join("data/app/files/a.ts.json"),
        &json!({"filePath": "a.ts", "projectId": "app", "status": "analyzed",
            "fileHash": deepsec_content_hash(b"a2"),
            "lastScannedAt": "2026-11-22T10:00:00.000Z", "findings": [], "candidates": [],
            "analysisHistory": [{"runId": "r1", "investigatedAt": LATER,
                "agentType": "pi", "model": "m", "phase": "process"}]}),
    );
    fx.trust();
    let g = last(&fx.request(1));
    let unc = g.files.uncommitted.as_ref().unwrap();
    assert_eq!(to_check_names(unc), ["a.ts"]);
    let r = reminder(&g, REMINDER_UNCOMMITTED).unwrap();
    assert_eq!(r.count, Some(1));
    assert!(r.words.contains("0 not reviewed"), "{}", r.words);
    let next = g.advice.next.unwrap();
    assert!(
        !next.words.contains("1 file not reviewed"),
        "{}",
        next.words
    );
}

// Owner decision: a change check passes at most 50 files, in a stable order; the
// set keeps the full count. Reviewed files drop out of the set, so the next run takes the next 50.
#[test]
fn a_check_passes_at_most_50_and_the_next_run_takes_the_next() {
    let Some(fx) = Fx::new_or_skip(
        "a_check_passes_at_most_50_and_the_next_run_takes_the_next",
        "",
    ) else {
        return;
    };
    write(&fx.code.join("base.ts"), "b");
    fx.commit_all("one");
    let names: Vec<String> = (0..120).map(|i| format!("f{i:03}.ts")).collect();
    for n in &names {
        write(&fx.code.join(n), n);
    }
    fx.trust();
    let g = last(&fx.request(1));
    let unc = g.files.uncommitted.as_ref().unwrap();
    assert_eq!(unc.to_check_total, 120);
    assert_eq!(to_check_names(unc), names[..50]);
    assert_eq!(reminder(&g, REMINDER_UNCOMMITTED).unwrap().count, Some(120));
    for n in &names[..50] {
        fx.reviewed(n, n);
    }
    let g = last(&fx.request(2));
    let unc = g.files.uncommitted.as_ref().unwrap();
    assert_eq!(unc.to_check_total, 70);
    assert_eq!(to_check_names(unc), names[50..100]);
}

// The workspace's own files inside the code folder (its config, lockfile, package
// files) are not code changes: no set lists them.
#[test]
fn workspace_files_inside_the_code_folder_are_not_changes() {
    let Some(fx) = Fx::new_or_skip("workspace_files_inside_the_code_folder_are_not_changes", "")
    else {
        return;
    };
    write(&fx.code.join("a.ts"), "a");
    fx.commit_all("one");
    let inner = fx.code.join(".deepsec");
    write(
        &inner.join("deepsec.config.ts"),
        r#"export default { projects: [{ id: "app", root: ".." }] };"#,
    );
    write(&inner.join("pnpm-lock.yaml"), "lock");
    write(&inner.join("package.json"), "{}");
    write_json(
        &inner.join("data/app/project.json"),
        &json!({"projectId": "app", "rootPath": fx.code.to_str().unwrap()}),
    );
    write(&fx.code.join("b.ts"), "b");
    fx.trust();
    let mut req = fx.request(1);
    req.workspace = Some(crate::workspace::discover_with_data_root(&inner, None).unwrap());
    let g = last(&req);
    let unc = g.files.uncommitted.as_ref().unwrap();
    assert_eq!(to_check_names(unc), ["b.ts"]);
    assert_eq!(unc.files, [PathBuf::from("b.ts")]);
}

// Requirement: the workspace's own files, which sort first, do
// not take the content check's window from a real source file.
#[test]
fn workspace_files_do_not_take_the_check_window() {
    let Some(fx) = Fx::new_or_skip("workspace_files_do_not_take_the_check_window", "") else {
        return;
    };
    write(&fx.code.join("a.ts"), "a");
    fx.commit_all("one");
    let inner = fx.code.join(".deepsec");
    write(
        &inner.join("deepsec.config.ts"),
        r#"export default { projects: [{ id: "app", root: ".." }] };"#,
    );
    write(&inner.join("pnpm-lock.yaml"), "lock");
    write(&inner.join("package.json"), "{}");
    write_json(
        &inner.join("data/app/project.json"),
        &json!({"projectId": "app", "rootPath": fx.code.to_str().unwrap()}),
    );
    write(&fx.code.join("b.ts"), "b");
    fx.trust();
    let mut req = fx.request(1);
    req.workspace = Some(crate::workspace::discover_with_data_root(&inner, None).unwrap());
    set_check_window(Some(1));
    let g = last(&req);
    set_check_window(None);
    let unc = g.files.uncommitted.as_ref().unwrap();
    assert_eq!(to_check_names(unc), ["b.ts"], "{:?}", unc.left_out);
}

// Trust-git report, still open: on a split index the reader still has the counts ahead and
// behind. The lines show them, and say that the files cannot be listed there and why.
#[test]
fn a_split_index_shows_the_counts_and_why_no_files() {
    let Some(fx) = Fx::new_or_skip("a_split_index_shows_the_counts_and_why_no_files", "") else {
        return;
    };
    write(&fx.code.join("a.ts"), "a");
    fx.commit_all("one");
    fx.git(
        &fx.repo,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    fx.git(
        &fx.repo,
        &["config", "remote.origin.url", "/nonexistent-remote"],
    );
    fx.git(
        &fx.repo,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    fx.git(
        &fx.repo,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    fx.git(&fx.repo, &["config", "branch.main.remote", "origin"]);
    fx.git(
        &fx.repo,
        &["config", "branch.main.merge", "refs/heads/main"],
    );
    write(&fx.code.join("b.ts"), "b");
    fx.commit_all("two");
    fx.git(&fx.repo, &["config", "core.splitIndex", "true"]);
    fx.git(&fx.repo, &["update-index", "--split-index"]);
    fx.trust();
    let g = last(&fx.request(1));
    let words: Vec<&str> = g
        .advice
        .reminders
        .iter()
        .map(|r| r.words.as_str())
        .collect();
    let line = words
        .iter()
        .find(|w| w.contains("ahead of your copy of origin/main"))
        .unwrap_or_else(|| panic!("{words:?}"));
    assert!(line.starts_with("1 commit ahead"), "{line}");
    assert!(
        line.contains("cannot list") && line.contains("split"),
        "{line}"
    );
}

// Real run (difference 4): the headline, the breakdown and the list of the uncommitted
// files are one set. Files of the workspace itself (tech.json, revalidation/ under the data
// folder, which the scaffold's .gitignore does not cover) are left out before any count, and the
// line says that they were.
#[test]
fn the_uncommitted_breakdown_counts_the_listed_files_only() {
    let Some(fx) = Fx::new_or_skip("the_uncommitted_breakdown_counts_the_listed_files_only", "")
    else {
        return;
    };
    write(&fx.code.join("db.ts"), "db");
    write(&fx.code.join("format.ts"), "f");
    let inner = fx.code.join(".deepsec");
    write(
        &inner.join("deepsec.config.ts"),
        r#"export default { projects: [{ id: "app", root: ".." }] };"#,
    );
    // The scaffold's own .gitignore (deepsec 2.3.16): it covers files/,
    // runs/, reports/, project.json and setup/ of the data folder, not
    // tech.json or revalidation/.
    write(
        &inner.join(".gitignore"),
        "node_modules/\n.deepsec-setup.lock\ndata/*/files/\ndata/*/runs/\ndata/*/reports/\ndata/*/project.json\ndata/*/setup/\n",
    );
    write(&inner.join("data/app/tech.json"), "{}");
    fx.commit_all("one");
    write_json(
        &inner.join("data/app/project.json"),
        &json!({"projectId": "app", "rootPath": fx.code.to_str().unwrap()}),
    );
    write(&inner.join("data/app/tech.json"), r#"{"changed": true}"#);
    write(
        &inner.join("data/app/revalidation/r1/invocation-000.json"),
        "{}",
    );
    write(&fx.code.join("db.ts"), "db2");
    write(&fx.code.join("format.ts"), "f2");
    write(&fx.code.join("greet.ts"), "g");
    fx.trust();
    let mut req = fx.request(1);
    req.workspace = Some(crate::workspace::discover_with_data_root(&inner, None).unwrap());
    let g = last(&req);
    let unc = g.files.uncommitted.as_ref().unwrap();
    assert_eq!(
        unc.files,
        [
            PathBuf::from("db.ts"),
            PathBuf::from("format.ts"),
            PathBuf::from("greet.ts")
        ]
    );
    let words = &reminder(&g, REMINDER_UNCOMMITTED).unwrap().words;
    assert!(
        words.starts_with(
            "3 files changed, not committed (0 staged, 2 unstaged, 1 new; 2 workspace files left out)"
        ),
        "{words}"
    );
}

// The folder the list is made against is the folder deepsec reads it
// in. A declared project's config root wins over project.json (cli.mjs 74068-74073); when the
// folder the request names is another one, git sets are not computed and a check refuses.
#[test]
fn the_list_root_is_the_folder_deepsec_reads() {
    let Some(fx) = Fx::new_or_skip("the_list_root_is_the_folder_deepsec_reads", "") else {
        return;
    };
    let ws = crate::workspace::discover_with_data_root(&fx.ws_dir, None).unwrap();
    assert_eq!(list_root(&ws, "app").unwrap(), fx.repo);
    // project.json names another folder (inside the repository, so git can
    // list it) with a file of the same name in it.
    let other = fx.repo.join("pkg");
    write(&other.join("a.ts"), "a");
    write(&fx.code.join("a.ts"), "a");
    write_json(
        &fx.ws_dir.join("data/app/project.json"),
        &json!({"projectId": "app", "rootPath": other.to_str().unwrap()}),
    );
    assert_eq!(
        list_root(&ws, "app").unwrap(),
        fx.repo,
        "the declared root wins"
    );
    fx.trust();
    let mut req = fx.request(1);
    req.root = Some(other.clone());
    crate::trust::TrustStore::new(&fx.config)
        .trust(&other)
        .unwrap();
    let g = last(&req);
    assert_eq!(g.files, FileSets::default());
    let err = set_now(&req, crate::deepsec::FileSet::Uncommitted).unwrap_err();
    assert!(err.contains("deepsec reads the files"), "{err}");
    // An undeclared project: project.json's rootPath.
    write(
        &fx.ws_dir.join("deepsec.config.ts"),
        "export default { projects: [] };",
    );
    assert_eq!(list_root(&ws, "app").unwrap(), other);
    // A root that is not plain text: refused with the reason.
    write(
        &fx.ws_dir.join("deepsec.config.ts"),
        "export default { projects: [{ id: \"app\", root: dir }] };",
    );
    assert!(
        list_root(&ws, "app")
            .unwrap_err()
            .contains("not plain text")
    );
}

// The failed-files set comes from the records' own filePath, so each name passes the
// same check as a git set before it may go on a list: a name that leaves the project, a symbolic
// link and a deleted file are never passed.
#[test]
fn failed_files_pass_the_same_eligibility_check() {
    let Some(fx) = Fx::new_or_skip("failed_files_pass_the_same_eligibility_check", "") else {
        return;
    };
    write(&fx.code.join("ok.ts"), "a");
    write(&fx.base.join("outside.ts"), "secret");
    std::os::unix::fs::symlink(fx.base.join("outside.ts"), fx.code.join("link.ts")).unwrap();
    for rel in ["ok.ts", "link.ts", "gone.ts"] {
        fx.record(rel, "error", "a");
    }
    write_json(
        &fx.ws_dir.join("data/app/files/up.ts.json"),
        &json!({"filePath": "../outside.ts", "projectId": "app", "status": "error",
            "fileHash": "", "lastScannedAt": SCANNED, "findings": [], "candidates": [],
            "analysisHistory": []}),
    );
    let ws = crate::workspace::discover_with_data_root(&fx.ws_dir, None).unwrap();
    let summary = crate::workspace::summarize_files(&ws, "app").unwrap();
    let s = failed_from_summary(&ws, "app", &summary).unwrap();
    assert_eq!(to_check_names(&s), ["ok.ts"]);
    assert_eq!(s.deleted, 1, "{s:?}");
    let left: Vec<String> = s
        .left_out
        .iter()
        .map(|(p, _)| p.to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["../outside.ts", "link.ts"], "{s:?}");
}

fn setup_state_json(fx: &Fx, v: Value) {
    write_json(&fx.ws_dir.join("data/app/setup/setup-state.json"), &v);
}

fn phases_with(last: Option<(&str, &str)>) -> Value {
    let mut m: serde_json::Map<String, Value> = THROUGH_COVERAGE
        .iter()
        .map(|p| {
            (
                p.to_string(),
                json!({"status": "complete", "startedAt": SCANNED}),
            )
        })
        .collect();
    if let Some((p, status)) = last {
        m.insert(p.into(), json!({"status": status, "startedAt": SCANNED}));
    }
    Value::Object(m)
}

// A setup that stopped inside its AI review (cost limit:
// failPhase writes status error and lastError code "SetupProtocolError", cli.mjs 76579-76589;
// a kill leaves status running and no lock) has passed its coverage gate. The advice names the
// review of the waiting files (process), never continue-setup, whose --through coverage returns
// before the AI review (77308) and would loop.
#[test]
fn a_setup_stopped_in_its_ai_review_gives_the_waiting_files() {
    let Some(fx) = Fx::new_or_skip(
        "a_setup_stopped_in_its_ai_review_gives_the_waiting_files",
        "",
    ) else {
        return;
    };
    fx.record("src/a.ts", "pending", "a");
    for (status, err) in [
        (
            "error",
            json!({"phase": "process", "code": "SetupProtocolError", "at": LATER}),
        ),
        ("error", Value::Null),
        ("running", Value::Null),
    ] {
        let mut v = json!({"version": 1, "projectId": "app", "phases": phases_with(Some(("process", status)))});
        if !err.is_null() {
            v["lastError"] = err;
        }
        setup_state_json(&fx, v);
        let next = last(&fx.request(1)).advice.next.unwrap();
        assert_eq!(next.id, STEP_PROCESS_WAITING, "{status}: {next:?}");
    }
}

// Paused at the coverage gate (lastError code NO_SCAN_CANDIDATES or
// SCAN_COVERAGE_INSUFFICIENT, cli.mjs 77278-77304): a free step that sends the user to read why;
// and once a full scan or a process run is newer than the stop, the user has moved on and the
// setup rule no longer holds the next step.
#[test]
fn a_paused_coverage_gate_is_free_and_ends_when_the_user_moves_on() {
    let Some(fx) = Fx::new_or_skip(
        "a_paused_coverage_gate_is_free_and_ends_when_the_user_moves_on",
        "",
    ) else {
        return;
    };
    fx.record("src/a.ts", "pending", "a");
    setup_state_json(
        &fx,
        json!({"version": 1, "projectId": "app", "phases": phases_with(None),
            "lastError": {"phase": "coverage", "code": "NO_SCAN_CANDIDATES", "at": LATER}}),
    );
    let next = last(&fx.request(1)).advice.next.unwrap();
    assert_eq!(next.id, advice::STEP_SETUP_PAUSED, "{next:?}");
    assert!(!next.costs_money);
    write_json(
        &fx.ws_dir.join("data/app/runs/scan2.json"),
        &json!({"runId": "20261122100000-scan", "projectId": "app", "type": "scan",
            "phase": "done", "createdAt": "2026-11-22T10:00:00.000Z", "stats": {}}),
    );
    let next = last(&fx.request(2)).advice.next.unwrap();
    assert_eq!(next.id, STEP_PROCESS_WAITING, "{next:?}");
}

// A stopped change check holds the next step only while the
// check that makes its list again would pass files; once they are committed, the files the run
// left wait (their locks are reclaimable, cli.mjs 72703-72717) and a plain review takes them.
#[test]
fn a_stopped_check_ends_when_its_files_are_committed() {
    let Some(fx) = Fx::new_or_skip("a_stopped_check_ends_when_its_files_are_committed", "") else {
        return;
    };
    write(&fx.code.join("a.ts"), "a");
    fx.commit_all("one");
    write_json(
        &fx.ws_dir.join("data/app/runs/check.json"),
        &json!({"runId": "20261121100000-check", "projectId": "app", "type": "process",
            "phase": "error", "createdAt": "2026-11-21T10:00:00.000Z", "stats": {},
            "processorConfig": {"agentType": "pi", "model": "m", "modelConfig": {},
                "invocationMode": "direct", "source": "git-diff:working"}}),
    );
    write_json(
        &fx.ws_dir.join("data/app/files/a.ts.json"),
        &json!({"filePath": "a.ts", "projectId": "app", "status": "processing",
            "lockedByRunId": "20261121100000-check", "lockedAt": LATER,
            "fileHash": deepsec_content_hash(b"a"), "lastScannedAt": SCANNED,
            "findings": [], "candidates": [], "analysisHistory": []}),
    );
    fx.trust();
    let next = last(&fx.request(1)).advice.next.unwrap();
    assert_eq!(next.id, STEP_PROCESS_WAITING, "{next:?}");
    // Uncommitted work again: the check can make its list, so it holds.
    write(&fx.code.join("b.ts"), "b");
    let next = last(&fx.request(2)).advice.next.unwrap();
    assert_eq!(next.id, advice::STEP_RERUN_DIRECT, "{next:?}");
}

// A setup killed during its own scan (SIGKILL, SIGTERM, a closed
// terminal) leaves the phase running and no lastError; the scan it started already wrote a
// full-scan run record a moment after the phase's updatedAt (startPhase 76560-76569, scan
// 66626-66633), still "running". That record is setup's own, not the user moving on: the advice
// stays "continue setup", as the guide promises. A done scan the state names as its own does not
// count either; a done scan the user ran later does.
#[test]
fn a_setup_killed_in_its_own_scan_still_says_continue_setup() {
    let Some(fx) = Fx::new_or_skip(
        "a_setup_killed_in_its_own_scan_still_says_continue_setup",
        "",
    ) else {
        return;
    };
    fx.record("src/a.ts", "pending", "a");
    let mut phases = serde_json::Map::new();
    for p in ["scaffold", "install", "login", "info"] {
        phases.insert(
            p.into(),
            json!({"status": "complete", "startedAt": SCANNED}),
        );
    }
    phases.insert(
        "baseline-scan".into(),
        json!({"status": "running", "startedAt": "2026-11-22T10:00:00.000Z"}),
    );
    setup_state_json(
        &fx,
        json!({"version": 1, "projectId": "app", "phases": phases.clone(),
            "currentPhase": "baseline-scan", "updatedAt": "2026-11-22T10:00:00.000Z"}),
    );
    // The setup's own baseline scan, killed with it (phase running, process gone).
    write_json(
        &fx.ws_dir.join("data/app/runs/bscan.json"),
        &json!({"runId": "20261122100001-bscn", "projectId": "app", "type": "scan",
            "phase": "running", "createdAt": "2026-11-22T10:00:01.000Z", "pid": 99999999u64,
            "stats": {}}),
    );
    let next = last(&fx.request(1)).advice.next.unwrap();
    assert_eq!(next.id, STEP_CONTINUE_SETUP, "{next:?}");
    // Killed in the final scan: the done baseline scan is named by the state as its own.
    phases.insert(
        "baseline-scan".into(),
        json!({"status": "complete", "startedAt": SCANNED}),
    );
    phases.insert(
        "final-scan".into(),
        json!({"status": "running", "startedAt": "2026-11-22T09:00:00.000Z"}),
    );
    setup_state_json(
        &fx,
        json!({"version": 1, "projectId": "app", "phases": phases,
            "currentPhase": "final-scan", "updatedAt": "2026-11-22T09:00:00.000Z",
            "baselineScanRunId": "20261122100001-bscn"}),
    );
    write_json(
        &fx.ws_dir.join("data/app/runs/bscan.json"),
        &json!({"runId": "20261122100001-bscn", "projectId": "app", "type": "scan",
            "phase": "done", "createdAt": "2026-11-22T10:00:01.000Z", "stats": {}}),
    );
    let next = last(&fx.request(2)).advice.next.unwrap();
    assert_eq!(next.id, STEP_CONTINUE_SETUP, "{next:?}");
    // A finished full scan the user ran after the stop: the user moved on.
    write_json(
        &fx.ws_dir.join("data/app/runs/uscan.json"),
        &json!({"runId": "20261123100000-uscn", "projectId": "app", "type": "scan",
            "phase": "done", "createdAt": "2026-11-23T10:00:00.000Z", "stats": {}}),
    );
    let next = last(&fx.request(3)).advice.next.unwrap();
    assert_eq!(next.id, STEP_PROCESS_WAITING, "{next:?}");
}

// deepsec stamps a process run's files once, when it takes them
// (lockedAt, cli.mjs 72801-72827), and revalidate and triage take no file at all (73058-73150).
// So an hour-old stamp says when the run took its files, not that it went quiet or stopped. After
// the hour (owner decision) the re-run of a process run may be offered, with words that say what
// is known: where it is recorded as running, that deepsec-tui cannot see that machine, and to
// check it first. A re-check or triage on another machine, which deepsec never takes back, gets a
// free cannot-tell step instead of a paid re-run.
#[test]
fn a_run_on_another_machine_is_never_called_stopped() {
    let Some(fx) = Fx::new_or_skip("a_run_on_another_machine_is_never_called_stopped", "") else {
        return;
    };
    fx.reviewed("src/a.ts", "a");
    let host = "deepsec-tui-test-other-machine";
    for kind in ["revalidate", "triage"] {
        let agent = if kind == "triage" { "triage" } else { "pi" };
        write_json(
            &fx.ws_dir.join("data/app/runs/reval.json"),
            &json!({"runId": "20261122100000-rval", "projectId": "app", "type": "revalidate",
                "phase": "running", "createdAt": LATER, "pid": 1, "hostname": host, "stats": {},
                "processorConfig": {"agentType": agent, "model": "m", "modelConfig": {}}}),
        );
        let next = last(&fx.request(1)).advice.next.unwrap();
        assert_eq!(next.id, advice::STEP_CANNOT_TELL, "{kind}: {next:?}");
        assert!(!next.costs_money, "{kind}: {next:?}");
        assert!(next.words.contains(host), "{kind}: {next:?}");
        assert!(!next.words.contains("stopped"), "{kind}: {next:?}");
    }
    std::fs::remove_file(fx.ws_dir.join("data/app/runs/reval.json")).unwrap();
    write_json(
        &fx.ws_dir.join("data/app/runs/run.json"),
        &json!({"runId": "20261122100000-run", "projectId": "app", "type": "process",
            "phase": "running", "createdAt": LATER, "pid": 1, "hostname": host, "stats": {}}),
    );
    write_json(
        &fx.ws_dir.join("data/app/files/src/b.ts.json"),
        &json!({"filePath": "src/b.ts", "projectId": "app", "status": "processing",
            "lockedByRunId": "20261122100000-run", "lockedAt": LATER,
            "fileHash": deepsec_content_hash(b"b"), "lastScannedAt": SCANNED,
            "findings": [], "candidates": [], "analysisHistory": []}),
    );
    let next = last(&fx.request(2)).advice.next.unwrap();
    assert_eq!(next.id, advice::STEP_RERUN_PROCESS, "{next:?}");
    for word in ["stopped", "quiet", "has taken no file"] {
        assert!(!next.words.contains(word), "{word}: {next:?}");
    }
    assert!(next.words.contains(host), "{next:?}");
    assert!(next.words.contains("cannot see"), "{next:?}");
    assert!(next.words.contains("check that machine first"), "{next:?}");
}

// The failed-files check lists and launches against one folder. A
// request (the launch's) that names another folder than the one deepsec reads the project in is
// refused, also when that folder holds files of the same names; the folder deepsec reads gives the
// list.
#[test]
fn the_failed_files_list_is_made_against_the_launch_folder_or_refused() {
    let Some(fx) = Fx::new_or_skip(
        "the_failed_files_list_is_made_against_the_launch_folder_or_refused",
        "",
    ) else {
        return;
    };
    write(&fx.code.join("ok.ts"), "a");
    fx.record("ok.ts", "error", "a");
    let other = fx.base.join("other");
    write(&other.join("ok.ts"), "a");
    let mut req = fx.request(1);
    req.root = Some(other.clone());
    let err = set_now(&req, crate::deepsec::FileSet::Failed).unwrap_err();
    assert!(err.contains("deepsec reads the files"), "{err}");
    req.root = Some(fx.code.clone());
    let s = set_now(&req, crate::deepsec::FileSet::Failed).unwrap();
    assert_eq!(to_check_names(&s), ["ok.ts"]);
}

/// The numbers after the colon of a reminder line, summed: each part of
/// its breakdown starts with its count ("2 not reviewed ..., 1 left out
/// (...), ...").
fn breakdown_sum(words: &str) -> usize {
    let (_, tail) = words.split_once(": ").expect("a breakdown");
    tail.split(", ")
        .filter_map(|part| part.split(' ').next()?.parse::<usize>().ok())
        .sum()
}

// D5 (final gate): every file the headline counts is accounted for on the
// same line: to check (not reviewed), left out, reviewed already, and
// skipped by deepsec's own ignore rules (a changed README.md). The parts
// add up to the headline.
#[test]
fn the_headline_breakdown_adds_up() {
    let Some(fx) = Fx::new_or_skip("the_headline_breakdown_adds_up", "") else {
        return;
    };
    write(&fx.code.join("a.ts"), "a");
    write(&fx.code.join("README.md"), "read me");
    fx.commit_all("one");
    write(&fx.code.join("a.ts"), "a2");
    write(&fx.code.join("README.md"), "read me again");
    write(&fx.base.join("outside.ts"), "secret");
    std::os::unix::fs::symlink(fx.base.join("outside.ts"), fx.code.join("link.ts")).unwrap();
    write(&fx.code.join("new.ts"), "n");
    write(&fx.code.join("done.ts"), "d");
    fx.reviewed("done.ts", "d");
    fx.trust();
    let g = last(&fx.request(1));
    let words = &reminder(&g, REMINDER_UNCOMMITTED).unwrap().words;
    assert!(
        words.starts_with("5 files changed, not committed (0 staged, 2 unstaged, 3 new): "),
        "{words}"
    );
    assert!(words.contains("2 not reviewed"), "{words}");
    assert!(words.contains("1 left out"), "{words}");
    assert!(words.contains("1 reviewed already"), "{words}");
    assert!(
        words.contains("1 skipped by deepsec's ignore rules"),
        "{words}"
    );
    assert_eq!(breakdown_sum(words), 5, "{words}");
}

/// How many times the marker git was asked for its version.
fn version_probes(fx: &Fx) -> usize {
    std::fs::read_to_string(fx.base.join("git-log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.ends_with("version"))
        .count()
}

// Final check item 2: the git version is asked once per session, also when
// git is older than the minimum; an older git then runs no other command,
// and each reading says why git hints cannot work.
#[test]
fn the_git_version_is_asked_once_per_session() {
    let Some(fx) = Fx::new_or_skip("the_git_version_is_asked_once_per_session", "") else {
        return;
    };
    write(&fx.code.join("a.ts"), "a");
    fx.commit_all("one");
    fx.trust();
    for g in 1..=3 {
        assert_eq!(last(&fx.request(g)).git, GitHints::Read);
    }
    // A new enough git: "version" and "--no-lazy-fetch version", once.
    assert_eq!(version_probes(&fx), 2);

    let Some(old) = Fx::new_or_skip("the_git_version_is_asked_once_per_session", "") else {
        return;
    };
    crate::testprog::write_program(
        &old.bin.join("git"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\necho 'git version 2.30.0'\n",
            old.base.join("git-log").display()
        ),
    );
    old.trust();
    for g in 1..=3 {
        let got = format!("{:?}", last(&old.request(g)));
        assert!(got.contains("git 2.45 or newer"), "{got}");
    }
    let log = std::fs::read_to_string(old.base.join("git-log")).unwrap();
    assert_eq!(
        log.lines().count(),
        1,
        "the old git ran more than once: {log}"
    );
    assert!(log.ends_with(" version\n"), "{log}");
}
