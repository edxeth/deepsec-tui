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
  if [ "$prev" = "--out" ] && [ -e "$bin/md-dir-cleanup" ]; then
    # writeMdDir's stale-file cleanup (cli.mjs 74316-74340), links followed.
    for sev in CRITICAL HIGH HIGH_BUG MEDIUM BUG LOW; do
      d="$a/$sev"
      [ -e "$d" ] || continue
      for f in "$d"/*.md; do [ -f "$f" ] && [ ! -L "$f" ] && rm -- "$f"; done
    done
  fi
  if [ "$prev" = "--out" ] && [ -e "$bin/write-export" ]; then
    cat "$a/.gitignore" > "$bin/marker-seen" 2>/dev/null
    mkdir -p "$a/HIGH" && printf '# x\n' > "$a/HIGH/web-store-xss-0123456789.md"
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

/// The terminal's events at their own times (tests inject the time, they
/// do not sleep): each event at t0 + ms, with the background results
/// delivered after each one. Panics when an event would start or print
/// anything.
fn events_at(app: &mut App, t0: std::time::Instant, events: &[(u64, crossterm::event::Event)]) {
    for (i, (at, ev)) in events.iter().enumerate() {
        let o = app.handle_event_at(ev.clone(), t0 + std::time::Duration::from_millis(*at));
        assert!(matches!(o, Outcome::Continue), "event {i}: {o:?}");
        let o = app.wait_jobs();
        assert!(matches!(o, Outcome::Continue), "a background result: {o:?}");
    }
}

fn enter_event() -> crossterm::event::Event {
    crossterm::event::Event::Key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Enter,
        crossterm::event::KeyModifiers::NONE,
    ))
}

/// A moment after the view on screen now has been there for longer than
/// the pause, so that the next enter acts.
fn settled(app: &mut App) -> std::time::Instant {
    app.wait_jobs();
    std::time::Instant::now() + super::enter_pause::PAUSE + std::time::Duration::from_millis(100)
}

/// Enter held down as a terminal sends it without the kitty protocol: a
/// press, then after the repeat delay `delay` ms one press every 30 ms.
/// Returns the screens after the first press acted.
fn hold_enter(app: &mut App, delay: u64, repeats: u64) -> Vec<String> {
    let t0 = settled(app);
    events_at(app, t0, &[(0, enter_event())]);
    let first = app.titles();
    let stream: Vec<_> = (0..repeats)
        .map(|i| (delay + i * 30, enter_event()))
        .collect();
    events_at(app, t0, &stream);
    first
}

/// After a held enter: nothing started, git hints as they were, and the
/// screens are the ones the first press led to (a held enter stops at the
/// first view it opens).
fn held_did_one_step(app: &mut App, fx: &Fx, first: &[String], trusted: bool, what: &str) {
    assert!(
        !fx.root.join("bin/log").exists(),
        "{what}: deepsec was started: {:?}",
        app.titles()
    );
    assert_eq!(app.titles(), first, "{what}: walked on");
    let now = crate::trust::TrustStore::new(&fx.root.join("config"))
        .is_trusted(&fx.repo)
        .unwrap();
    assert_eq!(now, trusted, "{what}: git hints changed");
}

/// Realistic first-repeat delays (ms).
const DELAYS: [u64; 3] = [250, 400, 500];

// Final gate item 3, with the rule of DESIGN.md §5 "Enter after a new
// view": from Home, from each recipe on the recipes screen, from the hints
// list and from the trust dialog, enter held down (first repeat after 250
// to 500 ms, then one every 30 ms) starts no command, paid or not, never
// turns git hints on, and stops at the first screen it opens.
#[test]
fn held_enter_starts_nothing_anywhere() {
    let Some((fx, ctx)) = fixture_or_skip("held_enter_starts_nothing_anywhere") else {
        return;
    };
    change(&fx);
    let mut app = home(ctx);
    for delay in DELAYS {
        let ctx = std::mem::replace(&mut app.ctx, crate::app::ctx::Ctx::for_tests());
        app = home(ctx);
        let first = hold_enter(&mut app, delay, 100);
        assert_eq!(first.len(), 2, "the first press acts: {first:?}");
        held_did_one_step(&mut app, &fx, &first, true, &format!("Home {delay}"));
    }

    let listed = crate::deepsec::recipes()
        .iter()
        .filter(|r| r.listed)
        .count();
    assert!(listed > 3);
    for i in 0..listed {
        for delay in DELAYS {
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
            let first = hold_enter(&mut app, delay, 100);
            held_did_one_step(&mut app, &fx, &first, true, &format!("recipe {i} {delay}"));
        }
    }

    for delay in DELAYS {
        let ctx = std::mem::replace(&mut app.ctx, crate::app::ctx::Ctx::for_tests());
        app = home(ctx);
        press(&mut app, 'm');
        app.wait_jobs();
        assert_eq!(app.titles().last().unwrap(), "Hints");
        let first = hold_enter(&mut app, delay, 100);
        held_did_one_step(&mut app, &fx, &first, true, &format!("hints list {delay}"));
    }

    super::guidance::set_trust(&fx.root.join("config"), &fx.repo, false).unwrap();
    for delay in DELAYS {
        let ctx = std::mem::replace(&mut app.ctx, crate::app::ctx::Ctx::for_tests());
        app = home(ctx);
        press(&mut app, 't');
        app.wait_jobs();
        assert_eq!(app.depth(), 2, "{:?}", app.titles());
        let first = hold_enter(&mut app, delay, 100);
        // The dialog closes, and the held key stops on the screen under it.
        assert_eq!(first.len(), 1, "{first:?}");
        held_did_one_step(
            &mut app,
            &fx,
            &first,
            false,
            &format!("trust dialog {delay}"),
        );
    }
}

// DESIGN.md §5 "Enter after a new view": two deliberate presses 100 ms
// apart on the same view both act (the Advanced row of a settings form
// opens, then closes: neither opens a view).
#[test]
fn two_quick_enters_on_one_view_both_act() {
    let (_fx, ctx) = fixture();
    let mut app = home(ctx);
    let form = super::screens::form::FormScreen::new(Draft::new(CommandId::Process), &app.ctx);
    app.push(Box::new(form));
    key(&mut app, crossterm::event::KeyCode::End);
    key(&mut app, crossterm::event::KeyCode::Up);
    let closed = render(&mut app, 120, 36);
    let t0 = settled(&mut app);
    events_at(&mut app, t0, &[(0, enter_event())]);
    let open = render(&mut app, 120, 36);
    assert_ne!(open, closed, "the first enter opened the advanced settings");
    events_at(&mut app, t0, &[(100, enter_event())]);
    assert_eq!(
        render(&mut app, 120, 36),
        closed,
        "the second enter closed them"
    );
}

// DESIGN.md §5 "Enter after a new view": a single enter acts during the
// call that hands it over (no later tick), and right after a new view
// only enter waits: other keys act at once.
#[test]
fn a_single_enter_is_never_delayed() {
    let (_fx, ctx) = fixture();
    let mut app = home(ctx);
    let t0 = settled(&mut app);
    events_at(&mut app, t0, &[(0, enter_event())]);
    assert_eq!(app.depth(), 2, "{:?}", app.titles());
    // The new view: enter is ignored, esc acts at once.
    events_at(&mut app, t0, &[(50, enter_event())]);
    assert_eq!(app.depth(), 2, "{:?}", app.titles());
    let esc = crossterm::event::Event::Key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Esc,
        crossterm::event::KeyModifiers::NONE,
    ));
    events_at(&mut app, t0, &[(100, esc)]);
    assert_eq!(app.depth(), 1, "{:?}", app.titles());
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

// DESIGN.md §6 Glossary: the hints list explains the word its selected row
// shows on the context line, and its help lists the words of the advice in
// the glossary's sentences.
#[test]
fn the_hints_list_explains_its_words() {
    let Some((fx, ctx)) = fixture_or_skip("the_hints_list_explains_its_words") else {
        return;
    };
    change(&fx);
    let mut app = home(ctx);
    press(&mut app, 'm');
    app.wait_jobs();
    let mut seen = Vec::new();
    for _ in 0..12 {
        let line = context_line(&mut app);
        if let Some(term) =
            crate::glossary::first_in(&line.replace(&crate::glossary::REVIEWED.line(), ""))
        {
            seen.push(term.words);
            assert!(line.contains(&term.line()), "{line}");
        }
        key(&mut app, crossterm::event::KeyCode::Down);
    }
    assert!(!seen.is_empty(), "no row showed a glossary word");
    press(&mut app, '?');
    let help = render(&mut app, 100, 200).join(" ").replace('┃', " ");
    let help: String = help.split_whitespace().collect::<Vec<_>>().join(" ");
    for term in crate::glossary::ADVICE {
        assert!(help.contains(&term.line()), "{} not in help", term.words);
    }
}

/// The fixture's repository with a linked worktree `<root>/wt` on branch
/// fix, and one whose folder is gone (`<root>/gone`).
fn with_worktrees(fx: &Fx) -> PathBuf {
    let wt = fx.root.join("wt");
    git(
        &fx.repo,
        &["worktree", "add", "-q", "-b", "fix", wt.to_str().unwrap()],
    );
    git(&fx.repo, &["worktree", "add", "-q", "--detach", "../gone"]);
    std::fs::remove_dir_all(fx.root.join("gone")).unwrap();
    wt
}

// Recipe "Send findings to a worktree": every worktree git registered is
// listed; offered are those other than the checkout of the code folder
// (it holds the workspace), and not one git calls prunable; each refusal
// says why.
#[test]
fn worktrees_are_offered_except_the_workspace_checkout() {
    let Some((fx, ctx)) = fixture_or_skip("worktrees_are_offered_except_the_workspace_checkout")
    else {
        return;
    };
    let wt = with_worktrees(&fx);
    let list = launch::worktree::offers(&super::guidance::Request::new(&ctx, 0)).unwrap();
    let paths: Vec<&Path> = list.iter().map(|o| o.path.as_path()).collect();
    // The main worktree first, then by path.
    assert_eq!(paths, [fx.repo.as_path(), &fx.root.join("gone"), &wt]);
    assert!(
        list[0]
            .refused
            .as_deref()
            .is_some_and(|w| w.contains("code folder")),
        "{list:?}"
    );
    assert!(
        list[1]
            .refused
            .as_deref()
            .is_some_and(|w| w.contains("pruned")),
        "{list:?}"
    );
    assert_eq!(list[2].refused, None);
    assert_eq!(list[2].branch, "fix");
}

// Without git hints for the code folder no git runs: the listing says
// they are off and names the key that turns them on; the recipe offers
// nothing and its launch is refused.
#[test]
fn worktrees_need_git_hints() {
    let Some((fx, ctx)) = fixture_or_skip("worktrees_need_git_hints") else {
        return;
    };
    let wt = with_worktrees(&fx);
    let d = super::screens::recipes::worktree_draft(&wt, &ctx).unwrap();
    super::guidance::set_trust(&fx.root.join("config"), &fx.repo, false).unwrap();
    let e = launch::worktree::offers(&super::guidance::Request::new(&ctx, 0)).unwrap_err();
    assert!(
        e.contains("git hints are off") && e.contains("t on Home"),
        "{e}"
    );
    let e = launch::prepare(&d, &ctx).unwrap_err().to_string();
    assert!(e.contains("git hints are off"), "{e}");
    assert!(!wt.join(".deepsec-findings").exists());
}

// The target folder is the tool's own: a link there (never followed),
// a file, or a folder without the tool's .gitignore refuses the launch and
// writes nothing; a worktree removed since the Review is refused too.
#[test]
fn a_linked_or_foreign_target_folder_is_refused() {
    let Some((fx, ctx)) = fixture_or_skip("a_linked_or_foreign_target_folder_is_refused") else {
        return;
    };
    let wt = with_worktrees(&fx);
    let d = super::screens::recipes::worktree_draft(&wt, &ctx).unwrap();
    let target = wt.join(".deepsec-findings");
    let elsewhere = fx.root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &target).unwrap();
    let e = launch::prepare(&d, &ctx).unwrap_err().to_string();
    assert!(
        e.contains("symbolic link") && e.contains("Nothing was started"),
        "{e}"
    );
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    std::fs::remove_file(&target).unwrap();
    std::fs::write(&target, "x").unwrap();
    let e = launch::prepare(&d, &ctx).unwrap_err().to_string();
    assert!(e.contains("not a folder"), "{e}");
    std::fs::remove_file(&target).unwrap();
    std::fs::create_dir(&target).unwrap();
    let e = launch::prepare(&d, &ctx).unwrap_err().to_string();
    assert!(e.contains("without its own .gitignore"), "{e}");
    std::fs::write(target.join(".gitignore"), "*.md\n").unwrap();
    let e = launch::prepare(&d, &ctx).unwrap_err().to_string();
    assert!(e.contains("did not write"), "{e}");
    std::fs::write(target.join(".gitignore"), "*\n").unwrap();
    launch::prepare(&d, &ctx).unwrap();
    // Gone from git since the Review.
    git(
        &fx.repo,
        &["worktree", "remove", "--force", wt.to_str().unwrap()],
    );
    let e = launch::prepare(&d, &ctx).unwrap_err().to_string();
    assert!(e.contains("no longer a worktree"), "{e}");
}

// The launch writes <worktree>/.deepsec-findings/.gitignore holding * before
// deepsec runs, then runs export --format md-dir --min-severity MEDIUM (the
// recipe's default: medium and up, the minor bugs left out) --out <that
// folder> --project-id <id>; git status in the worktree stays clean afterwards.
#[test]
fn findings_go_to_the_worktree_and_git_ignores_them() {
    let Some((fx, ctx)) = fixture_or_skip("findings_go_to_the_worktree_and_git_ignores_them")
    else {
        return;
    };
    let wt = with_worktrees(&fx);
    std::fs::write(fx.root.join("bin/write-export"), "").unwrap();
    let d = super::screens::recipes::worktree_draft(&wt, &ctx).unwrap();
    let mut app = home(ctx);
    let o = app.launch(d);
    assert!(matches!(o, Outcome::Continue), "{o:?}");
    assert_eq!(app.titles(), vec!["Home", "Run"], "{:?}", app.note());
    app.wait_jobs();
    let log = std::fs::read_to_string(fx.root.join("bin/log")).unwrap();
    let target = wt.join(".deepsec-findings");
    assert!(
        log.contains(&format!(
            "argv: [export] [--format] [md-dir] [--project-id] [web-store] [--min-severity] [MEDIUM] [--out] [{}]\n",
            target.display()
        )),
        "{log}"
    );
    assert_eq!(
        std::fs::read_to_string(fx.root.join("bin/marker-seen")).unwrap(),
        "*\n"
    );
    assert!(target.join("HIGH/web-store-xss-0123456789.md").is_file());
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(&wt)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()
        .unwrap();
    assert!(status.status.success());
    assert_eq!(String::from_utf8_lossy(&status.stdout), "");
}

// Review F1: git names the git folder, not a work tree, as the main
// worktree of a repository with a separate git folder (and of a
// submodule). It is not offered, and the launch writes nothing in it; a
// worktree inside the deepsec workspace is not offered either.
#[test]
fn a_git_folder_named_as_a_worktree_is_not_offered() {
    let Some((fx, ctx)) = fixture_or_skip("a_git_folder_named_as_a_worktree_is_not_offered") else {
        return;
    };
    let sep = fx.root.join("sep.git");
    git(
        &fx.repo,
        &["init", "-q", "--separate-git-dir", sep.to_str().unwrap()],
    );
    super::guidance::set_trust(&fx.root.join("config"), &fx.repo, true).unwrap();
    let wt = fx.root.join("wt");
    git(
        &fx.repo,
        &["worktree", "add", "-q", "-b", "fix", wt.to_str().unwrap()],
    );
    let inside = fx.repo.join(".deepsec/data/wt");
    git(
        &fx.repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            inside.to_str().unwrap(),
        ],
    );
    let list = launch::worktree::offers(&super::guidance::Request::new(&ctx, 0)).unwrap();
    let find = |p: &Path| {
        list.iter()
            .find(|o| o.path == p)
            .unwrap_or_else(|| panic!("{p:?} in {list:?}"))
    };
    assert!(
        find(&sep)
            .refused
            .as_deref()
            .is_some_and(|w| w.contains("git folder")),
        "{list:?}"
    );
    assert!(
        find(&inside)
            .refused
            .as_deref()
            .is_some_and(|w| w.contains("workspace")),
        "{list:?}"
    );
    assert_eq!(find(&wt).refused, None);
    let d = super::screens::recipes::worktree_draft(&sep, &ctx).unwrap();
    let e = launch::prepare(&d, &ctx).unwrap_err().to_string();
    assert!(
        e.contains("git folder") && e.contains("Nothing was started"),
        "{e}"
    );
    assert!(!sep.join(".deepsec-findings").exists());
}

// Review F2: an existing .deepsec-findings is the tool's only when it holds
// its .gitignore and the export's own severity folders of export files, none
// a link. A branch that commits the marker and a severity folder linked
// outside is refused, so the export's stale-file cleanup deletes nothing
// outside the folder; a folder of an earlier export is kept.
#[test]
fn an_existing_folder_with_a_linked_severity_folder_is_refused() {
    let Some((fx, ctx)) =
        fixture_or_skip("an_existing_folder_with_a_linked_severity_folder_is_refused")
    else {
        return;
    };
    let wt = with_worktrees(&fx);
    let target = wt.join(".deepsec-findings");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join(".gitignore"), "*\n").unwrap();
    std::os::unix::fs::symlink("..", target.join("HIGH")).unwrap();
    git(
        &wt,
        &[
            "add",
            "-f",
            ".deepsec-findings/.gitignore",
            ".deepsec-findings/HIGH",
        ],
    );
    git(&wt, &["commit", "-q", "-m", "plant"]);
    std::fs::write(wt.join("NOTES.md"), "mine\n").unwrap();
    std::fs::write(fx.root.join("bin/md-dir-cleanup"), "").unwrap();
    let d = super::screens::recipes::worktree_draft(&wt, &ctx).unwrap();
    let mut app = home(ctx);
    app.launch(d.clone());
    app.wait_jobs();
    assert!(wt.join("NOTES.md").exists(), "the export deleted NOTES.md");
    assert_eq!(app.titles(), vec!["Home"], "the launch was not refused");
    let ctx = &app.ctx;
    let e = launch::prepare(&d, ctx).unwrap_err().to_string();
    assert!(
        e.contains("HIGH") && e.contains("Nothing was started"),
        "{e}"
    );
    // Another file there is named too; an earlier export is the tool's.
    std::fs::remove_file(target.join("HIGH")).unwrap();
    std::fs::write(target.join("notes.txt"), "x").unwrap();
    let e = launch::prepare(&d, ctx).unwrap_err().to_string();
    assert!(e.contains("notes.txt"), "{e}");
    std::fs::remove_file(target.join("notes.txt")).unwrap();
    std::fs::create_dir(target.join("HIGH")).unwrap();
    std::fs::write(target.join("HIGH/web-store-xss-0123456789.md"), "# x\n").unwrap();
    launch::prepare(&d, ctx).unwrap();
}
