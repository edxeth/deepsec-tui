//! Whole-app render tests (DESIGN.md §4 Clip rule, §6 Clean text): one
//! synthetic world (workspace, findings, runs, Pi config, presets) whose
//! outside strings are either very long or poisoned with an escape
//! sequence, a C1 control and a bidi override; every screen and state of
//! the app is reached with keys and drawn.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;

use super::App;
use super::ctx::{Ctx, PiState};
use super::screens::error::ErrorScreen;
use super::screens::home::HomeScreen;
use crate::config::{self, Baseline};
use crate::workspace;

/// How outside strings of the world are written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Deco {
    /// Long ids, paths, names and messages.
    Long,
    /// Every outside string holds ESC [31m, a C1 control (U+009B) and a
    /// bidi override (U+202E).
    Poison,
    /// Every outside string holds accented letters, wide CJK characters
    /// and a combining mark.
    Unicode,
}

const UNICODE: &str = "-na\u{EF}ve-\u{65E5}\u{672C}-e\u{301}";

const POISON: &str = "\u{1b}[31m\u{9b}\u{202e}";

impl Deco {
    /// An outside string: s made long, or s with the poison inside it.
    fn s(self, s: &str) -> String {
        match self {
            Deco::Long => {
                format!("{s}-and-a-long-tail-that-keeps-going-well-past-any-column-width")
            }
            Deco::Poison => format!("{s}{POISON}x"),
            Deco::Unicode => format!("{s}{UNICODE}"),
        }
    }

    /// A path segment (file and folder names).
    fn seg(self, s: &str) -> String {
        match self {
            Deco::Long => format!("{s}-with-a-rather-long-folder-name"),
            Deco::Poison => format!("{s}{POISON}"),
            Deco::Unicode => format!("{s}{UNICODE}"),
        }
    }

    /// A project id: deepsec ids are [A-Za-z0-9._-], so only long.
    fn id(self, s: &str) -> String {
        match self {
            Deco::Long => format!("{s}-payments-gateway-and-checkout-service-0123456789"),
            Deco::Poison | Deco::Unicode => s.to_string(),
        }
    }
}

/// Outside text in a note: poisoned and non-ASCII, whatever the world.
fn world_text() -> String {
    format!("bad value {POISON} in na\u{EF}ve-\u{65E5}\u{672C}")
}

struct World {
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    agent: PathBuf,
    presets: PathBuf,
    program: PathBuf,
    project: String,
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn world(d: Deco) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    // The workspace folder name is outside text too (header, Home).
    let repo = root.join(d.seg("checkout")).join(d.seg("repo"));
    let agent = root.join("agent");
    let presets = root.join("presets");
    std::fs::create_dir_all(&presets).unwrap();
    // Pi: providers, model ids and names from models.json.
    let model = |id: &str, name: &str, reasoning: bool| json!({"id": d.s(id), "name": d.s(name), "reasoning": reasoning});
    let models = json!({"providers": {
        d.s("northwind"): {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [
            model("nw-sage-3", "Northwind Sage", true),
            model("nw-lite", "Northwind Lite", false)]},
        "beta": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [
            model("b1", "Beta One", true)]},
        // A Vercel AI Gateway copy of the default model: deepsec would send a run of it
        // through the gateway unless --ai-provider pins northwind (the Review's route).
        "vercel-ai-gateway": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [
            {"id": format!("{}/{}", d.s("northwind"), d.s("nw-sage-3")), "reasoning": true}]}
    }});
    write(&agent.join("models.json"), &models.to_string());
    let default_model = format!("{}/{}", d.s("northwind"), d.s("nw-sage-3"));
    write(
        &agent.join("settings.json"),
        &json!({"defaultModel": default_model, "defaultThinkingLevel": "high"}).to_string(),
    );
    // The workspace: the current project with records, a second one empty.
    let project = d.id("web-store");
    let empty = d.id("docs");
    let data = repo.join(".deepsec/data");
    // Code folders that exist: the current project's is a git repository
    // with changes deepsec has not reviewed (for the git hints states).
    let code_of = |id: &str| root.join(d.seg("code")).join(d.seg(id));
    // The declared roots are the code folders, as deepsec reads them
    // (resolveProjectIdForDirect, cli.mjs 74068-74073): relative to the
    // config's folder; the decorations hold no quote or backslash.
    let declared = |id: &str| format!("\"../../../{}/{}\"", d.seg("code"), d.seg(id));
    write(
        &repo.join(".deepsec/deepsec.config.ts"),
        &format!(
            "export default {{ projects: [{{ id: \"{project}\", root: {} }}, {{ id: \"{empty}\", root: {} }}] }};",
            declared(&project),
            declared(&empty)
        ),
    );
    for id in [&project, &empty] {
        std::fs::create_dir_all(code_of(id)).unwrap();
        write(
            &data.join(id).join("project.json"),
            &json!({"projectId": id, "rootPath": code_of(id).to_str().unwrap()}).to_string(),
        );
    }
    code_repo(d, &root, &code_of(&project));
    let files = data.join(&project).join("files");
    let run = d.s("20261124131502-a1b2c3d4e5f60718");
    let checked = d.s("20261125090000-bbbbbbbbbbbbbbbb");
    let rows = [
        ("CRITICAL", Some("true-positive")),
        ("HIGH", None),
        ("MEDIUM", Some("uncertain")),
        ("HIGH_BUG", None),
        ("BUG", Some("fixed")),
        ("LOW", Some("false-positive")),
        (&*d.s("WEIRD"), Some(&*d.s("odd-verdict"))),
    ];
    for (i, (sev, verdict)) in rows.iter().enumerate() {
        let path = format!("src/{}/{}/file{i}.ts", d.seg("services"), d.seg("checkout"));
        let mut f = json!({
            "severity": sev, "vulnSlug": d.s("sql-injection"),
            "title": d.s(&format!("Order search builds SQL from request parameters {i}")),
            "description": d.s("The handler joins user input into a query string."),
            "recommendation": d.s("Use bound parameters."),
            "lineNumbers": [41, 58], "confidence": d.s("high"),
            "producedByRunId": run,
        });
        if let Some(v) = verdict {
            f["revalidation"] = json!({"verdict": v, "reasoning": d.s("The input reaches the query."),
                "runId": checked, "model": default_model});
        }
        let rec = json!({
            "filePath": path, "projectId": project, "candidates": [{"vulnSlug": d.s("xss")}],
            "lastScannedAt": "2026-11-24T10:00:00.000Z", "lastScannedRunId": d.s("scan-run"),
            "findings": [f], "status": "analyzed",
            "analysisHistory": [{"runId": run, "investigatedAt": "2026-11-24T13:20:00.000Z",
                "model": default_model, "costUsd": 0.5, "phase": "process"}],
            "gitInfo": {"recentCommitters": [{"name": d.s("Ada Example"), "email": "ada@example.invalid"}],
                "ownership": {"contributors": [{"name": d.s("Bo Example")}],
                    "escalationTeams": [{"slug": d.s("payments-team")}]}},
        });
        write(&files.join(format!("{path}.json")), &rec.to_string());
    }
    // A file whose batch failed, and a record that cannot be read.
    let err_path = format!("src/{}/{}/broken.ts", d.seg("jobs"), d.seg("queue"));
    write(
        &files.join(format!("{err_path}.json")),
        &json!({"filePath": err_path, "projectId": project, "status": "error", "findings": [],
            "candidates": [{"vulnSlug": "rce"}], "lastScannedAt": "2026-11-24T10:00:00.000Z",
            "analysisHistory": [{"runId": run, "phase": "process"}]})
        .to_string(),
    );
    write(
        &files.join(format!("src/{}.ts.json", d.seg("garbled"))),
        "{ not json",
    );
    // Runs: a killed process run (dead pid), a done one, a scan, a
    // failed revalidate, one running on another host.
    let runs = data.join(&project).join("runs");
    let proc_cfg = json!({"agentType": "pi", "model": default_model,
        "modelConfig": {"model": default_model, "thinkingLevel": "high"}});
    let records = [
        (
            run.clone(),
            "process",
            "running",
            "2026-11-24T13:15:02Z",
            Some(json!(999_999)),
        ),
        (
            d.s("20261124160200-done"),
            "process",
            "done",
            "2026-11-24T16:02:00Z",
            None,
        ),
        (
            d.s("20261123101100-scan"),
            "scan",
            "done",
            "2026-11-23T10:11:00Z",
            None,
        ),
        (
            d.s("20261122101100-reval"),
            "revalidate",
            "error",
            "2026-11-22T10:11:00Z",
            None,
        ),
        (
            d.s("20261121101100-remote"),
            "process",
            "running",
            "2026-11-21T10:11:00Z",
            Some(json!(4242)),
        ),
    ];
    for (i, (id, kind, phase, created, pid)) in records.into_iter().enumerate() {
        let mut v = json!({"runId": id, "projectId": project, "rootPath": "/x", "createdAt": created,
            "type": kind, "phase": phase,
            "stats": {"filesProcessed": 12345, "findingsCount": 67, "totalCostUsd": 1234.5}});
        if let Some(p) = pid {
            v["pid"] = p;
        }
        if i == 4 {
            v["hostname"] = json!(d.s("build-host"));
        }
        if kind != "scan" {
            v["processorConfig"] = proc_cfg.clone();
        }
        write(&runs.join(format!("run{i}.json")), &v.to_string());
    }
    // A fake deepsec that exits at once.
    let program = root.join("bin/deepsec");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    crate::testprog::write_program(&program, "#!/bin/sh\nexit 0\n");
    let w = World {
        _tmp: tmp,
        repo,
        agent,
        presets,
        program,
        project,
    };
    // Presets: last used and named ones for process, one of them stale.
    let ctx = w.ctx();
    let mut draft = super::draft::Draft::new(crate::deepsec::CommandId::Process);
    draft.values.insert("filter".into(), d.s("src/api/"));
    draft.values.insert("limit".into(), "40".into());
    super::screens::presets::record_last_used(&w.presets, &draft, &ctx, 1_764_000_000).unwrap();
    let mut store = crate::presets::PresetStore::load(&w.presets).unwrap();
    let settings = |model: &str| crate::presets::Settings {
        command: "process".into(),
        model: Some(crate::presets::ModelRef {
            provider: d.s("northwind"),
            id: d.s(model),
        }),
        thinking: Some("high".into()),
        values: [
            ("filter".to_string(), d.s("src/api/")),
            ("only-slugs".to_string(), d.s("xss")),
            (d.s("gone-field"), "1".to_string()),
        ]
        .into_iter()
        .collect(),
    };
    for (name, model) in [("nightly", "nw-sage-3"), ("stale", "nw-gone")] {
        store
            .save_named(
                &d.s(name),
                settings(model),
                crate::presets::Overwrite::No,
                1_764_000_000,
            )
            .unwrap();
    }
    w
}

impl World {
    /// The selection marker of the default theme.
    fn sel(&self) -> &'static str {
        Ctx::for_tests().theme.g.sel
    }

    fn ctx(&self) -> Ctx {
        let mut ctx = Ctx::for_tests();
        ctx.start_dir = self.repo.clone();
        ctx.agent_dir = self.agent.clone();
        ctx.pi = PiState::from_load(&self.agent, config::load(&self.agent, &Baseline::None));
        ctx.workspace = workspace::discover_with_data_root(&self.repo, None).ok();
        ctx.project = Some(self.project.clone());
        ctx.program = self.program.clone().into_os_string();
        ctx.presets_dir = Some(self.presets.clone());
        ctx
    }
}

/// The code folder as a repository with an upstream and origin/HEAD: one
/// commit pushed on a feature branch, one ahead of it, and staged,
/// unstaged and new files, all with the world's file names.
fn code_repo(d: Deco, root: &Path, code: &Path) {
    let origin = root.join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare"]);
    git(code, &["init", "-q", "-b", "main"]);
    let file = |name: &str| format!("src/{}/{}.ts", d.seg("services"), d.seg(name));
    write(&code.join(file("base")), "base");
    git(code, &["add", "-A"]);
    git(code, &["commit", "-q", "-m", "base"]);
    git(code, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(code, &["push", "-q", "-u", "origin", "main"]);
    git(code, &["remote", "set-head", "origin", "main"]);
    git(code, &["checkout", "-q", "-b", "feature"]);
    write(&code.join(file("pushed")), "pushed");
    git(code, &["add", "-A"]);
    git(code, &["commit", "-q", "-m", "pushed"]);
    git(code, &["push", "-q", "-u", "origin", "feature"]);
    write(&code.join(file("ahead")), "ahead");
    git(code, &["add", "-A"]);
    git(code, &["commit", "-q", "-m", "ahead"]);
    write(&code.join(file("staged")), "staged");
    git(code, &["add", "-A"]);
    write(&code.join(file("base")), "base changed");
    write(&code.join(file("new")), "new");
    // A linked worktree outside the code folder (the recipe Send findings
    // to a worktree offers it; the code folder's own checkout it does not).
    let wt = root.join(d.seg("worktrees")).join(d.seg("fix"));
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    git(
        code,
        &["worktree", "add", "-q", "-b", "fix", wt.to_str().unwrap()],
    );
}

/// Git hints on for the current project (its code folder trusted in a
/// config folder of its own, so other states stay untrusted), then Home
/// gathers again (a screen above it left).
fn trusted(a: &mut App) {
    let dir = a
        .ctx
        .presets_dir
        .clone()
        .unwrap()
        .with_file_name("trusted-config");
    let root = a.ctx.project_summary().unwrap().root_path.clone().unwrap();
    crate::trust::TrustStore::new(&dir).trust(&root).unwrap();
    a.ctx.presets_dir = Some(dir);
    a.ctx.path_env = std::env::var_os("PATH");
    ch(a, 'p');
    key(a, KeyCode::Esc);
}

/// Run git in a folder of the synthetic world; it must succeed.
fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn key(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    app.wait_jobs();
}

fn ch(app: &mut App, c: char) {
    key(app, KeyCode::Char(c));
}

fn typ(app: &mut App, s: &str) {
    for c in s.chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    app.wait_jobs();
}

/// Home > recipes > Send findings to a worktree.
fn open_worktrees(app: &mut App) {
    ch(app, 'g');
    key(app, KeyCode::Enter);
    ch(app, '/');
    typ(app, "worktree");
    key(app, KeyCode::Enter);
    key(app, KeyCode::Enter);
}

/// Home > guide.
fn open_guide(app: &mut App) {
    ch(app, 'g');
    key(app, KeyCode::Down);
    key(app, KeyCode::Enter);
}

/// Move the Home cursor to a command row (0: init).
fn home_to(app: &mut App, row: usize) {
    // 0 is init, the first row after 'Start here' (recipes, guide).
    ch(app, 'g');
    for _ in 0..row + 2 {
        key(app, KeyCode::Down);
    }
}

/// Home > process > model > thinking > settings.
fn process_form(app: &mut App) {
    for _ in 0..3 {
        key(app, KeyCode::Enter);
    }
}

/// Move the form cursor to the row whose help (?) names this flag.
fn goto_flag(app: &mut App, flag: &str) {
    for _ in 0..40 {
        ch(app, '?');
        let s = screen(app, 120, 36);
        key(app, KeyCode::Esc);
        if s.contains(&format!("Flag      {flag} ")) {
            return;
        }
        key(app, KeyCode::Down);
    }
    panic!("no row for {flag}");
}

fn screen(app: &mut App, w: u16, h: u16) -> String {
    let keep = app.ctx.size;
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    app.ctx.size = keep;
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

type Step = fn(&mut App);

/// Every screen and state of the app, reached with keys from Home.
fn states() -> Vec<(&'static str, Step)> {
    vec![
        ("home", |_| {}),
        ("home-init", |a| home_to(a, 0)),
        ("home-past-runs", |a| home_to(a, 9)),
        ("help-home", |a| ch(a, '?')),
        // Git hints: the offer's dialog, then hints on with the block full
        // (next step, three reminders, the code folder), the full list
        // with the files of each reminder, and the two stubs.
        ("trust-dialog", |a| ch(a, 't')),
        ("trust-dialog-yes", |a| {
            ch(a, 't');
            key(a, KeyCode::Right);
        }),
        ("home-git-full", trusted),
        ("hints-git-full", |a| {
            trusted(a);
            ch(a, 'm');
        }),
        ("hints-git-full-end", |a| {
            trusted(a);
            ch(a, 'm');
            ch(a, 'G');
        }),
        ("hints-untrusted", |a| ch(a, 'm')),
        // The worktrees of the recipe Send findings to a worktree, and its
        // Review for the one offered.
        ("worktrees-list", |a| {
            trusted(a);
            open_worktrees(a);
        }),
        ("review-worktree", |a| {
            trusted(a);
            open_worktrees(a);
            key(a, KeyCode::Enter);
            ch(a, 'r');
        }),
        // The stubs have nothing to select yet ("empty" for the focus check).
        ("recipes-stub-empty", |a| {
            ch(a, 'g');
            key(a, KeyCode::Enter);
        }),
        // The guide: its top, scrolled to the cheat sheet (a table), a search with matches and
        // one with none (the typed text poisoned), and the contents list (beside the text at
        // 120 columns, in its place below).
        ("guide-top", open_guide),
        ("guide-scrolled", |a| {
            open_guide(a);
            ch(a, '/');
            typ(a, "Situation");
            key(a, KeyCode::Enter);
            key(a, KeyCode::Esc);
        }),
        ("guide-end", |a| {
            open_guide(a);
            ch(a, 'G');
        }),
        ("guide-search", |a| {
            open_guide(a);
            ch(a, '/');
            typ(a, "recipe");
            key(a, KeyCode::Enter);
            ch(a, 'n');
        }),
        ("guide-search-no-match", |a| {
            open_guide(a);
            ch(a, '/');
            typ(a, &format!("zz{POISON}日"));
        }),
        ("guide-contents", |a| {
            open_guide(a);
            key(a, KeyCode::Tab);
            ch(a, 'G');
        }),
        ("projects", |a| ch(a, 'p')),
        ("projects-no-match", |a| {
            ch(a, 'p');
            ch(a, '/');
            typ(a, "zzz-no-such-project-with-a-long-name");
        }),
        ("models", |a| key(a, KeyCode::Enter)),
        ("models-filter", |a| {
            key(a, KeyCode::Enter);
            ch(a, '/');
            typ(a, "sage");
        }),
        ("models-no-match", |a| {
            key(a, KeyCode::Enter);
            ch(a, '/');
            typ(a, "zzzz-no-such-model-with-a-long-name");
        }),
        ("thinking", |a| {
            key(a, KeyCode::Enter);
            key(a, KeyCode::Enter);
        }),
        ("thinking-no-reasoning", |a| {
            key(a, KeyCode::Enter);
            key(a, KeyCode::Down);
            key(a, KeyCode::Enter);
        }),
        ("form-process", process_form),
        ("form-process-advanced", |a| {
            process_form(a);
            ch(a, 'a');
            for _ in 0..30 {
                key(a, KeyCode::Down);
            }
        }),
        ("form-process-error", |a| {
            process_form(a);
            ch(a, 'a');
            goto_flag(a, "--limit");
            key(a, KeyCode::Enter);
            typ(
                a,
                "a-long-invalid-value-that-is-not-a-number-at-all-and-keeps-going",
            );
            key(a, KeyCode::Enter);
            ch(a, 'r');
        }),
        ("form-process-typing", |a| {
            process_form(a);
            goto_flag(a, "--filter");
            key(a, KeyCode::Enter);
            typ(a, &"deep/".repeat(30));
        }),
        ("form-process-help", |a| {
            process_form(a);
            ch(a, '?');
        }),
        ("form-export", |a| {
            home_to(a, 11);
            key(a, KeyCode::Enter);
        }),
        ("form-export-advanced", |a| {
            home_to(a, 11);
            key(a, KeyCode::Enter);
            ch(a, 'a');
            for _ in 0..30 {
                key(a, KeyCode::Down);
            }
        }),
        ("form-export-option-list", |a| {
            home_to(a, 11);
            key(a, KeyCode::Enter);
            goto_flag(a, "--min-severity");
            key(a, KeyCode::Enter);
        }),
        ("form-enrich", |a| {
            home_to(a, 7);
            key(a, KeyCode::Enter);
        }),
        ("form-enrich-advanced", |a| {
            home_to(a, 7);
            key(a, KeyCode::Enter);
            ch(a, 'a');
        }),
        ("discard-dialog", |a| {
            home_to(a, 11);
            key(a, KeyCode::Enter);
            goto_flag(a, "--out");
            key(a, KeyCode::Enter);
            typ(a, &"long/".repeat(40));
            key(a, KeyCode::Enter);
            ch(a, 'q');
        }),
        ("presets", |a| {
            process_form(a);
            ch(a, 's');
        }),
        ("presets-save-row", |a| {
            process_form(a);
            ch(a, 's');
            key(a, KeyCode::Home);
        }),
        ("presets-named", |a| {
            process_form(a);
            ch(a, 's');
            key(a, KeyCode::Down);
        }),
        ("presets-save-dialog", |a| {
            process_form(a);
            ch(a, 's');
            key(a, KeyCode::Home);
            key(a, KeyCode::Enter);
        }),
        ("presets-delete-dialog", |a| {
            process_form(a);
            ch(a, 's');
            key(a, KeyCode::Down);
            ch(a, 'x');
        }),
        ("presets-rename-dialog", |a| {
            process_form(a);
            ch(a, 's');
            key(a, KeyCode::Down);
            ch(a, 'n');
        }),
        ("presets-stale-loaded", |a| {
            process_form(a);
            ch(a, 's');
            key(a, KeyCode::End);
            key(a, KeyCode::Enter);
        }),
        ("review-process", |a| {
            process_form(a);
            ch(a, 'r');
        }),
        ("review-process-many", |a| {
            process_form(a);
            ch(a, 's');
            key(a, KeyCode::Down);
            key(a, KeyCode::Enter);
            ch(a, 'r');
        }),
        ("review-export-long", |a| {
            home_to(a, 11);
            key(a, KeyCode::Enter);
            goto_flag(a, "--out");
            key(a, KeyCode::Enter);
            typ(a, &"z".repeat(300));
            key(a, KeyCode::Enter);
            ch(a, 'r');
        }),
        ("review-enrich", |a| {
            home_to(a, 7);
            key(a, KeyCode::Enter);
            ch(a, 'r');
        }),
        ("review-init", |a| {
            home_to(a, 0);
            for _ in 0..3 {
                key(a, KeyCode::Enter);
            }
        }),
        // The provider pin row (set by deepsec-tui) under Advanced.
        ("form-process-pin", |a| {
            process_form(a);
            ch(a, 'a');
            goto_flag(a, "--ai-provider");
        }),
        // The pin cleared with d: the Review warns that the gateway bills the run.
        ("review-process-gateway", |a| {
            process_form(a);
            ch(a, 'a');
            goto_flag(a, "--ai-provider");
            ch(a, 'd');
            ch(a, 'r');
        }),
        // enrich refused: the data folder is inside an outer git work tree.
        ("review-enrich-nested", |a| {
            let repo = a
                .ctx
                .workspace
                .as_ref()
                .unwrap()
                .dir
                .parent()
                .unwrap()
                .to_path_buf();
            git(&repo, &["init", "-q"]);
            home_to(a, 7);
            key(a, KeyCode::Enter);
            ch(a, 'r');
            std::fs::remove_dir_all(repo.join(".git")).unwrap();
        }),
        // enrich refused: a workspace .env file sets a GIT_ variable.
        ("review-enrich-git-env", |a| {
            let env = a.ctx.workspace.as_ref().unwrap().dir.join(".env");
            write(&env, "GIT_WORK_TREE=/somewhere/else\n");
            home_to(a, 7);
            key(a, KeyCode::Enter);
            ch(a, 'r');
            std::fs::remove_file(env).unwrap();
        }),
        // enrich with its own repository and a push URL holding credentials; a wrong word
        // typed into the confirmation box keeps Run disabled.
        ("review-enrich-typed-wrong", |a| {
            let data = a.ctx.workspace.as_ref().unwrap().data_root.clone();
            git(&data, &["init", "-q"]);
            let url = format!(
                "https://carol:hunter2@push.example.invalid/{}.git",
                "team-security-findings-archive".repeat(3)
            );
            git(&data, &["remote", "add", "origin", &url]);
            home_to(a, 7);
            key(a, KeyCode::Enter);
            ch(a, 'r');
            for _ in 0..6 {
                if a.stack.last().is_some_and(|e| e.screen.typing()) {
                    break;
                }
                key(a, KeyCode::Tab);
            }
            typ(a, "pusH");
            key(a, KeyCode::Enter);
            std::fs::remove_dir_all(data.join(".git")).unwrap();
        }),
        ("review-scan", |a| {
            home_to(a, 3);
            key(a, KeyCode::Enter);
        }),
        ("review-triage", |a| {
            home_to(a, 6);
            key(a, KeyCode::Enter);
            key(a, KeyCode::Enter);
            // triage has a settings step: leave typing if enter started it, then review.
            if a.stack.last().is_some_and(|e| e.screen.typing()) {
                key(a, KeyCode::Esc);
            }
            ch(a, 'r');
        }),
        ("review-revalidate", |a| {
            home_to(a, 5);
            key(a, KeyCode::Enter);
            key(a, KeyCode::Enter);
        }),
        ("review-metrics", |a| {
            home_to(a, 13);
            key(a, KeyCode::Enter);
        }),
        ("review-resume", |a| {
            home_to(a, 9);
            key(a, KeyCode::Enter);
            key(a, KeyCode::Down);
            ch(a, 'r');
        }),
        ("findings", |a| {
            home_to(a, 8);
            key(a, KeyCode::Enter);
        }),
        ("findings-owners", |a| {
            home_to(a, 8);
            key(a, KeyCode::Enter);
            ch(a, 'o');
        }),
        ("findings-detail", |a| {
            home_to(a, 8);
            key(a, KeyCode::Enter);
            if a.ctx.wide() {
                key(a, KeyCode::Tab);
            } else {
                key(a, KeyCode::Enter);
            }
            ch(a, 'o');
        }),
        ("findings-filters", |a| {
            home_to(a, 8);
            key(a, KeyCode::Enter);
            ch(a, 'f');
            key(a, KeyCode::Right);
            key(a, KeyCode::Down);
            key(a, KeyCode::Right);
        }),
        ("findings-search", |a| {
            home_to(a, 8);
            key(a, KeyCode::Enter);
            ch(a, '/');
            typ(a, "order");
        }),
        ("findings-none-match", |a| {
            home_to(a, 8);
            key(a, KeyCode::Enter);
            ch(a, '/');
            typ(a, "zzz-no-such-finding-with-a-long-search-text");
            key(a, KeyCode::Enter);
        }),
        ("findings-help", |a| {
            home_to(a, 8);
            key(a, KeyCode::Enter);
            ch(a, '?');
        }),
        ("files-in-error", |a| {
            home_to(a, 8);
            key(a, KeyCode::Enter);
            ch(a, 'e');
        }),
        ("files-in-error-unreadable", |a| {
            home_to(a, 8);
            key(a, KeyCode::Enter);
            ch(a, 'e');
            key(a, KeyCode::End);
        }),
        ("error-detail", |a| {
            home_to(a, 8);
            key(a, KeyCode::Enter);
            ch(a, 'e');
            key(a, KeyCode::Enter);
        }),
        ("findings-empty-project", |a| {
            ch(a, 'p');
            key(a, KeyCode::Home);
            key(a, KeyCode::Enter);
            home_to(a, 8);
            key(a, KeyCode::Enter);
        }),
        ("past-runs", |a| {
            home_to(a, 9);
            key(a, KeyCode::Enter);
        }),
        ("past-runs-scan", |a| {
            home_to(a, 9);
            key(a, KeyCode::Enter);
            key(a, KeyCode::Down);
            key(a, KeyCode::Down);
        }),
        ("past-runs-remote", |a| {
            home_to(a, 9);
            key(a, KeyCode::Enter);
            key(a, KeyCode::End);
        }),
        ("past-runs-filter", |a| {
            home_to(a, 9);
            key(a, KeyCode::Enter);
            ch(a, '/');
            typ(a, "zzz-nothing");
        }),
        ("past-runs-empty", |a| {
            ch(a, 'p');
            key(a, KeyCode::Home);
            key(a, KeyCode::Enter);
            home_to(a, 9);
            key(a, KeyCode::Enter);
        }),
        ("error-no-workspace", |a| {
            let e = ErrorScreen::no_workspace(&a.ctx, true);
            a.push(Box::new(e));
        }),
        ("error-no-deepsec", |a| {
            a.push(Box::new(ErrorScreen::no_deepsec(&a.ctx)))
        }),
        // deepsec only on a relative PATH entry (../../bin from the repo holds it).
        ("error-relative-path", |a| {
            a.ctx.program = "deepsec".into();
            a.ctx.path_env = Some(format!(":../../bin:{}", "x".repeat(80)).into());
            a.push(Box::new(ErrorScreen::no_deepsec(&a.ctx)))
        }),
        ("error-pi-failed", |a| {
            a.ctx.pi = PiState::Failed {
                message: format!("bad json at line 3 {POISON} ").repeat(20),
            };
            let e = ErrorScreen::pi(&a.ctx, false);
            a.push(Box::new(e));
        }),
        // A note that quotes outside text (a launch error, a value), short and paged.
        ("note-outside-text", |a| {
            let id = a.top_id();
            let _ = a.apply(
                id,
                super::screen::Action::err(format!("Could not start deepsec: {}.", world_text())),
            );
        }),
        ("note-paged-outside-text", |a| {
            let id = a.top_id();
            let _ = a.apply(
                id,
                super::screen::Action::NotePaged(super::screen::Note {
                    kind: super::screen::NoteKind::Warn,
                    text: format!("{} ", world_text()).repeat(12),
                }),
            );
        }),
        ("error-no-models", |a| {
            a.ctx.pi = PiState::NoModels {
                agent_dir: a.ctx.agent_dir.clone(),
            };
            let e = ErrorScreen::pi(&a.ctx, false);
            a.push(Box::new(e));
        }),
        ("error-pi-missing", |a| {
            a.ctx.pi = PiState::Missing {
                agent_dir: a.ctx.agent_dir.clone(),
            };
            let e = ErrorScreen::pi(&a.ctx, false);
            a.push(Box::new(e));
        }),
    ]
}

/// A fresh app on Home at this size, then the steps of a state.
fn app_at(w: &World, size: (u16, u16), step: Step) -> App {
    let mut ctx = w.ctx();
    ctx.size = size;
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    step(&mut app);
    app.wait_jobs();
    app
}

const SIZES: [(u16, u16); 4] = [(80, 24), (100, 30), (120, 36), (160, 40)];

/// Sizes of the ASCII and poisoned-text tests: the guide's states at every size (its layout
/// changes at 120 and its prose width above 160), every other state at 80x24 and 120x36.
fn sizes_for(name: &str) -> Vec<(u16, u16)> {
    if name.starts_with("guide") {
        SIZES.to_vec()
    } else {
        vec![(80, 24), (120, 36)]
    }
}

// DESIGN.md §4 Clip rule, whole app: every screen and state at 80x24, 100x30, 120x36 and
// 160x40 with long ids, paths, names and messages draws no text cut without the ellipsis,
// nothing over a box side; the too-small screen at 79x23 too.
#[test]
fn golden_clip_rule_for_every_screen() {
    if crate::gitfacts::testgit::git_or_skip("golden_clip_rule_for_every_screen").is_none() {
        return;
    }
    let w = world(Deco::Long);
    let mut faults = Vec::new();
    for (name, step) in states() {
        for (cols, rows) in SIZES {
            let mut app = app_at(&w, (cols, rows), step);
            if let Err(e) = crate::ui::cliptest::check(cols, rows, |f| app.draw(f)) {
                faults.push(format!("{name} at {cols}x{rows}:\n{e}"));
            }
        }
    }
    let mut app = app_at(&w, (79, 23), |_| {});
    if let Err(e) = crate::ui::cliptest::check(79, 23, |f| app.draw(f)) {
        faults.push(format!("too-small at 79x23:\n{e}"));
    }
    assert!(
        faults.is_empty(),
        "{} faults\n{}",
        faults.len(),
        faults.join("\n\n")
    );
}

/// A character that must never reach a cell (DESIGN.md §6 Clean text).
fn forbidden(c: char) -> bool {
    let n = c as u32;
    n < 0x20
        || n == 0x7f
        || (0x80..=0x9f).contains(&n)
        || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

// DESIGN.md §6 Clean text: with an escape sequence, a C1 control and a bidi override in every
// outside string, no cell of any screen holds a control character, and no escape parameter
// ('[31m') is drawn as text.
#[test]
fn outside_text_never_reaches_the_buffer_raw() {
    if crate::gitfacts::testgit::git_or_skip("outside_text_never_reaches_the_buffer_raw").is_none()
    {
        return;
    }
    let w = world(Deco::Poison);
    let mut faults = Vec::new();
    for (name, step) in states() {
        for (cols, rows) in sizes_for(name) {
            let mut app = app_at(&w, (cols, rows), step);
            let mut t = Terminal::new(TestBackend::new(cols, rows)).unwrap();
            t.draw(|f| app.draw(f)).unwrap();
            let buf = t.backend().buffer().clone();
            let mut text = String::new();
            for y in 0..rows {
                for x in 0..cols {
                    let s = buf[(x, y)].symbol();
                    if let Some(c) = s.chars().find(|c| forbidden(*c)) {
                        faults.push(format!(
                            "{name} at {cols}x{rows}: U+{:04X} at {x},{y}",
                            c as u32
                        ));
                    }
                    text.push_str(s);
                }
                text.push('\n');
            }
            if text.contains("[31m") {
                faults.push(format!(
                    "{name} at {cols}x{rows}: escape text drawn\n{text}"
                ));
            }
        }
    }
    assert!(
        faults.is_empty(),
        "{} faults\n{}",
        faults.len(),
        faults.join("\n")
    );
}

// DESIGN.md §3: with the ASCII glyph set (--ascii, DEEPSEC_TUI_ASCII, a non-UTF-8 or CJK locale)
// no cell of any screen or state holds a non-ASCII character, program text and data alike
// (an em dash was once found in Past runs).
#[test]
fn ascii_theme_draws_only_ascii_everywhere() {
    if crate::gitfacts::testgit::git_or_skip("ascii_theme_draws_only_ascii_everywhere").is_none() {
        return;
    }
    let mut faults = Vec::new();
    for deco in [Deco::Long, Deco::Unicode] {
        let w = world(deco);
        for (name, step) in states() {
            for (cols, rows) in sizes_for(name) {
                let mut ctx = w.ctx();
                ctx.theme = crate::ui::theme::Theme::new(false, true);
                ctx.size = (cols, rows);
                let mut app = App::new(ctx, Box::new(HomeScreen::new()));
                app.wait_jobs();
                step(&mut app);
                app.wait_jobs();
                let s = screen(&mut app, cols, rows);
                for (y, line) in s.lines().enumerate() {
                    if let Some(c) = line.chars().find(|c| !c.is_ascii()) {
                        faults.push(format!(
                            "{name} ({deco:?}) at {cols}x{rows}: {c:?} in row {y}: {line}"
                        ));
                    }
                }
            }
        }
    }
    assert!(
        faults.is_empty(),
        "{} faults\n{}",
        faults.len(),
        faults.join("\n")
    );
}

// DESIGN.md §10 'Coloured marker on a reversed row': on a REVERSED cell (the selected row of a
// focused pane, a focused button) no marker keeps its colour; a reversed coloured cell would be a
// coloured block with the glyph in the background colour.
#[test]
fn reversed_cells_carry_no_colour() {
    if crate::gitfacts::testgit::git_or_skip("reversed_cells_carry_no_colour").is_none() {
        return;
    }
    use ratatui::style::{Color, Modifier};
    let w = world(Deco::Long);
    let mut faults = Vec::new();
    for (name, step) in states() {
        for (cols, rows) in [(80u16, 24u16), (120, 36)] {
            let mut app = app_at(&w, (cols, rows), step);
            let mut t = Terminal::new(TestBackend::new(cols, rows)).unwrap();
            t.draw(|f| app.draw(f)).unwrap();
            let buf = t.backend().buffer().clone();
            for y in 0..rows {
                for x in 0..cols {
                    let c = &buf[(x, y)];
                    if c.modifier.contains(Modifier::REVERSED) && c.fg != Color::Reset {
                        faults.push(format!(
                            "{name} at {cols}x{rows}: {:?} on {:?} at {x},{y}",
                            c.fg,
                            c.symbol()
                        ));
                    }
                }
            }
        }
    }
    assert!(
        faults.is_empty(),
        "{} faults\n{}",
        faults.len(),
        faults.join("\n")
    );
}

// Help speaks about the screen it is on. Findings help names no
// preset and, below 120 columns, no tab key; Home help says what enter opens (screen review #10, DESIGN.md §5).
#[test]
fn help_text_fits_the_screen() {
    if crate::gitfacts::testgit::git_or_skip("help_text_fits_the_screen").is_none() {
        return;
    }
    let w = world(Deco::Long);
    let all = states();
    let get = |n: &str| all.iter().find(|(m, _)| *m == n).unwrap().1;
    let mut app = app_at(&w, (80, 24), get("findings-help"));
    let mut s = screen(&mut app, 80, 24);
    for _ in 0..10 {
        key(&mut app, KeyCode::PageDown);
        s.push_str(&screen(&mut app, 80, 24));
    }
    assert!(!s.contains("preset"), "{s}");
    assert!(!s.contains("tab "), "{s}");
    assert!(s.contains("Remove every filter"), "{s}");
    let mut app = app_at(&w, (120, 36), get("help-home"));
    let s = screen(&mut app, 120, 36);
    assert!(s.contains("nothing runs before"), "{s}");
}

// DESIGN.md §2 mono (NO_COLOR, TERM=dumb, --no-color) and §4 Clip rule: every state at every size
// keeps the clip rule, no cell carries a colour, and focus is visible without colour: a REVERSED
// cell (selected row, focused button) or an UNDERLINED input being typed, never colour alone.
#[test]
fn mono_theme_keeps_the_clip_rule_and_shows_focus() {
    if crate::gitfacts::testgit::git_or_skip("mono_theme_keeps_the_clip_rule_and_shows_focus")
        .is_none()
    {
        return;
    }
    use ratatui::style::{Color, Modifier};
    let w = world(Deco::Long);
    let mut faults = Vec::new();
    for (name, step) in states() {
        for (cols, rows) in SIZES {
            let mut ctx = w.ctx();
            ctx.theme = crate::ui::theme::Theme::new(true, false);
            ctx.size = (cols, rows);
            let mut app = App::new(ctx, Box::new(HomeScreen::new()));
            app.wait_jobs();
            step(&mut app);
            app.wait_jobs();
            if let Err(e) = crate::ui::cliptest::check(cols, rows, |f| app.draw(f)) {
                faults.push(format!("{name} at {cols}x{rows}:\n{e}"));
            }
            let mut t = Terminal::new(TestBackend::new(cols, rows)).unwrap();
            t.draw(|f| app.draw(f)).unwrap();
            let buf = t.backend().buffer().clone();
            let mut focus = false;
            for y in 0..rows {
                for x in 0..cols {
                    let c = &buf[(x, y)];
                    if c.fg != Color::Reset || c.bg != Color::Reset {
                        faults.push(format!("{name} at {cols}x{rows}: colour at {x},{y}"));
                    }
                    if y > 0
                        && y + 1 < rows
                        && c.modifier
                            .intersects(Modifier::REVERSED | Modifier::UNDERLINED)
                    {
                        focus = true;
                    }
                    // The finding detail pane and the guide's text have focus but no row
                    // to select: their thick border set is a glyph, not a colour.
                    if (name == "findings-detail" || name.starts_with("guide")) && c.symbol() == "┏"
                    {
                        focus = true;
                    }
                }
            }
            // Screens with nothing to select (help, empty states, error screens) have no focus to
            // show; every other state must show it.
            let no_focus = name.starts_with("help")
                || name.ends_with("-help")
                || name.starts_with("error-")
                || name.contains("empty")
                || name.contains("no-match")
                || name.contains("none-match")
                || name == "error-detail"
                || name == "past-runs-filter";
            if !no_focus && !focus {
                faults.push(format!(
                    "{name} at {cols}x{rows}: no visible focus\n{}",
                    screen(&mut app, cols, rows)
                ));
            }
        }
    }
    assert!(
        faults.is_empty(),
        "{} faults\n{}",
        faults.len(),
        faults.join("\n\n")
    );
}

// DESIGN.md §8.11 Unreadable records: a run record that was read (and is listed) is never counted
// as unreadable, whatever its file is called; a warning about one of its fields is not a lost run.
#[test]
fn listed_runs_are_not_called_unreadable() {
    if crate::gitfacts::testgit::git_or_skip("listed_runs_are_not_called_unreadable").is_none() {
        return;
    }
    let w = world(Deco::Long);
    let step = states()
        .into_iter()
        .find(|(n, _)| *n == "past-runs")
        .unwrap()
        .1;
    let app = app_at(&w, (120, 36), step);
    let line = app.context_text().join(" ");
    assert!(!line.contains("could not be read"), "{line}");
}

// The world reaches the states it names: a guard against steps that silently land elsewhere.
#[test]
fn whole_app_states_reach_their_screens() {
    if crate::gitfacts::testgit::git_or_skip("whole_app_states_reach_their_screens").is_none() {
        return;
    }
    let w = world(Deco::Long);
    let expect: &[(&str, &str)] = &[
        ("projects", "deepsec-tui  Projects"),
        ("models", "Models from your Pi config"),
        ("thinking", "deepsec-tui  Thinking for process"),
        ("form-process", "deepsec-tui  Settings for process"),
        ("form-export", "deepsec-tui  Settings for export"),
        ("form-enrich", "deepsec-tui  Settings for enrich"),
        ("presets", "deepsec-tui  Presets for process"),
        ("presets-save-dialog", "Save as preset"),
        ("presets-delete-dialog", "Delete preset?"),
        ("presets-rename-dialog", "Rename preset"),
        ("review-process", "deepsec-tui  Review of process"),
        ("review-resume", "deepsec-tui  Review of process"),
        ("review-triage", "deepsec-tui  Review of triage"),
        ("review-enrich", "deepsec-tui  Review of enrich"),
        ("findings", "deepsec-tui  Findings"),
        ("files-in-error", "deepsec-tui  Files in error"),
        ("error-detail", "Error in"),
        ("findings-empty-project", "yet."),
        ("past-runs", "deepsec-tui  Past runs"),
        ("past-runs-empty", "No runs yet."),
        ("discard-dialog", "Discard"),
        ("form-process-pin", "set by deepsec-tui"),
        ("review-process-gateway", "Vercel AI Gateway"),
        ("review-enrich-nested", "is inside the git work tree"),
        ("review-enrich-git-env", "GIT_WORK_TREE"),
        ("review-enrich-typed-wrong", "push.example.invalid"),
        ("error-relative-path", "relative PATH entry"),
        ("trust-dialog", "Turn on git hints?"),
        ("home-git-full", "files changed, not committed"),
        ("hints-git-full", "deepsec-tui  What now"),
        ("recipes-stub-empty", "14 recipes"),
        ("worktrees-list", "2 worktrees"),
        ("review-worktree", "ignored by git"),
        ("guide-top", "Using deepsec step by step"),
        ("guide-scrolled", "Situation"),
        ("guide-end", "What this guide does not know"),
        ("guide-search", "match 2 of"),
        ("guide-search-no-match", "no match"),
        ("guide-contents", "Contents"),
    ];
    let all = states();
    for (name, want) in expect {
        let step = all.iter().find(|(n, _)| n == name).unwrap().1;
        let mut app = app_at(&w, (120, 36), step);
        let s = screen(&mut app, 120, 36);
        assert!(s.contains(want), "{name}: no {want:?}\n{s}");
    }
}

// DESIGN.md §4 and §8.11 (screen review #3): the stale-preset warning has no other place for its
// text, so at 80x24 it pages: row 3 ends with '… any key shows more', and the next key shows the
// next rows (the skipped labels) instead of moving the cursor.
#[test]
fn stale_preset_warning_pages_on_the_context_line() {
    if crate::gitfacts::testgit::git_or_skip("stale_preset_warning_pages_on_the_context_line")
        .is_none()
    {
        return;
    }
    let w = world(Deco::Long);
    let step = states()
        .into_iter()
        .find(|(n, _)| *n == "presets-stale-loaded")
        .unwrap()
        .1;
    let mut app = app_at(&w, (80, 24), step);
    let first = app.context_text();
    assert!(
        first
            .last()
            .is_some_and(|r| r.ends_with("any key shows more")),
        "{first:?}"
    );
    let before = screen(&mut app, 80, 24);
    let mut seen = first.join(" ");
    for _ in 0..6 {
        if app.note().is_none() {
            break;
        }
        key(&mut app, KeyCode::Down);
        seen.push(' ');
        seen.push_str(&app.context_text().join(" "));
        if app
            .context_text()
            .last()
            .is_some_and(|r| !r.ends_with("any key shows more"))
        {
            break;
        }
    }
    let after = screen(&mut app, 80, 24);
    // The rows down to the button: the last page of the note is shorter, so
    // the body grows and the pinned help area below the button moves down.
    let body = |s: &str| {
        s.lines()
            .take_while(|l| !l.contains("Review and run"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(body(&before), body(&after), "a page key moved the cursor");
    assert!(seen.contains("gone-field"), "{seen}");
}

/// 'Nov 24 17:02' of a UTC instant in this process's local zone, from the C
/// library directly (the test's own reference, not the app's helper).
fn libc_local(secs: i64) -> String {
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    assert!(!unsafe { libc::localtime_r(&t, &mut tm) }.is_null());
    let mon = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][tm.tm_mon as usize];
    format!("{mon} {} {:02}:{:02}", tm.tm_mday, tm.tm_hour, tm.tm_min)
}

// One time zone everywhere. The newest run (2026-11-24T16:02:00Z) shows
// the same local time on Home, in the Project picker and in Past runs (Home and the picker
// showed UTC, Past runs local time) (validation 2 defect 4).
#[test]
fn a_run_time_is_local_on_home_picker_and_past_runs() {
    if crate::gitfacts::testgit::git_or_skip("a_run_time_is_local_on_home_picker_and_past_runs")
        .is_none()
    {
        return;
    }
    let w = world(Deco::Long);
    // 2026-11-24T16:02:00Z (date -u -d 2026-11-24T16:02:00Z +%s).
    let want = libc_local(1_795_536_120);
    let all = states();
    let get = |n: &str| all.iter().find(|(m, _)| *m == n).unwrap().1;
    // Home no longer shows the last run (its top block is the next step,
    // the reminders and the code folder); the picker and Past runs do.
    for name in ["projects", "past-runs"] {
        let mut app = app_at(&w, (160, 40), get(name));
        let s = screen(&mut app, 160, 40);
        let ctx = app.context_text().join(" ");
        assert!(
            s.contains(&want) || ctx.contains(&want),
            "{name}: no {want:?}\n{s}\n{ctx}"
        );
    }
}

// DESIGN.md §6 Row columns (validation 2 defect 8): the selection marker sits in column b+1 of
// the list box in every list, Past runs included, at every size.
#[test]
fn selection_marker_shares_one_column_in_every_list() {
    if crate::gitfacts::testgit::git_or_skip("selection_marker_shares_one_column_in_every_list")
        .is_none()
    {
        return;
    }
    let w = world(Deco::Long);
    let all = states();
    let lists = [
        "home",
        "projects",
        "models",
        "thinking",
        "presets-named",
        "findings",
        "files-in-error",
        "past-runs",
    ];
    for name in lists {
        let step = all.iter().find(|(m, _)| *m == name).unwrap().1;
        for (cols, rows) in SIZES {
            let mut app = app_at(&w, (cols, rows), step);
            let s = screen(&mut app, cols, rows);
            let row = s
                .lines()
                .skip(1)
                .find(|l| l.contains(w.sel()))
                .unwrap_or_else(|| panic!("{name} at {cols}x{rows}: no cursor\n{s}"));
            let cells: Vec<char> = row.chars().collect();
            assert_eq!(
                cells[1].to_string(),
                w.sel(),
                "{name} at {cols}x{rows}: cursor not at b+1\n{row}"
            );
        }
    }
}

/// Every state of the whole app as text at these sizes, with the help
/// overlay of the screen too.
fn all_renders(w: &World, sizes: &[(u16, u16)]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (name, step) in states() {
        for &(cols, rows) in sizes {
            let mut app = app_at(w, (cols, rows), step);
            out.push((
                format!("{name} at {cols}x{rows}"),
                screen(&mut app, cols, rows),
            ));
            if !app.help_open() {
                ch(&mut app, '?');
                if app.help_open() {
                    out.push((
                        format!("{name} help at {cols}x{rows}"),
                        screen(&mut app, cols, rows),
                    ));
                }
            }
        }
    }
    out
}

// Owner decision 2026-11-25 (DESIGN.md §2, §6, §8.1): no screen, state or help overlay writes the
// word 'free' or the mark '(default)'; only paid commands carry a mark, and a default value is
// shown alone.
#[test]
fn no_free_word_and_no_default_mark_anywhere() {
    if crate::gitfacts::testgit::git_or_skip("no_free_word_and_no_default_mark_anywhere").is_none()
    {
        return;
    }
    let w = world(Deco::Long);
    let mut faults = Vec::new();
    for (name, s) in all_renders(&w, &[(80, 24), (120, 36)]) {
        let free = s
            .split(|c: char| !c.is_ascii_alphabetic())
            .any(|word| word.eq_ignore_ascii_case("free"));
        if free || s.contains("(default)") {
            faults.push(format!("{name}:\n{s}"));
        }
    }
    assert!(
        faults.is_empty(),
        "{} faults\n{}",
        faults.len(),
        faults.join("\n\n")
    );
}

// DESIGN.md §4 header: 'deepsec-tui' and the name of the current screen, never a breadcrumb trail;
// the path taken is in the help overlay instead.
#[test]
fn header_holds_no_breadcrumb_trail() {
    if crate::gitfacts::testgit::git_or_skip("header_holds_no_breadcrumb_trail").is_none() {
        return;
    }
    let w = world(Deco::Long);
    let sep = Ctx::for_tests().theme.g.crumb;
    let mut faults = Vec::new();
    for (name, s) in all_renders(&w, &[(80, 24), (120, 36)]) {
        let head = s.lines().next().unwrap_or_default();
        if head.contains(sep) || !head.starts_with(" deepsec-tui  ") {
            faults.push(format!("{name}: {head}"));
        }
    }
    assert!(
        faults.is_empty(),
        "{} faults\n{}",
        faults.len(),
        faults.join("\n")
    );
    let step = states()
        .into_iter()
        .find(|(n, _)| *n == "form-process")
        .unwrap()
        .1;
    let mut app = app_at(&w, (120, 36), step);
    ch(&mut app, '?');
    let help = screen(&mut app, 120, 36);
    assert!(
        help.contains(&format!(
            "Home {sep} process {sep} Model {sep} Thinking {sep} Settings"
        )),
        "{help}"
    );
}

// DESIGN.md §8.4: the help text of the selected field is on the context line while it is
// selected, and in full with its flag and default in the help overlay; the form box has no
// help area of its own.
#[test]
fn field_help_is_on_the_context_line_and_in_help() {
    if crate::gitfacts::testgit::git_or_skip("field_help_is_on_the_context_line_and_in_help")
        .is_none()
    {
        return;
    }
    let w = world(Deco::Long);
    let spec = crate::deepsec::CommandId::Process.spec();
    for (flag, id) in [("--limit", "limit"), ("--filter", "filter")] {
        let help = spec.field(id).unwrap().help;
        let mut app = app_at(&w, (120, 36), process_form);
        ch(&mut app, 'a');
        goto_flag(&mut app, flag);
        let line = app.context_text().join(" ");
        assert!(line.contains(help), "{flag}: {line}");
        let body = screen(&mut app, 120, 36);
        let in_box = body
            .lines()
            .skip(1)
            .take(33)
            .filter(|l| l.contains(help))
            .count();
        assert_eq!(in_box, 0, "{flag}: help drawn in the form box\n{body}");
        ch(&mut app, '?');
        let overlay = screen(&mut app, 120, 36);
        // The help column wraps; its first words start a row of their own.
        let start: String = help.split(' ').take(4).collect::<Vec<_>>().join(" ");
        assert!(overlay.contains(&start), "{flag}: {overlay}");
        assert!(
            overlay.contains(&format!("Flag      {flag} ")),
            "{flag}: {overlay}"
        );
    }
}

/// Text renderings of Home for the record (brief: untrusted and full at 80x24 and 120x36; the
/// loading state is written by home's own tests), plus the dialog, the full list, the guide, the
/// recipes screen, the paid Review and Past runs, when DEEPSEC_TUI_SAVE_RENDERINGS names a folder
/// (the run view's are written by run_view's save_run_view_renderings). Plain world names
/// (Deco::Long).
#[test]
fn save_home_renderings() {
    if crate::gitfacts::testgit::git_or_skip("save_home_renderings").is_none() {
        return;
    }
    let Some(dir) = std::env::var_os("DEEPSEC_TUI_SAVE_RENDERINGS") else {
        return;
    };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let w = world(Deco::Long);
    let mut all = states();
    all.push(("recipes-git-full", |a| {
        trusted(a);
        ch(a, 'g');
        key(a, KeyCode::Enter);
    }));
    // The paid Review of a change check: the recipe opened from the recipes screen.
    all.push(("review-check-git-full", |a| {
        trusted(a);
        ch(a, 'g');
        key(a, KeyCode::Enter);
        ch(a, '/');
        for c in "uncommitted".chars() {
            ch(a, c);
        }
        key(a, KeyCode::Enter);
        key(a, KeyCode::Enter);
        for _ in 0..3 {
            let top = a.titles().last().cloned().unwrap_or_default();
            if top.starts_with("Review") {
                break;
            }
            if top.starts_with("Settings") {
                ch(a, 'r');
            } else {
                key(a, KeyCode::Enter);
            }
        }
    }));
    // Help overlays scrolled to their words (DESIGN.md §6 Glossary).
    all.push(("help-hints-words", |a| {
        trusted(a);
        ch(a, 'm');
        ch(a, '?');
        key(a, KeyCode::End);
    }));
    all.push(("help-past-runs-words", |a| {
        home_to(a, 9);
        key(a, KeyCode::Enter);
        ch(a, '?');
        key(a, KeyCode::PageDown);
    }));
    for (file, state) in [
        ("help-hints-words", "help-hints-words"),
        ("help-past-runs-words", "help-past-runs-words"),
        ("review-paid-check", "review-check-git-full"),
        ("recipes-untrusted", "recipes-stub-empty"),
        ("recipes-full", "recipes-git-full"),
        ("review-paid-process", "review-process"),
        ("past-runs", "past-runs"),
        ("past-runs-remote", "past-runs-remote"),
        ("home-untrusted", "home"),
        ("home-full", "home-git-full"),
        ("trust-dialog", "trust-dialog"),
        ("hints-full", "hints-git-full"),
        ("guide-top", "guide-top"),
        ("guide-scrolled", "guide-scrolled"),
        ("guide-search", "guide-search"),
        ("guide-search-no-match", "guide-search-no-match"),
        ("guide-contents", "guide-contents"),
    ] {
        let step = all.iter().find(|(n, _)| *n == state).unwrap().1;
        for (cols, rows) in [(80u16, 24u16), (120, 36)] {
            let mut app = app_at(&w, (cols, rows), step);
            let s = screen(&mut app, cols, rows);
            std::fs::write(dir.join(format!("{file}-{cols}x{rows}.txt")), s + "\n").unwrap();
        }
    }
}
