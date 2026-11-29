//! Tests of Home's top block, its guidance updates and the trust dialog.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::*;
use crate::advice::{Advice, Answer, Reminder, Step};
use crate::app::App;
use crate::app::guidance::FileSets;
use crate::app::screens::ProjectChosen;
use crate::workspace::Workspace;

const POISON: &str = "\u{1b}[31m\u{9b}\u{202e}";

fn ctx_with(root: &str) -> Ctx {
    let mut ctx = Ctx::for_tests();
    ctx.workspace = Some(Workspace {
        dir: PathBuf::from("/ws"),
        config_file: None,
        data_root: PathBuf::from("/ws/data"),
    });
    ctx.project = Some("app".into());
    ctx.projects = vec![ProjectSummary {
        id: "app".into(),
        root_path: Some(PathBuf::from(root)),
        created_at: None,
        github_url: None,
        has_project_json: true,
        declared_in_config: true,
        file_record_count: 0,
        run_count: 0,
    }];
    ctx
}

fn reminder(id: &'static str, words: &str, count: Option<usize>) -> Reminder {
    Reminder {
        id,
        words: words.to_string(),
        count,
        costs_money: count.is_some(),
        answer: Answer::Recipe("check-uncommitted"),
    }
}

/// A guidance with a paid next step and these reminders.
fn guidance(git: GitHints, reminders: Vec<Reminder>, project: &str) -> Guidance {
    Guidance {
        advice: Advice {
            next: Some(Step {
                id: advice::STEP_PROCESS_ERRORS,
                words: "3 files failed in an earlier AI review: review them again".into(),
                costs_money: true,
                answer: Answer::Recipe("process-errors"),
            }),
            reminders,
        },
        files: FileSets::default(),
        at: SystemTime::now(),
        project: Some(project.into()),
        root: Some(PathBuf::from("/code")),
        repo: None,
        git,
        stamp: Default::default(),
    }
}

fn three_reminders() -> Vec<Reminder> {
    let long = format!("{POISON}-{}", "a-very-long-branch-name/".repeat(6));
    vec![
        reminder(
            advice::REMINDER_UNCOMMITTED,
            "12 files changed, not committed (5 staged, 4 unstaged, 3 new): 4 not reviewed in their current version",
            Some(4),
        ),
        reminder(
            advice::REMINDER_UNPUSHED,
            &format!(
                "3 commits ahead of your copy of origin/{long}, 6 files changed: 2 not reviewed in their current version"
            ),
            Some(2),
        ),
        reminder(
            advice::REMINDER_BRANCH,
            &format!(
                "This branch is 4 commits ahead of your copy of origin/main, 8 files changed: 1 not reviewed in its current version {POISON}"
            ),
            Some(1),
        ),
    ]
}

fn home_with(g: Guidance) -> HomeScreen {
    let mut h = HomeScreen::new();
    let _ = h.gather.next(&Ctx::for_tests());
    assert!(h.take_update(Update {
        generation: 1,
        guidance: g,
    }));
    h
}

/// Home's body drawn alone, as rows.
fn body(h: &mut HomeScreen, ctx: &Ctx, w: u16, rows: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, rows)).unwrap();
    t.draw(|f| h.draw(f, f.area(), ctx)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..rows)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect()
}

fn long_root() -> String {
    format!(
        "/srv/{}/checkout-{POISON}/end",
        "a-rather-long-folder-name/".repeat(8)
    )
}

// The 80x24 rule (module docs): the block shows the next step first (with
// the cost mark and its key), then the reminders in order; when they do not fit in four rows
// the last row says how many more there are with m; the code folder is the first to go.
#[test]
fn top_block_order_and_overflow() {
    let ctx = ctx_with(&long_root());
    let mut h = home_with(guidance(GitHints::Read, three_reminders(), "app"));
    let lines = h.top_lines(&ctx, 4);
    let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(lines.len(), 4, "{texts:?}");
    assert!(texts[0].starts_with("Next: 3 files failed"), "{texts:?}");
    assert_eq!(lines[0].mark, Mark::Cost);
    assert_eq!(lines[0].hint.as_ref().unwrap().key, KeyId::NextStep);
    assert!(texts[1].starts_with("12 files changed"), "{texts:?}");
    assert!(texts[2].starts_with("3 commits ahead"), "{texts:?}");
    assert_eq!(texts[3], "2 more lines");
    assert_eq!(lines[3].hint.as_ref().unwrap().key, KeyId::AllHints);
    // Unlimited, the order goes on: the last reminder, then the folder.
    let all = h.all_top_lines(&ctx);
    assert!(all[3].text.starts_with("This branch is"));
    assert!(all[4].text.starts_with("Code folder"));
    // At 80x24 (a 21-row body) the four rows stay and the selected row
    // is in view, even the last one.
    for _ in 0..30 {
        h.on_key(
            KeyId::Move,
            &KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            &ctx,
        );
    }
    let rows = body(&mut h, &ctx, 80, 21);
    assert!(rows[0].contains("Next: 3 files failed"), "{rows:#?}");
    assert!(
        rows[3].contains("2 more lines") && rows[3].contains("m all hints"),
        "{rows:#?}"
    );
    assert!(rows.iter().any(|r| r.contains("metrics")), "{rows:#?}");
    // A short body gives up top rows, never the next step.
    // (The list keeps six rows inside its box.)
    assert_eq!(HomeScreen::top_rows(12), 4);
    assert_eq!(HomeScreen::top_rows(10), 2);
    assert_eq!(HomeScreen::top_rows(9), 1);
    let rows = body(&mut h, &ctx, 80, 10);
    assert!(rows[0].contains("Next: "), "{rows:#?}");
    assert!(rows[1].contains("4 more lines"), "{rows:#?}");
}

// While git facts load one line says so; when hints are off one line offers
// them with a key; nothing offers git hints without a code folder.
#[test]
fn loading_and_offer_lines() {
    let ctx = ctx_with("/code");
    let h = home_with(guidance(GitHints::Loading, Vec::new(), "app"));
    let t: Vec<String> = h
        .all_top_lines(&ctx)
        .iter()
        .map(|l| l.text.to_string())
        .collect();
    assert!(t[1].starts_with("Reading git"), "{t:?}");
    // t turns hints off while they load too (its help says on or off).
    assert!(h.keys().contains(&KeyId::GitHints));
    let off = vec![reminder(
        advice::REMINDER_GIT_HINTS_OFF,
        "Git hints are off for this project: turn them on to see changes deepsec has not reviewed",
        None,
    )];
    let mut h = home_with(guidance(GitHints::Off, off, "app"));
    let lines = h.all_top_lines(&ctx);
    assert_eq!(lines[1].hint.as_ref().unwrap().key, KeyId::GitHints);
    assert!(h.keys().contains(&KeyId::GitHints));
    let rows = body(&mut h, &ctx, 120, 33);
    assert!(rows[1].contains("t turn on"), "{rows:#?}");
}

// A later result for an older request is dropped: after the project changes,
// the update gathered for the old project does not reach the block.
#[test]
fn stale_update_is_dropped_when_the_project_changes() {
    let mut ctx = ctx_with("/code");
    ctx.projects.push(ProjectSummary {
        id: "other".into(),
        ..ctx.projects[0].clone()
    });
    let mut h = HomeScreen::new();
    let _ = h.on_enter(&ctx);
    let old = h.gather.generation();
    let _ = h.on_return(Box::new(ProjectChosen("other".into())), &ctx);
    assert!(h.gather.generation() > old);
    let stale = Update {
        generation: old,
        guidance: guidance(GitHints::Off, Vec::new(), "app"),
    };
    let _ = h.on_message(Box::new(stale), &ctx);
    assert!(h.guidance().is_none(), "a stale update was shown");
    let fresh = Update {
        generation: h.gather.generation(),
        guidance: guidance(GitHints::Off, Vec::new(), "other"),
    };
    let _ = h.on_message(Box::new(fresh), &ctx);
    assert_eq!(h.guidance().unwrap().project.as_deref(), Some("other"));
}

fn press(app: &mut App, code: KeyCode, kind: KeyEventKind) {
    app.handle_key(KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind,
        state: KeyEventState::NONE,
    });
    app.wait_jobs();
}

fn trusted(ctx: &Ctx, root: &Path) -> bool {
    crate::trust::TrustStore::new(&ctx.presets_dir().unwrap())
        .is_trusted(root)
        .unwrap()
}

// The trust dialog names the folder and the repository, says what turning
// hints on does, starts on the safe choice, and Enter held down never turns hints on; only a
// move to the yes button and a fresh press stores trust.
#[test]
fn trust_dialog_starts_safe_and_held_enter_never_trusts() {
    let tmp = tempfile::tempdir().unwrap();
    let code = std::fs::canonicalize(tmp.path()).unwrap();
    let mut ctx = Ctx::for_tests();
    ctx.size = (80, 24);
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    let dialog = TrustDialog::new(&code);
    assert_eq!(dialog.focus(), 0);
    app.push(Box::new(dialog));
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let s: String = (0..24)
        .map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
        .collect();
    assert!(s.contains("Code folder") && s.contains("Repository"), "{s}");
    assert!(
        s.contains("read-only git commands") && s.contains("only do this for code you trust"),
        "{s}"
    );
    // Enter held down: a press, then repeats; the dialog closes on the safe
    // choice and the repeats reach Home, which never trusts.
    press(&mut app, KeyCode::Enter, KeyEventKind::Press);
    for _ in 0..5 {
        press(&mut app, KeyCode::Enter, KeyEventKind::Repeat);
    }
    assert!(!trusted(&app.ctx, &code));
    // On the yes button a held key's repeats are ignored.
    while app.depth() > 1 {
        press(&mut app, KeyCode::Esc, KeyEventKind::Press);
    }
    app.push(Box::new(TrustDialog::new(&code)));
    press(&mut app, KeyCode::Right, KeyEventKind::Press);
    for _ in 0..5 {
        press(&mut app, KeyCode::Enter, KeyEventKind::Repeat);
    }
    assert_eq!(app.titles(), vec!["Home", "Git hints"]);
    assert!(!trusted(&app.ctx, &code));
    press(&mut app, KeyCode::Enter, KeyEventKind::Press);
    assert_eq!(app.titles(), vec!["Home"]);
    assert!(trusted(&app.ctx, &code));
}

// The dialog shows the repository it found when it opened (and the
// shared git folder of a linked work tree); when another repository is in
// the folder at the moment the user confirms, nothing is stored and the
// note says so.
#[test]
fn trust_dialog_stores_only_what_it_showed() {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let code = base.join("code");
    let fake = |d: &Path| {
        std::fs::create_dir_all(d.join("objects")).unwrap();
        std::fs::create_dir_all(d.join("refs")).unwrap();
        std::fs::write(d.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    };
    fake(&code.join(".git"));
    let mut ctx = Ctx::for_tests();
    ctx.size = (80, 24);
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    app.push(Box::new(TrustDialog::new(&code)));
    // Replaced while the dialog is open.
    std::fs::rename(code.join(".git"), base.join("old.git")).unwrap();
    fake(&code.join(".git"));
    press(&mut app, KeyCode::Right, KeyEventKind::Press);
    press(&mut app, KeyCode::Enter, KeyEventKind::Press);
    assert_eq!(app.titles(), vec!["Home"]);
    assert!(!trusted(&app.ctx, &code));
    let note = app.note().map(|n| n.text.clone()).unwrap_or_default();
    assert!(note.contains("not the one shown"), "{note}");

    // A linked work tree: the shared git folder is shown too.
    let wt = base.join("wt");
    let private = base.join("main/.git/worktrees/wt");
    fake(&base.join("main/.git"));
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(private.join("HEAD"), "ref: refs/heads/side\n").unwrap();
    std::fs::write(private.join("commondir"), "../..\n").unwrap();
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join(".git"), format!("gitdir: {}\n", private.display())).unwrap();
    app.push(Box::new(TrustDialog::new(&wt)));
    let mut t = Terminal::new(TestBackend::new(100, 24)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let s: String = (0..24)
        .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
        .collect();
    assert!(s.contains("Shared with") && s.contains("main/.git"), "{s}");
}

fn screen_text(app: &mut App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
        .collect()
}

/// A Home over a code folder (an empty folder, no repository) of project
/// app, and the hints list pushed with guidance g for it.
fn hints_app(code: &Path, mut g: Guidance) -> App {
    let mut ctx = ctx_with(code.to_str().unwrap());
    ctx.size = (120, 30);
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    g.root = Some(code.to_path_buf());
    let h = HintsScreen::new(g, &app.ctx);
    app.push(Box::new(h));
    app
}

// Turning git hints off in the hints
// list reads the list again at once: the reminders computed from git go,
// and so does the "on" line.
#[test]
fn hints_list_refreshes_when_hints_go_off() {
    let tmp = tempfile::tempdir().unwrap();
    let code = std::fs::canonicalize(tmp.path()).unwrap();
    let mut app = hints_app(&code, guidance(GitHints::Read, three_reminders(), "app"));
    assert!(trusted_after(&mut app, &code, true));
    let s = screen_text(&mut app, 120, 30);
    assert!(
        s.contains("12 files changed") && s.contains("Git hints are on"),
        "{s}"
    );
    press(&mut app, KeyCode::Char('t'), KeyEventKind::Press);
    assert!(!trusted(&app.ctx, &code));
    let s = screen_text(&mut app, 120, 30);
    assert!(!s.contains("12 files changed"), "stale reminder: {s}");
    assert!(
        !s.contains("Git hints are on") && !s.contains("Reading git"),
        "{s}"
    );
}

// Turning git hints on from the hints list reads the list again:
// the "hints are off" reminder goes, and no loading line stays once the
// reading ended.
#[test]
fn hints_list_refreshes_when_hints_go_on() {
    let tmp = tempfile::tempdir().unwrap();
    let code = std::fs::canonicalize(tmp.path()).unwrap();
    let off = reminder(
        advice::REMINDER_GIT_HINTS_OFF,
        "Git hints are off for this project: turn them on",
        None,
    );
    let mut app = hints_app(&code, guidance(GitHints::Off, vec![off], "app"));
    press(&mut app, KeyCode::Char('t'), KeyEventKind::Press);
    assert_eq!(app.titles().last().map(String::as_str), Some("Git hints"));
    press(&mut app, KeyCode::Right, KeyEventKind::Press);
    press(&mut app, KeyCode::Enter, KeyEventKind::Press);
    assert!(trusted(&app.ctx, &code));
    let s = screen_text(&mut app, 120, 30);
    assert!(
        !s.contains("Git hints are off for this project"),
        "stale: {s}"
    );
    assert!(!s.contains("Reading git"), "{s}");
    assert!(s.contains("Git hints are on"), "{s}");
}

// Validation extra (a): on Home, t turns git hints off when they are on,
// as its help says.
#[test]
fn t_on_home_turns_hints_off_when_they_are_on() {
    let tmp = tempfile::tempdir().unwrap();
    let code = std::fs::canonicalize(tmp.path()).unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("data/app")).unwrap();
    let code = code.join("code");
    std::fs::create_dir_all(&code).unwrap();
    std::fs::write(
        ws.join("data/app/project.json"),
        format!(r#"{{"projectId":"app","rootPath":"{}"}}"#, code.display()),
    )
    .unwrap();
    let mut ctx = ctx_with(code.to_str().unwrap());
    ctx.workspace = Some(Workspace {
        dir: ws.clone(),
        config_file: None,
        data_root: ws.join("data"),
    });
    ctx.size = (120, 30);
    crate::trust::TrustStore::new(&ctx.presets_dir().unwrap())
        .trust(&code)
        .unwrap();
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    assert!(trusted(&app.ctx, &code));
    press(&mut app, KeyCode::Char('t'), KeyEventKind::Press);
    assert_eq!(app.titles(), vec!["Home"]);
    assert!(!trusted(&app.ctx, &code));
}

/// Trust code (or not) in the app's store; answers whether it is trusted.
fn trusted_after(app: &mut App, code: &Path, on: bool) -> bool {
    let s = crate::trust::TrustStore::new(&app.ctx.presets_dir().unwrap());
    if on {
        s.trust(code).unwrap();
    }
    trusted(&app.ctx, code)
}

/// Text renderings of Home for the record (brief: untrusted, loading, full at
/// 80x24 and 120x36), written when DEEPSEC_TUI_SAVE_RENDERINGS names a
/// folder. The loading state is Home's body under a drawn header line; the
/// other two come from the whole-app tests (whole_tests.rs).
#[test]
fn save_loading_renderings() {
    let Some(dir) = std::env::var_os("DEEPSEC_TUI_SAVE_RENDERINGS") else {
        return;
    };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = ctx_with("/home/dev/src/shop");
    let mut h = home_with(guidance(GitHints::Loading, Vec::new(), "app"));
    for (w, rows) in [(80u16, 24u16), (120, 36)] {
        let mut ctx2 = ctx_with("/home/dev/src/shop");
        ctx2.size = (w, rows);
        let _ = &ctx;
        let b = body(&mut h, &ctx2, w, rows - 3);
        let text = format!(" deepsec-tui  Home\n{}\n", b.join("\n"));
        std::fs::write(dir.join(format!("home-loading-{w}x{rows}.txt")), text).unwrap();
    }
}

// Home shares one request counter with its gatherings
// (Request::with_latest): a newer request stops an older one before it
// reads the file records, so nothing of the older one arrives.
#[test]
fn a_superseded_home_gathering_stops_early() {
    let tmp = tempfile::tempdir().unwrap();
    let ws_dir = tmp.path().join("ws");
    std::fs::create_dir_all(ws_dir.join("data/app/files")).unwrap();
    std::fs::write(
        ws_dir.join("deepsec.config.ts"),
        "export default { projects: [] };",
    )
    .unwrap();
    std::fs::write(
        ws_dir.join("data/app/project.json"),
        r#"{"projectId":"app","rootPath":"/nonexistent-code"}"#,
    )
    .unwrap();
    std::fs::write(
        ws_dir.join("data/app/files/a.ts.json"),
        r#"{"filePath":"a.ts","projectId":"app","status":"pending","findings":[]}"#,
    )
    .unwrap();
    let mut ctx = Ctx::for_tests();
    ctx.workspace = Some(crate::workspace::discover_with_data_root(&ws_dir, None).unwrap());
    ctx.project = Some("app".into());
    let mut h = HomeScreen::new();
    let old = h.request(&ctx, None);
    let new = h.request(&ctx, None);
    let mut got = 0;
    guidance::gather(&old, |_| {
        got += 1;
        true
    });
    assert_eq!(got, 0, "a superseded gathering sent an update");
    guidance::gather(&new, |_| {
        got += 1;
        true
    });
    assert!(got >= 1);
}

/// A workspace of project app with a finished full scan and one file
/// record, for the refresh tests; Home on top in an app at 120x30.
fn refresh_app(status: &str) -> (tempfile::TempDir, PathBuf, App) {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let ws = base.join("ws");
    let code = base.join("code");
    std::fs::create_dir_all(ws.join("data/app/runs")).unwrap();
    std::fs::create_dir_all(&code).unwrap();
    std::fs::write(code.join("a.ts"), "a").unwrap();
    std::fs::write(
        ws.join("deepsec.config.ts"),
        r#"export default { projects: [{ id: "app", root: "../code" }] };"#,
    )
    .unwrap();
    std::fs::write(
        ws.join("data/app/project.json"),
        format!(r#"{{"projectId":"app","rootPath":"{}"}}"#, code.display()),
    )
    .unwrap();
    std::fs::write(
        ws.join("data/app/runs/scan.json"),
        r#"{"runId":"20261120100000-scan","projectId":"app","type":"scan","phase":"done","createdAt":"2026-11-20T10:00:00.000Z","stats":{}}"#,
    )
    .unwrap();
    write_record(&ws, status);
    let mut ctx = ctx_with(code.to_str().unwrap());
    ctx.workspace = Some(crate::workspace::discover_with_data_root(&ws, None).unwrap());
    ctx.size = (120, 30);
    // A deepsec that is found (never run here).
    let program = base.join("deepsec");
    crate::testprog::write_program(
        &program,
        "#!/bin/sh
exit 0
",
    );
    ctx.program = program.into_os_string();
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    (tmp, ws, app)
}

fn write_record(ws: &Path, status: &str) {
    std::fs::create_dir_all(ws.join("data/app/files")).unwrap();
    std::fs::write(
        ws.join("data/app/files/a.ts.json"),
        format!(
            r#"{{"filePath":"a.ts","projectId":"app","status":"{status}","fileHash":"{}","lastScannedAt":"2026-11-20T10:00:00.000Z","findings":[]}}"#,
            crate::workspace::deepsec_content_hash(b"a")
        ),
    )
    .unwrap();
}

// Real run (difference 3): a change made outside the tool shows on Home without leaving it,
// when the terminal regains focus (a cheap look, then a gathering on a change).
#[test]
fn home_reads_the_facts_again_when_the_terminal_regains_focus() {
    let (_tmp, ws, mut app) = refresh_app("pending");
    let s = screen_text(&mut app, 120, 30);
    assert!(s.contains("1 file waits"), "{s}");
    write_record(&ws, "analyzed");
    // Nothing changes by itself before a look.
    app.poll_jobs();
    assert!(screen_text(&mut app, 120, 30).contains("1 file waits"));
    app.handle_event(crossterm::event::Event::FocusGained);
    app.wait_jobs();
    let s = screen_text(&mut app, 120, 30);
    assert!(!s.contains("1 file waits"), "stale after focus: {s}");
}

// Real run (difference 3): a run started outside the tool, and its process ending, show on Home
// on the timer (every CHECK_EVERY): the record is a file change, the end of the process is
// not, so the look checks the processes the facts depended on.
#[test]
fn home_reads_the_facts_again_on_its_timer() {
    let (_tmp, ws, mut app) = refresh_app("pending");
    assert!(screen_text(&mut app, 120, 30).contains("1 file waits"));
    // A live process named deepsec, killed even when an assertion fails
    // (its output is not the test harness's, so a failure cannot hang it).
    struct Kill(std::process::Child);
    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = Kill(
        std::process::Command::new("sh")
            .args(["-c", "while :; do sleep 1; done", "deepsec"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    std::fs::write(
        ws.join("data/app/runs/run.json"),
        format!(
            r#"{{"runId":"20261122100000-run","projectId":"app","type":"process","phase":"running","createdAt":"2026-11-22T10:00:00.000Z","pid":{},"stats":{{}}}}"#,
            child.0.id()
        ),
    )
    .unwrap();
    // Before the interval a tick does nothing.
    app.tick();
    app.wait_jobs();
    assert!(screen_text(&mut app, 120, 30).contains("1 file waits"));
    std::thread::sleep(guidance::watch::CHECK_EVERY);
    app.tick();
    app.wait_jobs();
    let s = screen_text(&mut app, 120, 30);
    assert!(s.contains("still running"), "{s}");
    // The process ends; no file changes.
    let _ = child.0.kill();
    let _ = child.0.wait();
    std::thread::sleep(guidance::watch::CHECK_EVERY);
    app.tick();
    app.wait_jobs();
    let s = screen_text(&mut app, 120, 30);
    assert!(!s.contains("still running"), "{s}");
}

// The refresh is cheap first and one at a time: a look with no change gathers nothing, a
// second look while one is going starts nothing, and a quiet gathering sends only its last
// update (the old lines stay until the new ones are ready).
#[test]
fn a_look_without_a_change_gathers_nothing_and_one_runs_at_a_time() {
    let (_tmp, ws, app) = refresh_app("pending");
    let ctx = &app.ctx;
    let req = Request::new(ctx, 1);
    let mut got = Vec::new();
    guidance::gather(&req, |u| {
        got.push(u);
        true
    });
    let g = got.pop().unwrap().guidance;
    assert!(!guidance::watch::changed(&req, &g));
    write_record(&ws, "analyzed");
    assert!(guidance::watch::changed(&req, &g));
    let mut w = guidance::watch::Watch::default();
    let make = |_| Request::new(ctx, 1);
    assert!(w.focus(Some(&g), make).is_some());
    assert!(w.busy());
    assert!(w.focus(Some(&g), make).is_none());
    assert!(w.tick(Some(&g), make).is_none());
    assert!(!w.looked(&guidance::watch::Looked(false)));
    assert!(!w.busy());
}

// The hints list and the recipes screen read the facts again by themselves too, while they are
// on top (real run, difference 3).
#[test]
fn the_hints_list_and_the_recipes_screen_read_the_facts_again() {
    let (_tmp, ws, mut app) = refresh_app("pending");
    let mut got = Vec::new();
    guidance::gather(&Request::new(&app.ctx, 1), |u| {
        got.push(u);
        true
    });
    let g = got.pop().unwrap().guidance;
    let h = HintsScreen::new(g, &app.ctx);
    app.push(Box::new(h));
    assert!(screen_text(&mut app, 120, 30).contains("1 file waits"));
    write_record(&ws, "analyzed");
    app.handle_event(crossterm::event::Event::FocusGained);
    app.wait_jobs();
    let s = screen_text(&mut app, 120, 30);
    assert!(!s.contains("1 file waits"), "hints list: {s}");

    // The recipes screen: the failed-files recipe counts the failed file.
    let (_tmp, ws, mut app) = refresh_app("error");
    app.push(Box::new(RecipesScreen::new(&app.ctx)));
    app.wait_jobs();
    // The row of that recipe (the cursor, and so the context line, starts
    // on the recipe that fits the facts).
    let failed_row = |app: &mut App| {
        let s = screen_text(app, 120, 30);
        s.lines()
            .find(|l| l.contains("Investigate files that failed"))
            .unwrap_or_default()
            .to_string()
    };
    let row = failed_row(&mut app);
    assert!(row.contains("1 file"), "{row}");
    write_record(&ws, "analyzed");
    app.handle_event(crossterm::event::Event::FocusGained);
    app.wait_jobs();
    let row = failed_row(&mut app);
    assert!(!row.contains("1 file"), "recipes screen: {row}");
}

// Home asks the one root function for the folder of its
// request, so the trust dialog offers the folder deepsec reads (the config's declared root),
// not the one project.json names.
#[test]
fn home_offers_trust_for_the_folder_deepsec_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let ws = base.join("ws");
    let code = base.join("declared-code");
    let other = base.join("summary-code");
    std::fs::create_dir_all(ws.join("data/app")).unwrap();
    std::fs::create_dir_all(&code).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(
        ws.join("deepsec.config.ts"),
        r#"export default { projects: [{ id: "app", root: "../declared-code" }] };"#,
    )
    .unwrap();
    std::fs::write(
        ws.join("data/app/project.json"),
        format!(r#"{{"projectId":"app","rootPath":"{}"}}"#, other.display()),
    )
    .unwrap();
    let mut ctx = Ctx::for_tests();
    ctx.workspace = Some(crate::workspace::discover_with_data_root(&ws, None).unwrap());
    ctx.size = (120, 30);
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    press(&mut app, KeyCode::Char('t'), KeyEventKind::Press);
    assert_eq!(app.titles(), vec!["Home", "Git hints"]);
    let s = screen_text(&mut app, 120, 30);
    assert!(s.contains("declared-code"), "{s}");
    assert!(!s.contains("summary-code"), "{s}");
}

/// Sets the modification time of a file or folder an hour back.
fn age(p: &Path) {
    let old = SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::open(p).unwrap().set_modified(old).unwrap();
}

// Requirement (the stop-test report measured about 9 s before): an edit to a clean tracked file shows on Home within about 3 s,
// through the work tree stamp, while git hints are on.
#[test]
fn an_edit_to_a_tracked_file_shows_on_home_within_three_seconds() {
    let Some(git) = crate::gitfacts::testgit::git_or_skip(
        "an_edit_to_a_tracked_file_shows_on_home_within_three_seconds",
    ) else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let (ws, code, home) = (base.join("ws"), base.join("code"), base.join("home"));
    for d in [ws.join("data/app/runs"), code.clone(), home.clone()] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(code.join("a.ts"), "a").unwrap();
    std::fs::write(
        ws.join("deepsec.config.ts"),
        r#"export default { projects: [{ id: "app", root: "../code" }] };"#,
    )
    .unwrap();
    std::fs::write(
        ws.join("data/app/project.json"),
        format!(r#"{{"projectId":"app","rootPath":"{}"}}"#, code.display()),
    )
    .unwrap();
    std::fs::write(
        ws.join("data/app/runs/scan.json"),
        r#"{"runId":"20261120100000-scan","projectId":"app","type":"scan","phase":"done","createdAt":"2026-11-20T10:00:00.000Z","stats":{}}"#,
    )
    .unwrap();
    write_record(&ws, "analyzed");
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "one",
        ],
    ] {
        let ok = std::process::Command::new(&git)
            .args(args)
            .current_dir(&code)
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }
    let mut ctx = ctx_with(code.to_str().unwrap());
    ctx.workspace = Some(crate::workspace::discover_with_data_root(&ws, None).unwrap());
    ctx.size = (120, 30);
    ctx.path_env = std::env::var_os("PATH");
    let program = base.join("deepsec");
    crate::testprog::write_program(&program, "#!/bin/sh\nexit 0\n");
    ctx.program = program.into_os_string();
    crate::trust::TrustStore::new(&ctx.presets_dir().unwrap())
        .trust(&code)
        .unwrap();
    age(&code.join("a.ts"));
    age(&code);
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    let before = screen_text(&mut app, 120, 30);
    // Git was read (only git knows there is no remote).
    assert!(before.contains("no remote"), "{before}");
    // The uncommitted reminder's words (plan v2 D: no longer the next step).
    assert!(!before.contains("not committed"), "{before}");
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(code.join("a.ts"))
        .unwrap();
    std::io::Write::write_all(&mut f, b"b").unwrap();
    drop(f);
    let edited = std::time::Instant::now();
    let mut shown = None;
    while edited.elapsed() < std::time::Duration::from_secs(6) {
        std::thread::sleep(std::time::Duration::from_millis(100));
        app.tick();
        app.wait_jobs();
        let s = screen_text(&mut app, 120, 30);
        if s.contains("not committed") {
            shown = Some(edited.elapsed());
            break;
        }
    }
    let after = screen_text(&mut app, 120, 30);
    let took = shown.unwrap_or_else(|| panic!("the edit never showed: {after}"));
    assert!(
        took < std::time::Duration::from_millis(3200),
        "took {took:?}"
    );
}
