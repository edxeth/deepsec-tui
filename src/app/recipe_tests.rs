//! The launch side of recipes (DESIGN.md §8.6, §8.7): a file-set recipe
//! passes an exact list through --files-from, refuses a set that changed,
//! and is never saved as the last-used settings. Synthetic workspaces in
//! disposable git repositories; the fake deepsec only logs.

use std::path::{Path, PathBuf};

use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::ctx::{Ctx, PiState};
use super::draft::{Draft, ModelChoice, RecipeRef};
use super::launch::{self, LaunchError};
use super::screens::home::HomeScreen;
use super::{App, Outcome};
use crate::config::{self, Baseline};
use crate::deepsec::{CommandId, FileSet, recipe_ids};
use crate::workspace;

pub(crate) struct Fx {
    _tmp: tempfile::TempDir,
    pub root: PathBuf,
    /// The code folder: a git repository with the workspace inside.
    pub repo: PathBuf,
}

/// The fake deepsec: logs its argv, and copies the list file it was given
/// (with the modes of the file and its folder) while it runs.
const FAKE: &str = r#"#!/bin/sh
bin="$(dirname "$0")"
prev=""
for a in "$@"; do
  if [ "$prev" = "--files-from" ]; then
    cat "$a" > "$bin/list-seen"
    stat -c '%a' "$a" > "$bin/list-mode"
    stat -c '%a' "$(dirname "$a")" > "$bin/dir-mode"
  fi
  if [ "$prev" = "--comment-out" ] && [ -e "$bin/write-comment" ]; then
    printf 'comment\n' > "$a"
  fi
  prev="$a"
done
{ printf 'argv:'; for a in "$@"; do printf ' [%s]' "$a"; done; printf '\n'; } >> "$bin/log"
"#;

pub(crate) fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A repository with one commit (a.js, b.js, .gitignore with .deepsec/),
/// the workspace .deepsec in it with project web-store whose code folder
/// is the repository, trusted for git hints.
/// [fixture], or None (after a line on stderr) without a git new enough
/// for the reader (crate::gitfacts::testgit::git_or_skip).
fn fixture_or_skip(test: &str) -> Option<(Fx, Ctx)> {
    crate::gitfacts::testgit::git_or_skip(test)?;
    Some(fixture())
}

pub(crate) fn fixture() -> (Fx, Ctx) {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let agent = root.join("agent");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(
        agent.join("models.json"),
        r#"{"providers": {"alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [{"id": "a1"}]}}}"#,
    )
    .unwrap();
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join(".deepsec/data/web-store")).unwrap();
    std::fs::write(
        repo.join(".deepsec/deepsec.config.ts"),
        "export default { projects: [{ id: \"web-store\", root: \"..\" }] };",
    )
    .unwrap();
    std::fs::write(
        repo.join(".deepsec/data/web-store/project.json"),
        format!(
            r#"{{"projectId":"web-store","rootPath":"{}"}}"#,
            repo.display()
        ),
    )
    .unwrap();
    std::fs::write(repo.join(".gitignore"), ".deepsec/\n").unwrap();
    std::fs::write(repo.join("a.js"), "a\n").unwrap();
    std::fs::write(repo.join("b.js"), "b\n").unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    crate::testprog::write_program(&bin.join("deepsec"), FAKE);
    let mut ctx = Ctx::for_tests();
    ctx.start_dir = repo.clone();
    ctx.agent_dir = agent.clone();
    ctx.pi = PiState::from_load(&agent, config::load(&agent, &Baseline::None));
    ctx.workspace = workspace::discover_with_data_root(&repo, None).ok();
    ctx.program = bin.join("deepsec").into_os_string();
    // git and the shell tools from the system PATH; deepsec is the fake.
    let mut path = std::ffi::OsString::from(bin.as_os_str());
    path.push(":/usr/local/bin:/usr/bin:/bin");
    ctx.path_env = Some(path);
    ctx.presets_dir = Some(root.join("config"));
    ctx.cache_dir = Some(root.join("cache"));
    ctx.projects = workspace::list_projects(ctx.workspace.as_ref().unwrap())
        .unwrap()
        .projects;
    ctx.project = Some("web-store".into());
    super::guidance::set_trust(&root.join("config"), &repo, true).unwrap();
    (
        Fx {
            _tmp: tmp,
            root,
            repo,
        },
        ctx,
    )
}

/// A change-check draft as the recipes screen hands it over: no
/// files-from; the files the user saw.
pub(crate) fn check_draft(id: &str, set: FileSet, files: &[&[u8]]) -> Draft {
    let mut d = Draft::new(CommandId::Process);
    d.model = Some(ModelChoice {
        provider: "alpha".into(),
        id: "a1".into(),
        name: None,
    });
    d.values.insert("project-id".into(), "web-store".into());
    d.recipe = Some(RecipeRef {
        id: id.into(),
        file_set: Some(set),
    });
    d.recipe_files = Some(crate::app::draft::RecipeFiles::listed(files));
    d
}

fn home(ctx: Ctx) -> App {
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    app
}

fn lists_in(ctx: &Ctx) -> Vec<PathBuf> {
    match std::fs::read_dir(ctx.cache_dir().unwrap().join(launch::list::LISTS)) {
        Ok(rd) => rd.map(|e| e.unwrap().path()).collect(),
        Err(_) => Vec::new(),
    }
}

pub(crate) fn render(app: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
        .collect()
}

/// Two changed files: a.js modified, c.js new.
fn change(fx: &Fx) {
    std::fs::write(fx.repo.join("a.js"), "a2\n").unwrap();
    std::fs::write(fx.repo.join("c.js"), "c\n").unwrap();
}

// The child gets --files-from with the cache path, the file holds exactly
// one listed name per line (0600 in a 0700 folder), and it is gone once
// the child has exited.
#[test]
fn a_check_passes_its_exact_list_and_removes_it_after_the_run() {
    let Some((fx, ctx)) =
        fixture_or_skip("a_check_passes_its_exact_list_and_removes_it_after_the_run")
    else {
        return;
    };
    change(&fx);
    let mut app = home(ctx);
    let d = check_draft(
        recipe_ids::CHECK_UNCOMMITTED,
        FileSet::Uncommitted,
        &[b"a.js", b"c.js"],
    );
    let o = app.launch(launch::list::checked_now(&d, &app.ctx));
    assert!(matches!(o, Outcome::Continue), "{o:?}");
    assert_eq!(app.titles(), vec!["Home", "Run"], "{:?}", app.note());
    app.wait_jobs();
    let log = std::fs::read_to_string(fx.root.join("bin/log")).unwrap();
    let lists = fx.root.join("cache/lists");
    let marker = format!("[--files-from] [{}/check-uncommitted.", lists.display());
    assert!(log.contains(&marker), "{log}");
    assert!(log.contains("[--project-id] [web-store]"), "{log}");
    assert_eq!(
        std::fs::read_to_string(fx.root.join("bin/list-seen")).unwrap(),
        "a.js\nc.js\n"
    );
    assert_eq!(
        std::fs::read_to_string(fx.root.join("bin/list-mode")).unwrap(),
        "600\n"
    );
    assert_eq!(
        std::fs::read_to_string(fx.root.join("bin/dir-mode")).unwrap(),
        "700\n"
    );
    app.tick();
    assert!(lists_in(&app.ctx).is_empty(), "{:?}", lists_in(&app.ctx));
}

// A start that fails (the program's interpreter is missing) removes the
// list file it wrote.
#[test]
fn a_failed_start_removes_the_list() {
    let Some((fx, ctx)) = fixture_or_skip("a_failed_start_removes_the_list") else {
        return;
    };
    change(&fx);
    crate::testprog::write_program(&fx.root.join("bin/deepsec"), "#!/nonexistent/interpreter\n");
    let mut app = home(ctx);
    let d = check_draft(
        recipe_ids::CHECK_UNCOMMITTED,
        FileSet::Uncommitted,
        &[b"a.js", b"c.js"],
    );
    app.launch(launch::list::checked_now(&d, &app.ctx));
    app.wait_jobs();
    app.tick();
    assert!(
        app.note()
            .is_some_and(|n| n.text.starts_with("Could not start deepsec")),
        "{:?}",
        app.note()
    );
    assert!(lists_in(&app.ctx).is_empty(), "{:?}", lists_in(&app.ctx));
}

// A hand-over plan owns its list file the same way: it goes when the plan
// (kept until the child was reaped) drops.
#[test]
fn the_plan_owns_the_list_file() {
    let Some((fx, ctx)) = fixture_or_skip("the_plan_owns_the_list_file") else {
        return;
    };
    change(&fx);
    let d = check_draft(
        recipe_ids::CHECK_UNCOMMITTED,
        FileSet::Uncommitted,
        &[b"a.js", b"c.js"],
    );
    let (plan, _) = launch::prepare(&launch::list::checked_now(&d, &ctx), &ctx).unwrap();
    let path = plan.list.as_ref().unwrap().path.clone();
    assert_eq!(std::fs::read(&path).unwrap(), b"a.js\nc.js\n");
    drop(plan);
    assert!(!path.exists());
}

// After a crash: startup removes the lists a dead process left, and leaves
// a foreign file, a list of a live copy of the tool, and a symlink alone.
#[test]
fn startup_sweeps_only_lists_left_by_a_dead_process() {
    let Some((fx, ctx)) = fixture_or_skip("startup_sweeps_only_lists_left_by_a_dead_process")
    else {
        return;
    };
    let dir = ctx.cache_dir().unwrap().join("lists");
    std::fs::create_dir_all(&dir).unwrap();
    // A pid that is gone: a child that has exited and was reaped.
    let mut c = std::process::Command::new("true").spawn().unwrap();
    let dead = c.id();
    c.wait().unwrap();
    let left = dir.join(crate::deepsec::list_file_name("check-staged", dead, 1, 0));
    std::fs::write(&left, "a.js\n").unwrap();
    let live = dir.join(crate::deepsec::list_file_name(
        "check-staged",
        std::process::id(),
        1,
        0,
    ));
    std::fs::write(&live, "a.js\n").unwrap();
    let foreign = dir.join("notes.txt");
    std::fs::write(&foreign, "mine\n").unwrap();
    let target = fx.root.join("target.txt");
    std::fs::write(&target, "keep\n").unwrap();
    let link = dir.join(crate::deepsec::list_file_name("check-staged", dead, 2, 0));
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert_eq!(launch::sweep_lists(&ctx.cache_dir().unwrap()), 1);
    assert!(!left.exists());
    assert!(live.exists() && foreign.exists());
    assert!(link.symlink_metadata().is_ok() && target.exists());
}

// The set changed since the review: the launch refuses with the counts and
// the Review shows the new list.
#[test]
fn a_set_that_changed_since_the_review_is_refused_with_counts() {
    let Some((fx, ctx)) =
        fixture_or_skip("a_set_that_changed_since_the_review_is_refused_with_counts")
    else {
        return;
    };
    change(&fx);
    let d = check_draft(
        recipe_ids::CHECK_UNCOMMITTED,
        FileSet::Uncommitted,
        &[b"a.js", b"c.js"],
    );
    std::fs::write(fx.repo.join("b.js"), "b2\n").unwrap();
    std::fs::write(fx.repo.join("d.js"), "d\n").unwrap();
    std::fs::remove_file(fx.repo.join("c.js")).unwrap();
    match launch::prepare(&launch::list::checked_now(&d, &ctx), &ctx) {
        Err(LaunchError::FilesChanged { added, gone, files }) => {
            assert_eq!((added, gone), (2, 1));
            assert_eq!(
                files.names,
                vec![b"a.js".to_vec(), b"b.js".to_vec(), b"d.js".to_vec()]
            );
        }
        other => panic!("{other:?}"),
    }
    let mut app = home(ctx);
    let r = super::screens::review::ReviewScreen::new(d.clone(), &app.ctx);
    app.push(Box::new(r));
    app.wait_jobs();
    let before = render(&mut app, 120, 36).join("\n");
    assert!(before.contains("2 to read"), "{before}");
    app.launch(launch::list::checked_now(&d, &app.ctx));
    let note = app.note().unwrap().text.clone();
    assert!(note.contains("2 files added, 1 file gone"), "{note}");
    assert_eq!(app.titles().last().unwrap(), "Review");
    let after = render(&mut app, 120, 36).join("\n");
    assert!(after.contains("3 to read"), "{after}");
    assert!(lists_in(&app.ctx).is_empty());
}

// An empty set, an incomplete one (git listed only part) and one with
// untrusted git are refused, and nothing is written.
#[test]
fn an_empty_incomplete_or_unreadable_set_is_refused() {
    let Some((fx, ctx)) = fixture_or_skip("an_empty_incomplete_or_unreadable_set_is_refused")
    else {
        return;
    };
    let d = check_draft(recipe_ids::CHECK_UNCOMMITTED, FileSet::Uncommitted, &[]);
    let e = launch::prepare(&launch::list::checked_now(&d, &ctx), &ctx).unwrap_err();
    assert!(
        e.to_string()
            .contains("nothing to check in your uncommitted changes"),
        "{e}"
    );
    for i in 0..5001 {
        std::fs::write(fx.repo.join(format!("n{i}.js")), "x").unwrap();
    }
    let e = launch::prepare(&launch::list::checked_now(&d, &ctx), &ctx).unwrap_err();
    assert!(e.to_string().contains("git listed only part"), "{e}");
    super::guidance::set_trust(&fx.root.join("config"), &fx.repo, false).unwrap();
    let e = launch::prepare(&launch::list::checked_now(&d, &ctx), &ctx).unwrap_err();
    assert!(e.to_string().contains("git hints are off"), "{e}");
    assert!(lists_in(&ctx).is_empty());
}

// A name with a line break is left out of the list (deepsec would read two
// paths) and counted on the review; the rest is passed.
#[test]
fn a_name_with_a_newline_is_left_out_and_counted() {
    let Some((fx, ctx)) = fixture_or_skip("a_name_with_a_newline_is_left_out_and_counted") else {
        return;
    };
    change(&fx);
    std::fs::write(fx.repo.join("bad\nname.js"), "x").unwrap();
    let names: [&[u8]; 3] = [b"a.js", b"bad\nname.js", b"c.js"];
    let d = check_draft(recipe_ids::CHECK_UNCOMMITTED, FileSet::Uncommitted, &names);
    let (plan, _) = launch::prepare(&launch::list::checked_now(&d, &ctx), &ctx).unwrap();
    let path = plan.list.as_ref().unwrap().path.clone();
    assert_eq!(std::fs::read(&path).unwrap(), b"a.js\nc.js\n");
    drop(plan);
    let mut app = home(ctx);
    let r = super::screens::review::ReviewScreen::new(d, &app.ctx);
    app.push(Box::new(r));
    app.wait_jobs();
    let s = render(&mut app, 120, 36).join("\n");
    assert!(s.contains("2 to read"), "{s}");
    assert!(s.contains("1 file deepsec-tui does not pass"), "{s}");
}

// A recipe launch leaves the presets file as it was (plan revision 6),
// also when the start fails.
#[test]
fn a_recipe_launch_is_not_saved_as_last_used() {
    for broken in [false, true] {
        let Some((fx, ctx)) = fixture_or_skip("a_recipe_launch_is_not_saved_as_last_used") else {
            return;
        };
        change(&fx);
        if broken {
            crate::testprog::write_program(
                &fx.root.join("bin/deepsec"),
                "#!/nonexistent/interpreter\n",
            );
        }
        let store = fx.root.join("config/presets.json");
        let before = std::fs::read(&store).ok();
        let mut app = home(ctx);
        let d = check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js", b"c.js"],
        );
        app.launch(d);
        app.wait_jobs();
        assert_eq!(std::fs::read(&store).ok(), before, "broken: {broken}");
        // The same draft without the recipe is saved.
        let mut plain = Draft::new(CommandId::Scan);
        plain.values.insert("project-id".into(), "web-store".into());
        if !broken {
            app.launch(plain);
            app.wait_jobs();
            assert_ne!(std::fs::read(&store).ok(), before);
        }
    }
}

const SIZES: [(u16, u16); 2] = [(80, 24), (120, 36)];

fn press(app: &mut App, c: char) {
    app.handle_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char(c),
        crossterm::event::KeyModifiers::NONE,
    ));
}

// The Review of a check: the recipe's name, the counts, the command line
// with the list path, the context line saying when the list is written,
// and v opening the whole list with the left-out name cleaned. Within the
// clip rule at 80x24 and 120x36.
#[test]
fn the_review_of_a_check_shows_its_files() {
    let Some((fx, ctx)) = fixture_or_skip("the_review_of_a_check_shows_its_files") else {
        return;
    };
    let names: [&[u8]; 3] = [b"a.js", b"bad\nname\x1b[31m.js", b"c.js"];
    let d = check_draft(recipe_ids::CHECK_UNCOMMITTED, FileSet::Uncommitted, &names);
    let mut app = home(ctx);
    let r = super::screens::review::ReviewScreen::new(d, &app.ctx);
    app.push(Box::new(r));
    app.wait_jobs();
    for (w, h) in SIZES {
        if let Err(e) = crate::ui::cliptest::check(w, h, |f| app.draw(f)) {
            panic!("review at {w}x{h}:\n{e}");
        }
    }
    let s = render(&mut app, 200, 50).join("\n");
    assert!(s.contains("Check my uncommitted changes"), "{s}");
    assert!(s.contains("2 to read"), "{s}");
    assert!(s.contains("1 file deepsec-tui does not pass"), "{s}");
    let lists = fx.root.join("cache/lists");
    assert!(
        s.contains(&format!(
            "--files-from {}/check-uncommitted.",
            lists.display()
        )),
        "{s}"
    );
    assert!(s.contains(super::screens::review::LIST_WRITTEN), "{s}");
    // The real list path passes the field rules: Run is not blocked.
    assert!(!s.contains("fix the settings first"), "{s}");
    assert!(s.contains("v files"), "{s}");
    // Nothing is written before the start.
    assert!(lists_in(&app.ctx).is_empty());
    press(&mut app, 'v');
    assert_eq!(app.titles().last().unwrap(), "Files");
    for (w, h) in SIZES {
        if let Err(e) = crate::ui::cliptest::check(w, h, |f| app.draw(f)) {
            panic!("files at {w}x{h}:\n{e}");
        }
    }
    let s = render(&mut app, 120, 36).join("\n");
    assert!(s.contains("2 files to read:"), "{s}");
    assert!(s.contains("  a.js") && s.contains("  c.js"), "{s}");
    assert!(s.contains("the name holds a line break"), "{s}");
    let cleaned = crate::ui::clean::clean_line("bad\nname\u{1b}[31m.js", false).to_string();
    assert!(s.contains(&format!("  {cleaned}")), "{cleaned}\n{s}");
}

// Past runs with a stopped check, a stopped full run and a done one,
// within the clip rule at 80x24 and 120x36.
#[test]
fn past_runs_render_within_the_clip_rule() {
    let Some((fx, ctx)) = fixture_or_skip("past_runs_render_within_the_clip_rule") else {
        return;
    };
    let runs = fx.repo.join(".deepsec/data/web-store/runs");
    std::fs::create_dir_all(&runs).unwrap();
    let rec = |id: &str, kind: &str, phase: &str, extra: &str| {
        std::fs::write(
            runs.join(format!("{id}.json")),
            format!(
                r#"{{"runId":"{id}","projectId":"web-store","type":"{kind}","phase":"{phase}","createdAt":"2026-11-24T13:15:02.000Z","pid":1,"stats":{{}},"processorConfig":{{"agentType":"pi","model":"alpha/a1"{extra}}}}}"#
            ),
        )
        .unwrap();
    };
    rec(
        "20261124131502-aaaa",
        "process",
        "error",
        r#","invocationMode":"direct","source":"git-diff:working""#,
    );
    rec("20261124121502-bbbb", "process", "error", "");
    rec("20261124111502-cccc", "revalidate", "done", "");
    let s = super::screens::runs::RunsScreen::new(&ctx);
    let mut app = App::new(ctx, Box::new(s));
    app.wait_jobs();
    for (w, h) in SIZES {
        for _ in 0..3 {
            if let Err(e) = crate::ui::cliptest::check(w, h, |f| app.draw(f)) {
                panic!("past runs at {w}x{h}:\n{e}");
            }
            app.handle_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Down,
                crossterm::event::KeyModifiers::NONE,
            ));
        }
    }
}

// Home reads its guidance again when the user leaves the live run view of
// a run that ended (the hook fires on the pop, not only after a hand-over).
#[test]
fn leaving_the_run_view_reads_homes_guidance_again() {
    let Some((fx, ctx)) = fixture_or_skip("leaving_the_run_view_reads_homes_guidance_again") else {
        return;
    };
    let data = fx.repo.join(".deepsec/data/web-store");
    std::fs::create_dir_all(data.join("runs")).unwrap();
    std::fs::write(
        data.join("runs/20261120100000-scan.json"),
        r#"{"runId":"20261120100000-scan","projectId":"web-store","type":"scan","phase":"done","createdAt":"2026-11-20T10:00:00.000Z","stats":{}}"#,
    )
    .unwrap();
    let mut app = home(ctx);
    let top = |app: &mut App| render(app, 120, 36)[1].clone();
    assert!(
        !top(&mut app).contains("Next: 1 file waits"),
        "{}",
        top(&mut app)
    );
    let mut d = Draft::new(CommandId::Status);
    d.values.insert("project-id".into(), "web-store".into());
    assert!(matches!(app.launch(d), Outcome::Continue));
    assert_eq!(app.titles(), vec!["Home", "Run"]);
    app.wait_jobs();
    std::fs::create_dir_all(data.join("files")).unwrap();
    std::fs::write(
        data.join("files/a.ts.json"),
        r#"{"filePath":"a.ts","projectId":"web-store","status":"pending","findings":[]}"#,
    )
    .unwrap();
    app.handle_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Esc,
        crossterm::event::KeyModifiers::NONE,
    ));
    assert_eq!(app.titles(), vec!["Home"]);
    app.wait_jobs();
    assert!(
        top(&mut app).contains("Next: 1 file waits"),
        "{}",
        top(&mut app)
    );
}

fn export_draft(out: &Path) -> Draft {
    let mut d = Draft::new(CommandId::Export);
    d.values.insert("format".into(), "md-dir".into());
    d.values.insert("out".into(), out.display().to_string());
    d.values.insert("project-id".into(), "web-store".into());
    d.recipe = Some(RecipeRef {
        id: recipe_ids::EXPORT_MARKDOWN.into(),
        file_set: None,
    });
    d
}

// The export recipe's folder: made when missing; kept when it holds only
// markdown files this export wrote (severity folders of
// <project>-<slug>-<10 hex>.md); refused, naming the folder, when it holds
// anything deepsec would delete or that the export did not write.
#[test]
fn the_export_folder_must_belong_to_the_export() {
    let Some((fx, ctx)) = fixture_or_skip("the_export_folder_must_belong_to_the_export") else {
        return;
    };
    let out = fx.root.join("reports/findings-md");
    launch::prepare(&export_draft(&out), &ctx).unwrap();
    assert!(out.is_dir());
    std::fs::create_dir_all(out.join("HIGH")).unwrap();
    std::fs::write(out.join("HIGH/web-store-sql-injection-0123456789.md"), "x").unwrap();
    launch::prepare(&export_draft(&out), &ctx).unwrap();
    for (path, what) in [
        ("HIGH/notes.md", "HIGH/notes.md"),
        ("HIGH/api-sql-injection-0123456789.md", "api-sql-injection"),
        ("README.txt", "README.txt"),
    ] {
        let f = out.join(path);
        std::fs::write(&f, "mine").unwrap();
        let e = launch::prepare(&export_draft(&out), &ctx).unwrap_err();
        let s = e.to_string();
        assert!(s.contains(&out.display().to_string()), "{s}");
        assert!(s.contains(what), "{s}");
        assert!(s.contains("Nothing was started"), "{s}");
        std::fs::remove_file(&f).unwrap();
    }
    // The same command without the recipe is the user's own choice.
    std::fs::write(out.join("README.txt"), "mine").unwrap();
    let mut plain = export_draft(&out);
    plain.recipe = None;
    launch::prepare(&plain, &ctx).unwrap();
}

// The export file names deepsec writes (findingFilename, cli.mjs 74296-74302).
#[test]
fn export_file_names_follow_deepsec() {
    assert!(launch::export_file_name(
        "web-store-xss-abcdef0123.md",
        "web-store"
    ));
    assert!(launch::export_file_name(
        "my-proj-a-b-abcdef0123.md",
        "my.proj"
    ));
    assert!(!launch::export_file_name(
        "web-store-xss-abcdef012.md",
        "web-store"
    ));
    assert!(!launch::export_file_name(
        "web-store-xss-ABCDEF0123.md",
        "web-store"
    ));
    assert!(!launch::export_file_name(
        "api-xss-abcdef0123.md",
        "web-store"
    ));
    assert!(!launch::export_file_name(
        "web-store--abcdef0123.md",
        "web-store"
    ));
}

/// The context line of the screen on top, joined.
fn context_line(app: &mut App) -> String {
    let rows = render(app, 200, 50);
    rows[rows.len() - 4..rows.len() - 1].join(" ")
}

// The pull-request comment asked for without a path goes to the cache
// folder under a name new for the run (no file of another run
// or project is shared or removed): the Review shows that path, and the
// run view's end state names the written file or says none was written. (The check-uncommitted set stands in for the
// branch set, which needs an origin; the comment rule does not depend on
// the set.)
#[test]
fn the_pull_request_comment_goes_to_the_cache_and_is_named_at_the_end() {
    for write in [true, false] {
        let Some((fx, ctx)) =
            fixture_or_skip("the_pull_request_comment_goes_to_the_cache_and_is_named_at_the_end")
        else {
            return;
        };
        change(&fx);
        if write {
            std::fs::write(fx.root.join("bin/write-comment"), "").unwrap();
        }
        let mut d = check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js", b"c.js"],
        );
        d.values.insert("comment-out".into(), String::new());
        // The draft as the Review makes it: the comment path is chosen once.
        let d = launch::with_recipe_list(&d, &ctx);
        let comment = PathBuf::from(d.values.get("comment-out").unwrap());
        assert_eq!(comment.parent(), Some(fx.root.join("cache").as_path()));
        assert!(
            comment
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("pr-comment-web-store."),
            "{comment:?}"
        );
        let mut app = home(ctx);
        let r = super::screens::review::ReviewScreen::new(d.clone(), &app.ctx);
        app.push(Box::new(r));
        app.wait_jobs();
        let s = render(&mut app, 200, 50).join("\n");
        assert!(s.contains("--comment-out"), "{s}");
        assert!(s.contains(&comment.display().to_string()), "{s}");
        assert!(!s.contains("fix the settings first"), "{s}");
        app.launch(launch::list::checked_now(&d, &app.ctx));
        app.wait_jobs();
        assert_eq!(app.titles(), vec!["Home", "Run"], "{:?}", app.note());
        let line = context_line(&mut app);
        if write {
            assert_eq!(std::fs::read_to_string(&comment).unwrap(), "comment\n");
            assert!(
                line.contains(&format!("Pull-request comment: {}", comment.display())),
                "{line}"
            );
        } else {
            assert!(!comment.exists(), "no comment was written");
            assert!(
                line.contains("No pull-request comment was written"),
                "{line}"
            );
        }
    }
}

// Back from the Review of a check: the settings never hold the Review's
// list file (it is the Review's own and has no file yet).
#[test]
fn back_to_the_settings_drops_the_list_path() {
    let Some((_fx, ctx)) = fixture_or_skip("back_to_the_settings_drops_the_list_path") else {
        return;
    };
    let d = check_draft(
        recipe_ids::CHECK_UNCOMMITTED,
        FileSet::Uncommitted,
        &[b"a.js"],
    );
    let mut app = home(ctx);
    let form = super::screens::form::FormScreen::new(d.clone(), &app.ctx);
    app.push(Box::new(form));
    let r = super::screens::review::ReviewScreen::new(d, &app.ctx).opened_from_form();
    app.push(Box::new(r));
    app.wait_jobs();
    assert!(
        render(&mut app, 200, 50)
            .join("\n")
            .contains("cache/lists/check-uncommitted.")
    );
    app.handle_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Esc,
        crossterm::event::KeyModifiers::NONE,
    ));
    assert_eq!(app.titles().last().unwrap(), "Settings");
    let s = render(&mut app, 200, 50).join("\n");
    assert!(!s.contains("cache/lists/"), "{s}");
}

fn key(app: &mut App, code: crossterm::event::KeyCode) {
    app.handle_key(crossterm::event::KeyEvent::new(
        code,
        crossterm::event::KeyModifiers::NONE,
    ));
}

/// The Review of a draft opened from its settings form, with the focus
/// moved to Run.
fn review_on_run(app: &mut App, d: Draft) {
    let form = super::screens::form::FormScreen::new(d.clone(), &app.ctx);
    app.push(Box::new(form));
    let r = super::screens::review::ReviewScreen::new(d, &app.ctx).opened_from_form();
    app.push(Box::new(r));
    app.wait_jobs();
    key(app, crossterm::event::KeyCode::Right);
    let line = context_line(app);
    assert!(line.contains("enter starts"), "{line}");
}

/// DESIGN.md §6 Confirmation after a refusal: the focus is back on the
/// safe button, so the next enter goes back to the settings and starts
/// nothing.
fn next_enter_starts_nothing(app: &mut App, fx: &Fx) {
    assert_eq!(app.titles().last().unwrap(), "Review");
    assert!(app.note().is_some(), "no refusal was shown");
    let log = fx.root.join("bin/log");
    let before = std::fs::read_to_string(&log).ok();
    key(app, crossterm::event::KeyCode::Enter);
    app.wait_jobs();
    assert_eq!(app.titles().last().unwrap(), "Settings", "{:?}", app.note());
    assert_eq!(
        std::fs::read_to_string(&log).ok(),
        before,
        "deepsec was started"
    );
}

// D1 (final gate): after the launch refuses because the file set changed,
// the Review shows the new list and the focus is no longer on Run, so a
// second enter does not start the paid run on the unconfirmed list.
#[test]
fn a_changed_set_puts_the_focus_back_on_the_safe_button() {
    let Some((fx, ctx)) = fixture_or_skip("a_changed_set_puts_the_focus_back_on_the_safe_button")
    else {
        return;
    };
    change(&fx);
    let d = check_draft(
        recipe_ids::CHECK_UNCOMMITTED,
        FileSet::Uncommitted,
        &[b"a.js", b"c.js"],
    );
    let mut app = home(ctx);
    review_on_run(&mut app, d);
    std::fs::write(fx.repo.join("d.js"), "d\n").unwrap();
    key(&mut app, crossterm::event::KeyCode::Enter);
    app.wait_jobs();
    let note = app.note().expect("a refusal").text.clone();
    assert!(note.contains("1 file added"), "{note}");
    assert!(render(&mut app, 120, 36).join("\n").contains("3 to read"));
    next_enter_starts_nothing(&mut app, &fx);
}

// D1: the same after a list refused at the launch (git hints turned off
// after the Review opened) and after a start that failed.
#[test]
fn a_refused_list_or_a_failed_start_puts_the_focus_back_on_the_safe_button() {
    for case in ["hints off", "start failed"] {
        let Some((fx, ctx)) = fixture_or_skip(
            "a_refused_list_or_a_failed_start_puts_the_focus_back_on_the_safe_button",
        ) else {
            return;
        };
        change(&fx);
        let d = check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js", b"c.js"],
        );
        let mut app = home(ctx);
        review_on_run(&mut app, d);
        let program = fx.root.join("bin/deepsec");
        if case == "hints off" {
            super::guidance::set_trust(&fx.root.join("config"), &fx.repo, false).unwrap();
        } else {
            crate::testprog::write_program(&program, "#!/nonexistent/interpreter\n");
        }
        key(&mut app, crossterm::event::KeyCode::Enter);
        app.wait_jobs();
        app.tick();
        assert!(app.note().is_some(), "{case}: no refusal");
        // The cause is gone again: only the focus keeps the next enter safe.
        super::guidance::set_trust(&fx.root.join("config"), &fx.repo, true).unwrap();
        crate::testprog::write_program(&program, FAKE);
        next_enter_starts_nothing(&mut app, &fx);
    }
}

// D1: a free command (focus starts on Run) refused at the launch, here the
// export recipe's folder holding a file the export did not write.
#[test]
fn a_refused_free_run_puts_the_focus_back_on_the_safe_button() {
    let Some((fx, ctx)) =
        fixture_or_skip("a_refused_free_run_puts_the_focus_back_on_the_safe_button")
    else {
        return;
    };
    let out = fx.root.join("reports/findings-md");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("README.txt"), "mine").unwrap();
    let d = export_draft(&out);
    let mut app = home(ctx);
    let form = super::screens::form::FormScreen::new(d.clone(), &app.ctx);
    app.push(Box::new(form));
    let r = super::screens::review::ReviewScreen::new(d, &app.ctx).opened_from_form();
    app.push(Box::new(r));
    app.wait_jobs();
    let line = context_line(&mut app);
    assert!(line.contains("enter starts the run"), "{line}");
    key(&mut app, crossterm::event::KeyCode::Enter);
    let note = app.note().expect("a refusal").text.clone();
    assert!(note.contains("README.txt"), "{note}");
    std::fs::remove_file(out.join("README.txt")).unwrap();
    next_enter_starts_nothing(&mut app, &fx);
}

/// Enter held down as a terminal sends it without the kitty protocol: a
/// press, then after a repeat delay of 500 ms one press every 30 ms, with
/// the event loop's work between them (App::tick_held every 10 ms, the
/// background results). Panics when an event would start or print
/// anything.
fn hold_enter(app: &mut App, repeats: u64) {
    use std::time::{Duration, Instant};
    let t0 = Instant::now();
    let ms = |m: u64| t0 + Duration::from_millis(m);
    let enter = crossterm::event::Event::Key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Enter,
        crossterm::event::KeyModifiers::NONE,
    ));
    let ok = |o: Outcome, what: &str| {
        assert!(matches!(o, Outcome::Continue), "{what}: {o:?}");
    };
    let mut times = vec![0];
    times.extend((0..repeats).map(|i| 500 + i * 30));
    let end = times.last().unwrap() + 1000;
    times.push(end);
    let mut clock = 0;
    for (i, at) in times.iter().enumerate() {
        while clock + 10 <= *at {
            clock += 10;
            ok(app.tick_held(ms(clock)), "a waiting enter");
            ok(app.wait_jobs(), "a background result");
        }
        clock = *at;
        if *at != end {
            ok(
                app.handle_event_at(enter.clone(), ms(*at)),
                &format!("enter {i}"),
            );
            ok(app.wait_jobs(), "a background result");
        }
    }
}

/// After a held enter: nothing started, git hints as they were, and at
/// most the one screen the first press opens.
fn held_did_one_step(app: &mut App, fx: &Fx, depth: usize, trusted: bool, what: &str) {
    assert!(
        !fx.root.join("bin/log").exists(),
        "{what}: deepsec was started: {:?}",
        app.titles()
    );
    assert!(
        app.depth() <= depth + 1,
        "{what}: walked on to {:?}",
        app.titles()
    );
    let now = crate::trust::TrustStore::new(&fx.root.join("config"))
        .is_trusted(&fx.repo)
        .unwrap();
    assert_eq!(now, trusted, "{what}: git hints changed");
}

// Final gate item 3: from Home, from each recipe on the recipes screen,
// from the hints list and from the trust dialog, enter held down (200
// repeats) starts no command, paid or not, never turns git hints on, and
// stops at the first screen it opens.
#[test]
fn held_enter_starts_nothing_anywhere() {
    let Some((fx, ctx)) = fixture_or_skip("held_enter_starts_nothing_anywhere") else {
        return;
    };
    change(&fx);
    let mut app = home(ctx);
    hold_enter(&mut app, 200);
    held_did_one_step(&mut app, &fx, 1, true, "Home");

    let listed = crate::deepsec::recipes()
        .iter()
        .filter(|r| r.listed)
        .count();
    assert!(listed > 3);
    for i in 0..listed {
        let ctx = std::mem::replace(&mut app.ctx, crate::app::ctx::Ctx::for_tests());
        app = home(ctx);
        app.push(Box::new(super::screens::recipes::RecipesScreen::new(
            &app.ctx,
        )));
        app.wait_jobs();
        key(&mut app, crossterm::event::KeyCode::Char('g'));
        for _ in 0..i {
            key(&mut app, crossterm::event::KeyCode::Down);
        }
        let depth = app.depth();
        hold_enter(&mut app, 200);
        held_did_one_step(&mut app, &fx, depth, true, &format!("recipe {i}"));
    }

    let ctx = std::mem::replace(&mut app.ctx, crate::app::ctx::Ctx::for_tests());
    app = home(ctx);
    press(&mut app, 'm');
    app.wait_jobs();
    assert_eq!(app.titles().last().unwrap(), "Hints");
    hold_enter(&mut app, 200);
    held_did_one_step(&mut app, &fx, 2, true, "hints list");

    super::guidance::set_trust(&fx.root.join("config"), &fx.repo, false).unwrap();
    let ctx = std::mem::replace(&mut app.ctx, crate::app::ctx::Ctx::for_tests());
    app = home(ctx);
    press(&mut app, 't');
    app.wait_jobs();
    let depth = app.depth();
    assert_eq!(depth, 2, "{:?}", app.titles());
    hold_enter(&mut app, 200);
    // The dialog closes, and the held key stops on the screen under it.
    assert_eq!(app.depth(), 1, "{:?}", app.titles());
    held_did_one_step(&mut app, &fx, depth, false, "trust dialog");
}

// D3 (final gate): a refusal longer than the 3 rows of the context line at
// 80x24 pages ("any key shows more") instead of ending in a cut word; the
// keys that show the next rows do nothing else, and the whole reason is
// read on the way.
#[test]
fn a_long_refusal_pages_at_80_columns() {
    let Some((fx, ctx)) = fixture_or_skip("a_long_refusal_pages_at_80_columns") else {
        return;
    };
    let out = fx
        .root
        .join("reports/a-rather-long-folder-name-for-the-export/findings-md");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("README.txt"), "mine").unwrap();
    let d = export_draft(&out);
    let mut app = home(ctx);
    let form = super::screens::form::FormScreen::new(d.clone(), &app.ctx);
    app.push(Box::new(form));
    let r = super::screens::review::ReviewScreen::new(d, &app.ctx).opened_from_form();
    app.push(Box::new(r));
    app.wait_jobs();
    key(&mut app, crossterm::event::KeyCode::Enter);
    let mut seen = String::new();
    for _ in 0..10 {
        let rows = render(&mut app, 80, 24);
        let context = rows[rows.len() - 4..rows.len() - 1].join(" ");
        seen.push_str(&context);
        seen.push(' ');
        if !context.contains("any key shows more") {
            break;
        }
        key(&mut app, crossterm::event::KeyCode::Enter);
        assert_eq!(app.titles().last().unwrap(), "Review");
    }
    let words: String = seen.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        words.contains("Choose an empty or new folder. Nothing was started."),
        "{words}"
    );
    std::fs::remove_file(out.join("README.txt")).unwrap();
    next_enter_starts_nothing(&mut app, &fx);
}
