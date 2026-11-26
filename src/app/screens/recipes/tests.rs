//! Recipes with synthetic workspaces and disposable git repositories (no
//! network; config, cache and HOME in temp folders). Expected values come
//! from the recipe table (deepsec::recipes) and the recipes report: the wave
//! of a new pass follows deepsec's own selection (cli.mjs 72737-72746: a
//! pass is unfinished while a record has no productive entry of it), the
//! export folder is
//! `<data>/<project>/reports/findings-md`, the code folder is set only for a
//! project the config does not declare, the list file is never in the draft.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::json;

use super::open::{open_with, prepare};
use super::*;
use crate::advice::{Advice, Rerun};
use crate::app::App;
use crate::app::ctx::PiState;
use crate::app::draft::Draft;
use crate::app::guidance::Request;
use crate::app::guidance::{FileSets, GitHints, SetList, gather};
use crate::app::screen::{Note, NoteKind};
use crate::app::screens::form::FormScreen;
use crate::config::{self, Baseline};
use crate::deepsec::{CommandId, FileSet, recipe_ids as ids};
use crate::workspace::deepsec_content_hash;

const AT: &str = "2026-11-20T10:00:00.000Z";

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

struct Fx {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    ws_dir: PathBuf,
    repo: PathBuf,
    home: PathBuf,
    cfg: PathBuf,
}

impl Fx {
    /// [Fx::new], or None (after a line on stderr) without a git new enough.
    fn new_or_skip(test: &str) -> Option<Fx> {
        crate::gitfacts::testgit::git_or_skip(test)?;
        Some(Fx::new())
    }

    /// Workspace "ws" with project "app" (declared, code folder = the
    /// repository) and "loose" (not declared, same code folder).
    fn new() -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let repo = base.join("repo");
        let home = base.join("home");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let ws_dir = base.join("ws");
        write(
            &ws_dir.join("deepsec.config.ts"),
            r#"export default { projects: [{ id: "app", root: "../repo" }] };"#,
        );
        for id in ["app", "loose"] {
            write(
                &ws_dir.join(format!("data/{id}/project.json")),
                &json!({"projectId": id, "rootPath": repo.to_str().unwrap()}).to_string(),
            );
            write(
                &ws_dir.join(format!("data/{id}/runs/scan.json")),
                &json!({"runId": "20261120100000-scan", "projectId": id, "type": "scan",
                    "phase": "done", "createdAt": AT, "stats": {}})
                .to_string(),
            );
        }
        let fx = Fx {
            _tmp: tmp,
            cfg: base.join("cfg"),
            base,
            ws_dir,
            repo,
            home,
        };
        fx.git(&["init", "-q"]);
        fx
    }

    fn git(&self, args: &[&str]) {
        self.git_in(&self.repo, args);
    }

    fn git_in(&self, dir: &Path, args: &[&str]) {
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
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", msg]);
    }

    /// A branch "feature" with an upstream: one pushed commit and one ahead
    /// of it, on top of origin's main.
    fn branch_with_upstream(&self) {
        let origin = self.base.join("origin.git");
        std::fs::create_dir_all(&origin).unwrap();
        self.git_in(&origin, &["init", "-q", "--bare"]);
        write(&self.repo.join("base.ts"), "base");
        self.commit_all("base");
        self.git(&["remote", "add", "origin", origin.to_str().unwrap()]);
        self.git(&["push", "-q", "-u", "origin", "main"]);
        self.git(&["remote", "set-head", "origin", "main"]);
        self.git(&["checkout", "-q", "-b", "feature"]);
        write(&self.repo.join("pushed.ts"), "pushed");
        self.commit_all("pushed");
        self.git(&["push", "-q", "-u", "origin", "feature"]);
        write(&self.repo.join("ahead.ts"), "ahead");
        self.commit_all("ahead");
    }

    /// One file record of project "app".
    fn record(&self, project: &str, rel: &str, status: &str, marker: Option<u64>) {
        let mut h = json!({"runId": "r1", "investigatedAt": AT, "agentType": "pi",
            "model": "m", "phase": "process"});
        if let Some(m) = marker {
            h["reinvestigateMarker"] = json!(m);
        }
        write(
            &self.ws_dir.join(format!("data/{project}/files/{rel}.json")),
            &json!({"filePath": rel, "projectId": project, "status": status,
                "fileHash": deepsec_content_hash(b"x"), "lastScannedAt": AT,
                "findings": [], "candidates": [], "analysisHistory": [h]})
            .to_string(),
        );
    }

    /// A process run on chosen files that stopped, with deepsec's source label.
    fn stopped_check(&self, source: &str) {
        write(
            &self.ws_dir.join("data/app/runs/check.json"),
            &json!({"runId": "20261121100000-check", "projectId": "app", "type": "process",
                "phase": "error", "createdAt": "2026-11-21T10:00:00.000Z", "stats": {},
                "processorConfig": {"agentType": "pi", "model": "m", "modelConfig": {},
                    "invocationMode": "direct", "source": source}})
            .to_string(),
        );
    }

    fn trust(&self) {
        crate::trust::TrustStore::new(&self.cfg)
            .trust(&self.repo)
            .unwrap();
    }

    fn ctx(&self, project: &str) -> Ctx {
        let agent = self.base.join("agent");
        write(
            &agent.join("models.json"),
            r#"{"providers": {"alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [
                {"id": "a1", "reasoning": true}]}}}"#,
        );
        let mut ctx = Ctx::for_tests();
        let ws = crate::workspace::discover_with_data_root(&self.ws_dir, None).unwrap();
        ctx.projects = crate::workspace::list_projects(&ws).unwrap().projects;
        ctx.workspace = Some(ws);
        ctx.project = Some(project.into());
        ctx.start_dir = self.ws_dir.clone();
        ctx.agent_dir = agent.clone();
        ctx.pi = PiState::from_load(&agent, config::load(&agent, &Baseline::None));
        assert!(ctx.config().is_some());
        ctx.presets_dir = Some(self.cfg.clone());
        ctx.cache_dir = Some(self.base.join("cache"));
        ctx
    }

    /// The guidance for ctx's project, as Home gathers it (git with this
    /// fixture's HOME).
    fn guidance(&self, ctx: &Ctx) -> Guidance {
        let mut req = Request::new(ctx, 1);
        req.trust_dir = Ok(self.cfg.clone());
        req.path_env = std::env::var_os("PATH");
        req.git_env = Some(vec![
            (OsString::from("HOME"), self.home.clone().into_os_string()),
            (OsString::from("PATH"), std::env::var_os("PATH").unwrap()),
        ]);
        let mut last = None;
        gather(&req, |u| {
            last = Some(u.guidance);
            true
        });
        last.unwrap()
    }

    fn disk(&self, ctx: &Ctx) -> DiskFacts {
        facts::read(
            ctx.workspace.as_ref().unwrap(),
            ctx.project.as_deref().unwrap(),
        )
    }
}

fn bytes(s: &SetList) -> Vec<Vec<u8>> {
    s.to_check
        .iter()
        .map(|p| p.as_os_str().as_encoded_bytes().to_vec())
        .collect()
}

fn note_of(a: Action) -> Note {
    match a {
        Action::Note(n) => n,
        other => panic!("expected a note, got {other:?}"),
    }
}

fn refused(r: Result<Draft, Action>) -> Note {
    match r {
        Ok(d) => panic!("expected a refusal, got a draft for {:?}", d.recipe),
        Err(a) => note_of(a),
    }
}

/// [full], or None (after a line on stderr) without a git new enough.
fn full_or_skip(test: &str) -> Option<(Fx, Ctx, Guidance, DiskFacts)> {
    crate::gitfacts::testgit::git_or_skip(test)?;
    Some(full())
}

/// A trusted fixture with every set non-empty, failed files and waves.
fn full() -> (Fx, Ctx, Guidance, DiskFacts) {
    let fx = Fx::new();
    // The failed file exists (a deleted one is never passed: deepsec drops
    // a missing path, resolveFiles 78882), committed with the base.
    write(&fx.repo.join("broken.ts"), "x");
    fx.branch_with_upstream();
    write(&fx.repo.join("staged.ts"), "s");
    fx.git(&["add", "staged.ts"]);
    write(&fx.repo.join("new.ts"), "n");
    fx.record("app", "broken.ts", "error", None);
    fx.record("app", "a.ts", "analyzed", Some(2));
    fx.record("app", "b.ts", "analyzed", None);
    fx.trust();
    let ctx = fx.ctx("app");
    let g = fx.guidance(&ctx);
    assert_eq!(g.git, GitHints::Read, "{g:?}");
    let disk = fx.disk(&ctx);
    (fx, ctx, g, disk)
}

// Recipes report: every recipe (listed and re-run) opens with the table's
// fixed values plus its context values; a file-set recipe carries its link and the list the user
// saw, never files-from; the project is set where the recipe names it.
#[test]
fn each_recipe_opens_with_the_values_of_the_table() {
    let Some((fx, ctx, g, disk)) = full_or_skip("each_recipe_opens_with_the_values_of_the_table")
    else {
        return;
    };
    let data = fx.ws_dir.join("data/app");
    // The worktree recipe opens its list of worktrees first (its own tests
    // are in app::recipe_tests).
    assert!(matches!(
        prepare(ids::WORKTREE_FINDINGS, Some(&g), Some(&disk), &ctx),
        Err(Action::Push(s)) if s.title() == "Worktrees"
    ));
    for r in deepsec::recipes()
        .iter()
        .filter(|r| r.id != ids::RERUN_DIRECT && r.id != ids::WORKTREE_FINDINGS)
    {
        let d = prepare(r.id, Some(&g), Some(&disk), &ctx)
            .unwrap_or_else(|a| panic!("{}: {a:?}", r.id));
        assert_eq!(d.command, r.command, "{}", r.id);
        for (k, v) in r.values {
            assert_eq!(
                d.values.get(*k).map(String::as_str),
                Some(*v),
                "{} {k}",
                r.id
            );
        }
        let link = d.recipe.as_ref().expect("recipe link");
        assert_eq!(link.id, r.id);
        assert_eq!(link.file_set, r.file_list.map(|l| l.set));
        assert!(!d.values.contains_key("files-from"), "{}", r.id);
        // A file-list run names the folder its list was made
        // against (guidance::list_root), declared project or not.
        let want_root = r.file_list.is_some().then(|| fx.repo.to_str().unwrap());
        assert_eq!(
            d.values.get("root").map(String::as_str),
            want_root,
            "{}",
            r.id
        );
        let want_project = r.file_list.is_some() || r.id == ids::EXPORT_MARKDOWN;
        assert_eq!(
            d.values.get("project-id").map(String::as_str),
            want_project.then_some("app"),
            "{}",
            r.id
        );
        match r.file_list.map(|l| l.set) {
            Some(FileSet::Failed) => {
                let f = d.recipe_files.as_ref().unwrap();
                assert_eq!(f.names, vec![b"broken.ts".to_vec()]);
            }
            Some(set) => {
                let s = g.files.get(set).unwrap();
                assert!(!s.to_check.is_empty(), "{set:?}");
                let f = d.recipe_files.as_ref().unwrap();
                assert_eq!(f.names, bytes(s), "{}", r.id);
                assert_eq!(f.total, s.to_check_total, "{}", r.id);
            }
            None => assert_eq!(d.recipe_files, None),
        }
        let extra: Vec<&String> = d
            .values
            .keys()
            .filter(|k| !r.values.iter().any(|(f, _)| f == k) && *k != "project-id" && *k != "root")
            .collect();
        match r.id {
            ids::NEW_PASS => {
                // a.ts has an entry of wave 2 without output tokens, so no
                // record is done in wave 2 by deepsec's filter: continue it.
                assert_eq!(d.values.get("reinvestigate").map(String::as_str), Some("2"));
            }
            ids::EXPORT_MARKDOWN => {
                let out = data.join("reports/findings-md");
                assert_eq!(d.values.get("out").map(String::as_str), out.to_str());
            }
            _ => assert!(extra.is_empty(), "{}: {extra:?}", r.id),
        }
    }
    // The pushed and ahead files, as git lists them.
    assert_eq!(
        g.files.unpushed.as_ref().unwrap().to_check,
        [PathBuf::from("ahead.ts")]
    );
}

// Recipes report: an undeclared project gets its code folder too (in direct
// mode deepsec would otherwise take the workspace folder as its root, cli.mjs 74076-74077).
#[test]
fn an_undeclared_project_gets_its_code_folder() {
    let Some(fx) = Fx::new_or_skip("an_undeclared_project_gets_its_code_folder") else {
        return;
    };
    write(&fx.repo.join("broken.ts"), "x");
    fx.record("loose", "broken.ts", "error", None);
    let ctx = fx.ctx("loose");
    let g = fx.guidance(&ctx);
    let disk = fx.disk(&ctx);
    let d = prepare(ids::PROCESS_ERRORS, Some(&g), Some(&disk), &ctx).unwrap();
    assert_eq!(d.values.get("root").map(String::as_str), fx.repo.to_str());
    assert_eq!(
        d.values.get("project-id").map(String::as_str),
        Some("loose")
    );
}

// Owner decision: git runs only after trust, so a change check on an untrusted project gets a
// warning that names the key on Home that turns git hints on, and no flow opens.
#[test]
fn untrusted_project_gets_the_git_hints_note() {
    let Some(fx) = Fx::new_or_skip("untrusted_project_gets_the_git_hints_note") else {
        return;
    };
    write(&fx.repo.join("a.ts"), "a");
    let ctx = fx.ctx("app");
    let g = fx.guidance(&ctx);
    assert_eq!(g.git, GitHints::Off);
    for id in [
        ids::CHECK_UNCOMMITTED,
        ids::CHECK_STAGED,
        ids::CHECK_UNPUSHED,
        ids::CHECK_BRANCH,
    ] {
        let n = note_of(open_recipe(id, &g, &ctx));
        assert_eq!(n.kind, NoteKind::Warn, "{id}");
        assert!(
            n.text.contains("Turn them on with t on Home"),
            "{id}: {}",
            n.text
        );
    }
}

// The brief: an empty set gets 'nothing to check' (a clean working folder; no failed file),
// and a set git listed only in part is refused.
#[test]
fn empty_or_incomplete_sets_are_refused() {
    let Some(fx) = Fx::new_or_skip("empty_or_incomplete_sets_are_refused") else {
        return;
    };
    write(&fx.repo.join("a.ts"), "a");
    fx.commit_all("one");
    fx.trust();
    let ctx = fx.ctx("app");
    let mut g = fx.guidance(&ctx);
    let disk = fx.disk(&ctx);
    for id in [
        ids::CHECK_UNCOMMITTED,
        ids::CHECK_STAGED,
        ids::PROCESS_ERRORS,
    ] {
        let n = refused(prepare(id, Some(&g), Some(&disk), &ctx));
        assert!(n.text.starts_with("Nothing to check"), "{id}: {}", n.text);
    }
    g.files.uncommitted = Some(SetList {
        files: vec!["x.ts".into()],
        to_check: vec!["x.ts".into()],
        more: 4,
        deleted: 0,
        ..SetList::default()
    });
    let n = refused(prepare(ids::CHECK_UNCOMMITTED, Some(&g), Some(&disk), &ctx));
    assert!(
        n.text.contains("only part of these files (4 more)"),
        "{}",
        n.text
    );
    // Only names deepsec cannot read from a list: nothing to check either.
    g.files.uncommitted = Some(SetList {
        files: vec![" x.ts".into()],
        to_check: vec![" x.ts".into()],
        more: 0,
        deleted: 0,
        ..SetList::default()
    });
    let n = refused(prepare(ids::CHECK_UNCOMMITTED, Some(&g), Some(&disk), &ctx));
    assert!(n.text.starts_with("Nothing to check"), "{}", n.text);
}

// Recipes report: rerun-direct follows advice::rerun_of on the stopped run's source label:
// deepsec's uncommitted choice and the tool's own list files open the recipe that lists the files
// again, a ref opens the same check against that ref, anything else says to choose the files.
#[test]
fn rerun_ids_open_the_right_recipe() {
    let Some((fx, ctx, g, _)) = full_or_skip("rerun_ids_open_the_right_recipe") else {
        return;
    };
    let list = deepsec::list_file_name(ids::CHECK_STAGED, 7, 1, 0);
    for (source, want) in [
        ("git-diff:working", ids::CHECK_UNCOMMITTED),
        ("git-diff:staged", ids::CHECK_STAGED),
        (&*format!("files-from:/c/lists/{list}"), ids::CHECK_STAGED),
    ] {
        fx.stopped_check(source);
        let disk = fx.disk(&ctx);
        assert!(matches!(
            crate::advice::rerun_of(Some(source)),
            Rerun::Recipe(_)
        ));
        let d = prepare(ids::RERUN_DIRECT, Some(&g), Some(&disk), &ctx).unwrap();
        assert_eq!(d.recipe.unwrap().id, want, "{source}");
    }
    fx.stopped_check("git-diff:origin/main");
    let disk = fx.disk(&ctx);
    let d = prepare(ids::RERUN_DIRECT, Some(&g), Some(&disk), &ctx).unwrap();
    assert_eq!(d.command, CommandId::Process);
    assert_eq!(
        d.values.get("diff").map(String::as_str),
        Some("origin/main")
    );
    assert_eq!(d.recipe.unwrap().id, ids::RERUN_DIRECT);
    fx.stopped_check("files:cli");
    let disk = fx.disk(&ctx);
    let n = refused(prepare(ids::RERUN_DIRECT, Some(&g), Some(&disk), &ctx));
    assert!(n.text.contains("Choose them again"), "{}", n.text);
    // From Home (no workspace facts yet): the facts are read first.
    assert!(matches!(
        open_recipe(ids::RERUN_DIRECT, &g, &ctx),
        Action::Push(_)
    ));
}

// Saving a named preset from a recipe form holds no value the recipe computed
// for this launch (project, wave, export folder, code folder), while the fixed values stay.
#[test]
fn a_preset_saved_from_a_recipe_form_holds_no_recipe_value() {
    let Some((_fx, ctx, g, disk)) =
        full_or_skip("a_preset_saved_from_a_recipe_form_holds_no_recipe_value")
    else {
        return;
    };
    for (id, kept, dropped) in [
        (ids::NEW_PASS, "limit", "reinvestigate"),
        (ids::EXPORT_MARKDOWN, "format", "out"),
    ] {
        let d = prepare(id, Some(&g), Some(&disk), &ctx).unwrap();
        assert!(d.values.contains_key(dropped));
        let s = FormScreen::new(d, &ctx).current_settings();
        assert!(s.values.contains_key(kept), "{id}: {s:?}");
        for f in [
            "reinvestigate",
            "out",
            "project-id",
            "root",
            "files-from",
            "comment-out",
        ] {
            assert!(!s.values.contains_key(f), "{id}: {f} in {s:?}");
        }
    }
    let Some(fx) = Fx::new_or_skip("a_preset_saved_from_a_recipe_form_holds_no_recipe_value")
    else {
        return;
    };
    write(&fx.repo.join("broken.ts"), "x");
    fx.record("loose", "broken.ts", "error", None);
    let ctx = fx.ctx("loose");
    let d = prepare(ids::PROCESS_ERRORS, None, Some(&fx.disk(&ctx)), &ctx).unwrap();
    assert!(d.values.contains_key("root"));
    let s = FormScreen::new(d, &ctx).current_settings();
    assert!(s.values.is_empty(), "{s:?}");
}

fn press(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn text(app: &mut App, w: u16, h: u16) -> String {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn screen_with(ctx: &Ctx, g: Option<Guidance>, disk: Option<DiskFacts>) -> RecipesScreen {
    let mut s = RecipesScreen::new(ctx);
    s.guidance = g;
    s.disk = disk;
    s
}

// For a set of 60 files to check (more than one
// run takes) and one symbolic link, Home's reminder, the hints list, the
// recipes screen and the Review all say 60 to check, 50 in this run, and
// 1 left out with its reason.
#[test]
fn every_screen_shows_the_same_count_of_a_set() {
    let Some(fx) = Fx::new_or_skip("every_screen_shows_the_same_count_of_a_set") else {
        return;
    };
    write(&fx.repo.join("base.ts"), "base");
    fx.commit_all("base");
    for i in 0..60 {
        write(&fx.repo.join(format!("n{i:02}.ts")), "n");
    }
    write(&fx.base.join("outside.ts"), "o");
    std::os::unix::fs::symlink(fx.base.join("outside.ts"), fx.repo.join("link.ts")).unwrap();
    fx.trust();
    let ctx = fx.ctx("app");
    let g = fx.guidance(&ctx);
    let disk = fx.disk(&ctx);
    let r = g
        .advice
        .reminders
        .iter()
        .find(|r| r.id == crate::advice::REMINDER_UNCOMMITTED)
        .expect("the uncommitted reminder");
    assert_eq!(r.count, Some(60), "{r:?}");
    assert!(r.words.contains(", 1 left out"), "{}", r.words);

    let hints = crate::app::screens::hints::HintsScreen::new(g.clone(), &ctx);
    let mut app = App::new(fx.ctx("app"), Box::new(hints));
    let s = text(&mut app, 120, 60);
    // 8 listed, and the other 52 of the 60.
    assert!(s.contains("and 52 more"), "{s}");
    assert!(s.contains("left out, 1 not passed"), "{s}");
    assert!(s.contains("link.ts: "), "{s}");

    let screen = screen_with(&ctx, Some(g.clone()), Some(disk.clone()));
    let mut app = App::new(fx.ctx("app"), Box::new(screen));
    let s = text(&mut app, 120, 36);
    assert!(s.contains("50 of 60 files"), "{s}");

    let d = prepare(ids::CHECK_UNCOMMITTED, Some(&g), Some(&disk), &ctx).unwrap();
    let review = crate::app::screens::review::ReviewScreen::new(d, &ctx);
    let mut app = App::new(fx.ctx("app"), Box::new(review));
    let s = text(&mut app, 160, 40);
    assert!(s.contains("50 of 60 to read in this run"), "{s}");
    assert!(s.contains("1 file deepsec-tui does not pass"), "{s}");
}

// DESIGN.md §5 filter: enter never opens a row the filter hides; with no match nothing opens,
// and with a match only a shown recipe opens.
#[test]
fn the_filter_never_opens_a_hidden_row() {
    let ctx = Ctx::for_tests();
    let mut s = screen_with(&ctx, None, None);
    let ev = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    s.filter = "zzz-no-recipe".into();
    s.snap_cursor();
    assert_eq!(s.selected(), None);
    assert!(matches!(s.on_key(KeyId::Open, &ev, &ctx), Action::None));
    // The first row (first audit) is hidden by a filter that keeps only re-checks.
    s.cursor = 0;
    s.filter = "re-check".into();
    assert_eq!(s.selected(), None);
    assert!(matches!(s.on_key(KeyId::Open, &ev, &ctx), Action::None));
    s.snap_cursor();
    assert_eq!(s.selected().map(|r| r.id), Some(ids::RECHECK_SERIOUS));
    // The re-run recipes are never listed.
    assert!(s.rows.iter().all(|r| r.listed));
}

// The form of a recipe draft names the recipe, shows the read-only file count in
// place of the files group, and choosing another files option drops the link and says so.
#[test]
fn the_form_shows_the_recipe_and_drops_it_on_another_files_choice() {
    let Some((fx, ctx, g, disk)) =
        full_or_skip("the_form_shows_the_recipe_and_drops_it_on_another_files_choice")
    else {
        return;
    };
    let d = prepare(ids::CHECK_UNCOMMITTED, Some(&g), Some(&disk), &ctx).unwrap();
    let n = d.recipe_files.as_ref().unwrap().names.len();
    for size in [(80, 24), (120, 36)] {
        let mut ctx = fx.ctx("app");
        ctx.size = size;
        let form = FormScreen::new(d.clone(), &ctx);
        let mut app = App::new(ctx, Box::new(form));
        let s = text(&mut app, size.0, size.1);
        assert!(s.contains("Recipe Check my uncommitted changes"), "{s}");
        assert!(s.contains("Files to read"), "{s}");
        assert!(
            s.contains(&format!("{n} files (computed by the recipe)")),
            "{s}"
        );
        assert!(!s.contains("All waiting files"), "{s}");
        // enter on the row opens the files options; enter picks one.
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        let note = app.note().expect("a note").clone();
        assert!(note.text.contains("no longer applies"), "{note:?}");
        let s = text(&mut app, size.0, size.1);
        assert!(!s.contains("Recipe Check my"), "{s}");
        assert!(!s.contains("computed by the recipe"), "{s}");
    }
}

// The whole flow: enter on the recipes screen, then the model and thinking steps, reaches the
// settings form of the recipe; nothing launches.
#[test]
fn enter_reaches_the_form_through_the_model_steps() {
    let Some((_fx, ctx, g, disk)) = full_or_skip("enter_reaches_the_form_through_the_model_steps")
    else {
        return;
    };
    let mut s = screen_with(&ctx, Some(g), Some(disk));
    s.cursor = s
        .rows
        .iter()
        .position(|r| r.id == ids::RECHECK_SERIOUS)
        .unwrap();
    let mut app = App::new(ctx, Box::new(s));
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Enter);
    assert_eq!(
        app.titles().last().map(String::as_str),
        Some("Settings"),
        "{:?}",
        app.titles()
    );
    let s = text(&mut app, 120, 36);
    assert!(s.contains("Recipe Re-check serious findings"), "{s}");
}

/// Synthetic guidance: git read, one long hostile file name in the
/// uncommitted set, the branch set incomplete.
fn hostile_guidance(ctx: &Ctx) -> Guidance {
    let req = Request::new(ctx, 1);
    let evil = PathBuf::from(format!(
        "src/\u{1b}[2J\u{202e}evil\u{7}-{}.ts",
        "very-long-folder-name/".repeat(6)
    ));
    let set = |more| SetList {
        files: vec![evil.clone(), "b.ts".into()],
        to_check: vec![evil.clone(), "b.ts".into()],
        more,
        deleted: 0,
        ..SetList::default()
    };
    Guidance {
        advice: Advice {
            next: None,
            reminders: Vec::new(),
        },
        files: FileSets {
            uncommitted: Some(set(0)),
            staged: Some(set(0)),
            unpushed: None,
            branch: Some(set(9)),
            unlisted: Vec::new(),
        },
        at: std::time::SystemTime::now(),
        project: req.project,
        root: req.root,
        repo: None,
        git: GitHints::Read,
        stamp: Default::default(),
    }
}

// DESIGN.md §4 clip rule and §6 clean text: the screen at 80x24, 100x30 and 120x36, with long
// facts and a hostile file name in the count line, cuts nothing raw and draws no control text.
#[test]
fn the_screen_keeps_the_clip_rule_at_every_size() {
    let Some((fx, ctx, _, disk)) = full_or_skip("the_screen_keeps_the_clip_rule_at_every_size")
    else {
        return;
    };
    let g = hostile_guidance(&ctx);
    for (w, h) in [(80u16, 24u16), (100, 30), (120, 36)] {
        for at in [ids::CHECK_UNCOMMITTED, ids::CHECK_BRANCH, ids::NEW_PASS] {
            let mut ctx = fx.ctx("app");
            ctx.size = (w, h);
            let mut s = screen_with(&ctx, Some(g.clone()), Some(disk.clone()));
            s.cursor = s.rows.iter().position(|r| r.id == at).unwrap();
            let mut app = App::new(ctx, Box::new(s));
            crate::ui::cliptest::check(w, h, |f| app.draw(f))
                .unwrap_or_else(|e| panic!("{w}x{h} {at}: {e}"));
            let shown = text(&mut app, w, h);
            assert!(!shown.contains("[2J"), "{shown}");
            assert!(
                !shown
                    .chars()
                    .any(|c| (c.is_control() && c != '\n') || c == '\u{202e}'),
                "{shown}"
            );
            if at == ids::CHECK_UNCOMMITTED {
                assert!(shown.contains("2 files"), "{shown}");
                // The context line keeps the description first; the names
                // follow where it has rows for them.
                // (A part longer than a row wraps between its words, so
                // "Files:" may end a row before a path longer than one.)
                if w >= 100 {
                    assert!(shown.contains("Files:"), "{shown}");
                    assert!(shown.contains("src/"), "{shown}");
                }
            }
            if at == ids::CHECK_BRANCH {
                assert!(shown.contains("list incomplete"), "{shown}");
            }
            if at == ids::NEW_PASS {
                assert!(shown.contains("pass 2: 3 left"), "{shown}");
            }
        }
    }
}

/// A file record of project "app" with this analysis history.
fn history(fx: &Fx, rel: &str, entries: serde_json::Value) {
    write(
        &fx.ws_dir.join(format!("data/app/files/{rel}.json")),
        &json!({"filePath": rel, "projectId": "app", "status": "analyzed",
            "fileHash": "", "lastScannedAt": AT, "findings": [], "candidates": [],
            "analysisHistory": entries})
        .to_string(),
    );
}

fn entry(marker: u64, tokens: u64, agent: &str, phase: &str) -> serde_json::Value {
    json!({"runId": "r", "investigatedAt": AT, "agentType": agent, "model": "m", "phase": phase,
        "usage": {"inputTokens": 1, "outputTokens": tokens, "cacheReadInputTokens": 0,
            "cacheCreationInputTokens": 0},
        "reinvestigateMarker": marker})
}

// deepsec's --reinvestigate N takes
// every record without a productive entry of wave N by the same agent (outputTokens > 0, same
// agentType, not a revalidation; cli.mjs 72737-72746). A pass is complete when no record is
// left; until then the recipe continues it (same N), else it starts N + 1.
#[test]
fn a_new_pass_continues_an_unfinished_pass() {
    let Some(fx) = Fx::new_or_skip("a_new_pass_continues_an_unfinished_pass") else {
        return;
    };
    let ws = crate::workspace::discover_with_data_root(&fx.ws_dir, None).unwrap();
    history(&fx, "a.ts", json!([entry(1, 10, "pi", "process")]));
    history(&fx, "b.ts", json!([]));
    // Entries that do not make a file done in wave 1 by deepsec's filter.
    history(&fx, "c.ts", json!([entry(1, 0, "pi", "process")]));
    history(&fx, "d.ts", json!([entry(1, 10, "codex", "process")]));
    history(&fx, "e.ts", json!([entry(1, 10, "pi", "revalidate")]));
    let p = facts::next_pass(&ws, "app").unwrap();
    assert_eq!((p.wave, p.continues, p.left, p.records), (1, true, 4, 5));
    for rel in ["b.ts", "c.ts", "d.ts", "e.ts"] {
        history(&fx, rel, json!([entry(1, 10, "pi", "process")]));
    }
    let p = facts::next_pass(&ws, "app").unwrap();
    assert_eq!((p.wave, p.continues, p.left, p.records), (2, false, 5, 5));
}

// Home's step for a stopped AI review (rerun-process) opens the run that
// stopped: a new-pass run (its own history entries carry marker N, cli.mjs 72935) again as pass
// N, so the files it held are reviewed in that pass and not paid for again by the next pass run;
// a plain one as a plain review; one with no finished file with a note that the tool cannot tell.
#[test]
fn a_stopped_pass_from_home_runs_again_as_that_pass() {
    let Some(fx) = Fx::new_or_skip("a_stopped_pass_from_home_runs_again_as_that_pass") else {
        return;
    };
    const RUN: &str = "20261121100000-a1b2c3d4e5f60718";
    write(
        &fx.ws_dir.join(format!("data/app/runs/{RUN}.json")),
        &json!({"runId": RUN, "projectId": "app", "type": "process",
            "phase": "error", "createdAt": "2026-11-21T10:00:00.000Z", "stats": {},
            "processorConfig": {"agentType": "pi", "model": "m", "modelConfig": {},
                "invocationMode": "scan"}})
        .to_string(),
    );
    let mut e = entry(3, 10, "pi", "process");
    e["runId"] = json!(RUN);
    history(&fx, "a.ts", json!([e.clone()]));
    let ctx = fx.ctx("app");
    let d = prepare(ids::RERUN_PROCESS, None, Some(&fx.disk(&ctx)), &ctx).unwrap();
    assert_eq!(d.recipe.as_ref().unwrap().id, ids::RERUN_PROCESS);
    assert_eq!(d.values.get("reinvestigate").map(String::as_str), Some("3"));
    // A plain review.
    e.as_object_mut().unwrap().remove("reinvestigateMarker");
    history(&fx, "a.ts", json!([e]));
    let d = prepare(ids::RERUN_PROCESS, None, Some(&fx.disk(&ctx)), &ctx).unwrap();
    assert_eq!(d.values.get("reinvestigate"), None);
    // Nothing of the run finished: the plain review, with the note.
    history(&fx, "a.ts", json!([]));
    match open_with(ids::RERUN_PROCESS, None, Some(&fx.disk(&ctx)), &ctx) {
        Action::Batch(v) => {
            assert!(matches!(v[0], Action::Push(_)), "{v:?}");
            let n = note_of(v.into_iter().nth(1).unwrap());
            assert!(n.text.contains("cannot tell whether"), "{}", n.text);
        }
        other => panic!("expected the Review and a note, got {other:?}"),
    }
}

// Validation 4, defect 7: deepsec ignores the file limit and the path filter in a check of chosen
// files (process2 call, cli.mjs 79318-79329). The form of such a recipe draft does not offer
// them, and the Review does not call the file limit a cap; a plain process draft still has both.
#[test]
fn a_check_of_chosen_files_offers_no_file_limit_or_path_filter() {
    let Some((fx, ctx, g, disk)) =
        full_or_skip("a_check_of_chosen_files_offers_no_file_limit_or_path_filter")
    else {
        return;
    };
    let d = prepare(ids::CHECK_UNCOMMITTED, Some(&g), Some(&disk), &ctx).unwrap();
    let mut ctx = fx.ctx("app");
    ctx.size = (120, 36);
    let mut app = App::new(ctx, Box::new(FormScreen::new(d.clone(), &fx.ctx("app"))));
    let s = text(&mut app, 120, 36);
    assert!(s.contains("Files to read"), "{s}");
    assert!(!s.contains("Most files to investigate"), "{s}");
    assert!(!s.contains("Only paths starting with"), "{s}");
    let review = crate::app::screens::review::ReviewScreen::new(d, &app.ctx);
    app.push(Box::new(review));
    app.wait_jobs();
    let s = text(&mut app, 120, 36);
    assert!(s.contains("Review"), "{s}");
    assert!(!s.contains("simplest cap"), "{s}");
    assert!(!s.contains("Most files to investigate"), "{s}");

    let plain = Draft::new(CommandId::Process);
    let mut app = App::new(
        fx.ctx("app"),
        Box::new(FormScreen::new(plain, &fx.ctx("app"))),
    );
    let s = text(&mut app, 120, 36);
    assert!(s.contains("Most files to investigate"), "{s}");
    assert!(s.contains("Only paths starting with"), "{s}");
}

// Validation 4, defect 3: a set git could not list is refused with the reason the reader gave
// for that set: on the default branch there is nothing to compare a pull request against, and a
// branch without upstream has nothing unpushed; never the generic "for example" guess.
#[test]
fn a_set_git_cannot_list_is_refused_with_its_own_reason() {
    let Some(fx) = Fx::new_or_skip("a_set_git_cannot_list_is_refused_with_its_own_reason") else {
        return;
    };
    fx.branch_with_upstream();
    fx.git(&["checkout", "-q", "main"]);
    fx.trust();
    let ctx = fx.ctx("app");
    let g = fx.guidance(&ctx);
    assert_eq!(g.git, GitHints::Read, "{g:?}");
    let disk = fx.disk(&ctx);
    let n = refused(prepare(ids::CHECK_BRANCH, Some(&g), Some(&disk), &ctx));
    assert!(
        n.text
            .contains("this is the default branch, so there is nothing to compare"),
        "{n:?}"
    );
    assert!(!n.text.contains("for example"), "{n:?}");
    // D4 (final gate): the refusal says what to do.
    assert!(
        n.text.contains("switch to the branch you want to check"),
        "{n:?}"
    );

    fx.git(&["checkout", "-q", "-b", "solo"]);
    let g = fx.guidance(&ctx);
    let n = refused(prepare(ids::CHECK_UNPUSHED, Some(&g), Some(&disk), &ctx));
    assert!(n.text.contains("the branch has no upstream"), "{n:?}");
    assert!(!n.text.contains("for example"), "{n:?}");
}

// Requirement (the refresh, as on Home and the hints list): after an idle
// spell the next key on the recipes screen looks for changes at once,
// before the key's own action.
#[test]
fn an_idle_recipes_screen_catches_up_on_the_next_key() {
    let ctx = Ctx::for_tests();
    let shown = Guidance {
        advice: Advice {
            next: None,
            reminders: Vec::new(),
        },
        files: FileSets::default(),
        at: std::time::SystemTime::now(),
        project: None,
        root: None,
        repo: None,
        git: GitHints::Read,
        stamp: guidance::watch::Stamp::default(),
    };
    let mut s = screen_with(&ctx, Some(shown), None);
    s.watch.idle_for_tests();
    let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
    let _ = s.on_key(KeyId::Move, &down, &ctx);
    assert!(s.watch.busy(), "a key after an idle spell starts a look");
    assert_eq!(s.cursor, 1, "the key still moves the cursor");
    // The filter's typing is keys too.
    let mut s = screen_with(&ctx, s.guidance.clone(), None);
    s.watch.idle_for_tests();
    s.typing = true;
    let _ = s.on_text(&KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE), &ctx);
    assert!(s.watch.busy(), "typing after an idle spell starts a look");
}

// D9 (final gate): a re-run from Home (the re-run recipe) keeps the model
// and thinking level the stopped run recorded (deepsec 2.3.16 writes them
// under processorConfig.modelConfig); without a recorded level the draft
// says so, and the Review names the fallback.
#[test]
fn a_rerun_from_home_keeps_the_stopped_runs_level() {
    let Some(fx) = Fx::new_or_skip("a_rerun_from_home_keeps_the_stopped_runs_level") else {
        return;
    };
    let ctx = fx.ctx("app");
    for (config, want) in [
        (
            json!({"model": "alpha/a1", "thinkingLevel": "low"}),
            Some(crate::deepsec::ThinkingLevel::Low),
        ),
        (json!({}), None),
    ] {
        write(
            &fx.ws_dir.join("data/app/runs/stop.json"),
            &json!({"runId": "20261121100000-stop", "projectId": "app", "type": "process",
                "phase": "error", "createdAt": "2026-11-21T10:00:00.000Z", "stats": {},
                "processorConfig": {"agentType": "pi", "model": "alpha/a1",
                    "modelConfig": config, "invocationMode": "scan"}})
            .to_string(),
        );
        let disk = fx.disk(&ctx);
        let d = prepare(ids::RERUN_PROCESS, None, Some(&disk), &ctx).unwrap();
        assert_eq!(d.model.as_ref().map(|m| m.id.as_str()), Some("a1"));
        assert_eq!(d.thinking, want);
        assert_eq!(d.thinking_unrecorded, want.is_none());
    }
}

/// The recipe on the row the cursor is on, as drawn.
fn cursor_row(app: &mut App) -> String {
    let s = text(app, 120, 36);
    s.lines()
        .find(|l| l.contains('›'))
        .unwrap_or_default()
        .to_string()
}

// Final check item 3 (D7): the recipes screen opens on the recipe the next
// step names (failed files here), and, when the next step names none, on
// the first recipe that can run now; never on the first audit when a
// workspace exists.
#[test]
fn the_cursor_starts_on_the_recipe_that_fits() {
    let Some((_fx, ctx, _g, _disk)) = full_or_skip("the_cursor_starts_on_the_recipe_that_fits")
    else {
        return;
    };
    let mut app = App::new(ctx, Box::new(RecipesScreen::new(&Ctx::for_tests())));
    app.wait_jobs();
    let row = cursor_row(&mut app);
    assert!(row.contains("Investigate files that failed"), "{row}");

    // Every file reviewed, no git hints: no recipe is named; the new pass
    // is the first that can run.
    let fx = Fx::new();
    fx.record("app", "a.ts", "analyzed", None);
    let ctx = fx.ctx("app");
    let mut app = App::new(ctx, Box::new(RecipesScreen::new(&Ctx::for_tests())));
    app.wait_jobs();
    let row = cursor_row(&mut app);
    assert!(
        row.contains("Look at everything again with a new pass"),
        "{row}"
    );
}

// Final check item 3 (D7): while files wait for their first review, the
// new-pass recipe says to investigate those first and never claims that
// every file was investigated once; its form does not offer "All waiting
// files" for a pass.
#[test]
fn a_new_pass_while_files_wait_says_to_review_them_first() {
    let fx = Fx::new();
    fx.record("app", "a.ts", "analyzed", None);
    fx.record("app", "b.ts", "pending", None);
    fx.record("app", "c.ts", "pending", None);
    let ctx = fx.ctx("app");
    let disk = fx.disk(&ctx);
    let mut s = screen_with(&ctx, None, Some(disk.clone()));
    s.cursor = s.rows.iter().position(|r| r.id == ids::NEW_PASS).unwrap();
    s.touched = true;
    let mut app = App::new(fx.ctx("app"), Box::new(s));
    app.wait_jobs();
    let all = text(&mut app, 120, 36);
    assert!(!all.contains("investigated once"), "{all}");
    let line = app.context_text().join(" ");
    assert!(
        line.contains("2 files wait for their first AI review: investigate those first"),
        "{line}"
    );
    let d = prepare(ids::NEW_PASS, None, Some(&disk), &ctx).unwrap();
    for size in [(80, 24), (120, 36)] {
        let mut ctx = fx.ctx("app");
        ctx.size = size;
        let mut app = App::new(ctx, Box::new(FormScreen::new(d.clone(), &fx.ctx("app"))));
        let s = text(&mut app, size.0, size.1);
        assert!(!s.contains("waiting files"), "{s}");
        assert!(!s.contains("files waiting"), "{s}");
        assert!(s.contains("All files again"), "{s}");
    }
}
