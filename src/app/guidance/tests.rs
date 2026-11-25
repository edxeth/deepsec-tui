//! Tests of the guidance glue with synthetic workspaces and disposable git
//! repositories (no network; config folders in temp folders).

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use super::*;
use crate::advice::{
    REMINDER_BRANCH, REMINDER_GIT_HINTS_OFF, REMINDER_UNCOMMITTED, REMINDER_UNPUSHED,
    STEP_CONTINUE_SETUP, STEP_PROCESS_WAITING, STEP_WAIT_RUNNING,
};
use crate::workspace::deepsec_content_hash;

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
        write(
            &ws_dir.join("deepsec.config.ts"),
            r#"export default { projects: [{ id: "app", root: "../repo" }] };"#,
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
        write(
            &bin.join("git"),
            &format!(
                "#!/bin/sh\ntouch '{}'\nexec '{}' \"$@\"\n",
                marker.display(),
                real_git().display()
            ),
        );
        std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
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
    write(&prog, &format!("#!/bin/sh\ntouch '{}'\n", marker.display()));
    std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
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
    let fx = Fx::new("");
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

// Revision point 1 and 3: the count a reminder shows is the exact set a recipe passes
// (SetList::to_check): files not reviewed in their current version, plus those that cannot be
// judged; a file reviewed in this content is left out of both.
#[test]
fn trusted_reminders_count_the_file_sets() {
    let fx = Fx::new("");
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

// Revision point 3 (GLM F7): a project in a sub-folder of the repository counts only its own
// files, with paths relative to its folder.
#[test]
fn subfolder_project_counts_only_its_own_files() {
    let fx = Fx::new("app");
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

// Brief rule 5 (recipes report note 6): a first audit stopped on purpose after the coverage
// phase (--through coverage; cli.mjs 77308 returns before the process checkpoint) reads as
// "setup done, files wait", not as "continue setup" forever.
#[test]
fn through_coverage_stop_gives_files_wait() {
    let fx = Fx::new("");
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

// Brief rule 5: a run of another copy of the tool or of a plain shell counts as running: a
// run record whose pid is a live deepsec process gives "wait", as does a setup lock held by one.
#[test]
fn a_live_run_or_setup_elsewhere_gives_wait() {
    let fx = Fx::new("");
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

// Trust is bound to the repository (trust.rs): when the repository at the trusted path changed
// identity, hints go off, the line says why, and git does not run.
#[test]
fn identity_change_turns_hints_off() {
    let fx = Fx::new("");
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
    let fx = Fx::new("");
    set_trust(&fx.config, &fx.code, true).unwrap();
    assert_eq!(last(&fx.request(1)).git, GitHints::Read);
    set_trust(&fx.config, &fx.code, false).unwrap();
    assert_eq!(last(&fx.request(2)).git, GitHints::Off);
}
