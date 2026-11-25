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
    h.generation = 1;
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

// Brief item 2 and the 80x24 rule (module docs): the block shows the next step first (with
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

// Brief item 2: while git facts load one line says so; when hints are off one line offers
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
    assert!(!h.keys().contains(&KeyId::GitHints));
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

// Brief item 1: a later result for an older request is dropped: after the project changes,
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
    let old = h.generation;
    let _ = h.on_return(Box::new(ProjectChosen("other".into())), &ctx);
    assert!(h.generation > old);
    let stale = Update {
        generation: old,
        guidance: guidance(GitHints::Off, Vec::new(), "app"),
    };
    let _ = h.on_message(Box::new(stale), &ctx);
    assert!(h.guidance().is_none(), "a stale update was shown");
    let fresh = Update {
        generation: h.generation,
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

// Brief item 3: the trust dialog names the folder and the repository, says what turning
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
    let repo = code.join(".git");
    let dialog = TrustDialog::new(&code, Some(&repo));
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
    app.push(Box::new(TrustDialog::new(&code, None)));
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
