//! Flow tests at the real boundary: key events into the screen stack,
//! assertions on the outcome, argv, working folder and drawing.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::ctx::{Ctx, PiState};
use super::screens::error::ErrorScreen;
use super::screens::first_step;
use super::screens::home::HomeScreen;
use super::{App, Outcome, draft::Draft};
use crate::cli::Format;
use crate::config::{self, Baseline};
use crate::deepsec::{CommandId, ThinkingLevel};
use crate::run::{ExitOutcome, Started};
use crate::workspace;

struct Fx {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

const FAKE: &str = "#!/bin/sh\nlog=\"$(dirname \"$0\")/log\"\n{ printf 'argv:'; for a in \"$@\"; do printf ' [%s]' \"$a\"; done; printf '\\n'; printf 'cwd: %s\\n' \"$(pwd -P)\"; printf 'agent: %s\\n' \"${PI_CODING_AGENT_DIR-unset}\"; } >> \"$log\"\n";

/// One project with a remote, or None (after a line on stderr naming the test) when no
/// git runs: the fixture's data folder is a git repository.
fn fixture_or_skip(test: &str) -> Option<(Fx, Ctx)> {
    fixture_with_or_skip(test, 1)
}

/// [fixture_with] with a remote, or None when no git runs.
fn fixture_with_or_skip(test: &str, n: usize) -> Option<(Fx, Ctx)> {
    crate::gitfacts::testgit::any_git_or_skip(test).then(|| fixture_with(n, true))
}

/// A fixture with n projects (web-store, api, docs) and, when remote, a git
/// repository with an origin remote in the data folder.
fn fixture_with(n: usize, remote: bool) -> (Fx, Ctx) {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let agent = root.join("agent");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(
        agent.join("models.json"),
        r#"{"providers": {
            "alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [
                {"id": "a1", "name": "Alpha One", "reasoning": true, "thinkingLevelMap": {"low": null, "max": "mx"}},
                {"id": "a2"}]},
            "beta": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [{"id": "b1"}]}}}"#,
    )
    .unwrap();
    std::fs::write(
        agent.join("settings.json"),
        r#"{"defaultThinkingLevel": "high", "defaultModel": "alpha/a1"}"#,
    )
    .unwrap();
    let repo = root.join("repo");
    let ids = ["web-store", "api", "docs"];
    let list: Vec<String> = ids[..n]
        .iter()
        .map(|id| format!("{{ id: \"{id}\", root: \"..\" }}"))
        .collect();
    std::fs::create_dir_all(repo.join(".deepsec/data")).unwrap();
    std::fs::write(
        repo.join(".deepsec/deepsec.config.ts"),
        format!("export default {{ projects: [{}] }};", list.join(", ")),
    )
    .unwrap();
    for id in &ids[..n] {
        std::fs::create_dir_all(repo.join(format!(".deepsec/data/{id}"))).unwrap();
        std::fs::write(
            repo.join(format!(".deepsec/data/{id}/project.json")),
            format!(r#"{{"projectId":"{id}","rootPath":"/x"}}"#),
        )
        .unwrap();
    }
    if remote {
        let data = repo.join(".deepsec/data");
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(&data)
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&[
            "remote",
            "add",
            "origin",
            "https://bob:s3cret@git.example.invalid/data.git",
        ]);
    }
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    crate::testprog::write_program(&bin.join("deepsec"), FAKE);
    let mut ctx = Ctx::for_tests();
    ctx.start_dir = repo.clone();
    ctx.agent_dir = agent.clone();
    ctx.pi = PiState::from_load(&agent, config::load(&agent, &Baseline::None));
    ctx.workspace = workspace::discover_with_data_root(&repo, None).ok();
    ctx.program = bin.join("deepsec").into_os_string();
    (Fx { _tmp: tmp, root }, ctx)
}

fn home(ctx: Ctx) -> App {
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    app
}

fn key(app: &mut App, code: KeyCode) -> Outcome {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn typ(app: &mut App, s: &str) {
    for c in s.chars() {
        key(app, KeyCode::Char(c));
    }
}

/// Move the Home cursor to a command row (0: init, the first row after
/// the two rows of 'Start here', recipes and guide).
fn home_to(app: &mut App, row: usize) {
    key(app, KeyCode::Char('g'));
    for _ in 0..row + 2 {
        key(app, KeyCode::Down);
    }
}

/// Move the form cursor to the row whose help (?) names this flag.
fn goto_flag(app: &mut App, flag: &str) {
    for _ in 0..30 {
        key(app, KeyCode::Char('?'));
        let s = render(app, 120, 36).join("\n");
        key(app, KeyCode::Esc);
        if s.contains(&format!("Flag      {flag} ")) {
            return;
        }
        key(app, KeyCode::Down);
    }
    panic!("no row for {flag}");
}

fn render(app: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| {
            (0..w)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect::<String>()
        })
        .collect()
}

/// A hand-over (init, setup): the plan the event loop would run.
fn plan_of(o: Outcome) -> Box<super::launch::LaunchPlan> {
    match o {
        Outcome::Handoff(p) => p,
        other => panic!("expected a hand-over, got {other:?}"),
    }
}

/// A command that runs in the live run view (every command but init and
/// setup, DESIGN.md §5): the stack is [Home, Run] and the child started.
/// Waits for the fake deepsec to end and returns what it logged: argv,
/// working folder and agent folder.
fn ran(fx: &Fx, app: &mut App, o: Outcome) -> String {
    assert!(
        matches!(o, Outcome::Continue),
        "expected a run view, got {o:?}"
    );
    assert_eq!(app.titles(), vec!["Home", "Run"]);
    app.wait_jobs();
    std::fs::read_to_string(fx.root.join("bin/log")).unwrap()
}

// The filter narrows models; enter never picks a hidden model.
#[test]
fn filter_narrows_models_and_enter_never_picks_hidden() {
    let Some((fx, ctx)) = fixture_or_skip("filter_narrows_models_and_enter_never_picks_hidden")
    else {
        return;
    };
    let mut app = home(ctx);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('/'));
    typ(&mut app, "zzz");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles().last().unwrap(), "Model");
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.titles().last().unwrap(), "Model");
    key(&mut app, KeyCode::Char('/'));
    typ(&mut app, "b1");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles().last().unwrap(), "Thinking");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Right);
    let o = key(&mut app, KeyCode::Enter);
    let log = ran(&fx, &mut app, o);
    assert!(log.contains("[--model] [beta/b1]"), "{log}");
}

// deepsec default plus supported levels, no 'off', cursor on the Pi default by value.
#[test]
fn thinking_offers_real_levels_and_starts_on_pi_default() {
    let Some((fx, ctx)) = fixture_or_skip("thinking_offers_real_levels_and_starts_on_pi_default")
    else {
        return;
    };
    let mut app = home(ctx);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    let screen = render(&mut app, 120, 36).join("\n");
    assert!(screen.contains("deepsec default (xhigh)"));
    assert!(!screen.contains("  off "), "{screen}");
    assert!(screen.contains("high  (your Pi default)"));
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Right);
    let o = key(&mut app, KeyCode::Enter);
    let log = ran(&fx, &mut app, o);
    assert!(log.contains("[--thinking-level] [high]"), "{log}");
}

// esc in export settings goes back to Home.
#[test]
fn export_esc_returns_home() {
    let Some((_fx, ctx)) = fixture_or_skip("export_esc_returns_home") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 11);
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles(), vec!["Home", "Settings"]);
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.titles(), vec!["Home"]);
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.titles(), vec!["Home"]);
    assert!(app.note().unwrap().text.contains("first screen"));
}

// Help opens on Home, keys do not leak, esc closes it.
#[test]
fn help_opens_on_home_and_does_not_leak() {
    let Some((_fx, ctx)) = fixture_or_skip("help_opens_on_home_and_does_not_leak") else {
        return;
    };
    let mut app = home(ctx);
    key(&mut app, KeyCode::Char('?'));
    let s = render(&mut app, 120, 36);
    assert!(
        s[0].contains("deepsec-tui  Home") && s[1].contains("Keys"),
        "{s:?}"
    );
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles(), vec!["Home"]);
    key(&mut app, KeyCode::Esc);
    assert!(!app.help_open());
}

// Value keys on the button row never panic.
#[test]
fn keys_on_button_row_do_not_panic() {
    let Some((_fx, ctx)) = fixture_or_skip("keys_on_button_row_do_not_panic") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 11);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('G'));
    for c in [
        KeyCode::Right,
        KeyCode::Left,
        KeyCode::Char('d'),
        KeyCode::Char(' '),
        KeyCode::Char('z'),
    ] {
        key(&mut app, c);
    }
    assert_eq!(app.titles(), vec!["Home", "Settings"]);
}

// Too small shows its screen and ignores action keys.
#[test]
fn too_small_blocks_action_keys() {
    let Some((_fx, ctx)) = fixture_or_skip("too_small_blocks_action_keys") else {
        return;
    };
    let mut app = home(ctx);
    assert!(
        render(&mut app, 79, 23)
            .iter()
            .any(|r| r.contains("Terminal too small"))
    );
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('?'));
    assert_eq!(app.titles(), vec!["Home"]);
    assert!(!app.help_open());
    assert!(matches!(
        key(&mut app, KeyCode::Char('q')),
        Outcome::Quit(_)
    ));
}

// DESIGN.md §4/§6: hints start with help at 120x36, 100x30 and 80x24 (the minimum; 60x16 is no
// longer supported, DESIGN.md §11 #2); a long value is cut with the ellipsis and shown whole on
// the context line.
#[test]
fn frame_layout_at_sizes() {
    let Some((_fx, ctx)) = fixture_or_skip("frame_layout_at_sizes") else {
        return;
    };
    let mut app = home(ctx);
    for (w, h) in [(120u16, 36u16), (100, 30), (80, 24)] {
        let rows = render(&mut app, w, h);
        assert!(
            rows[h as usize - 1].trim_start().starts_with("? help"),
            "{}",
            rows[h as usize - 1]
        );
        assert!(rows[0].contains("deepsec-tui") && rows[0].contains("Home"));
    }
    home_to(&mut app, 11);
    key(&mut app, KeyCode::Enter);
    goto_flag(&mut app, "--out");
    key(&mut app, KeyCode::Enter);
    typ(&mut app, &"very-long-folder-name/".repeat(6));
    key(&mut app, KeyCode::Enter);
    let rows = render(&mut app, 80, 24);
    let all = rows.join("\n");
    assert!(
        rows.iter()
            .any(|r| r.contains("Save to") && r.contains('…')),
        "{all}"
    );
    // The full value is on the context line (DESIGN.md §8.4).
    let line = app.context_text().join(" ");
    assert!(line.contains("Value very-long-folder-name/"), "{line}");
}

// In script mode the steps depend on the command, not on the format.
#[test]
fn script_steps_do_not_depend_on_format() {
    for format in [Format::Json, Format::Human, Format::Deepsec] {
        let Some((_fx, mut ctx)) = fixture_or_skip("script_steps_do_not_depend_on_format") else {
            return;
        };
        ctx.script = Some(format);
        let root = first_step(Draft::new(CommandId::Export), &ctx);
        let mut app = App::new(ctx, root);
        assert_eq!(app.titles(), vec!["Settings"]);
        key(&mut app, KeyCode::Char('r'));
        assert!(matches!(key(&mut app, KeyCode::Enter), Outcome::Print(_)));
    }
}

// An invalid value shows an error and r does not leave the form.
#[test]
fn invalid_value_blocks_review() {
    let Some((_fx, ctx)) = fixture_or_skip("invalid_value_blocks_review") else {
        return;
    };
    let mut app = home(ctx);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    goto_flag(&mut app, "--limit");
    key(&mut app, KeyCode::Enter);
    typ(&mut app, "0.5");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(app.titles().last().unwrap(), "Settings");
    assert!(
        app.note().unwrap().text.starts_with("Fix 1 setting"),
        "{:?}",
        app.note()
    );
}

// DESIGN.md §6: a paid run starts on Back; enrich needs 'push'.
#[test]
fn paid_and_enrich_confirmation() {
    let Some((_fx, ctx)) = fixture_or_skip("paid_and_enrich_confirmation") else {
        return;
    };
    let mut app = home(ctx);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles().last().unwrap(), "Settings");

    let Some((fx2, ctx)) = fixture_or_skip("paid_and_enrich_confirmation") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 7);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    // The remote is read in the background; focus then starts in the box.
    app.wait_jobs();
    typ(&mut app, "pus");
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Right);
    assert!(matches!(key(&mut app, KeyCode::Enter), Outcome::Continue));
    key(&mut app, KeyCode::Left);
    key(&mut app, KeyCode::Left);
    typ(&mut app, "h");
    // Enter in the box moves to the safe button (D8); the push button is
    // reached with a move key.
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Right);
    let o = key(&mut app, KeyCode::Enter);
    assert!(ran(&fx2, &mut app, o).starts_with("argv: [enrich]"));
}

/// The fixture's Pi config plus a Vercel AI Gateway copy of alpha/a1 (the
/// case where deepsec would route alpha/a1 through the gateway).
fn with_gateway_twin(fx: &Fx, ctx: &mut Ctx) {
    let agent = fx.root.join("agent");
    std::fs::write(
        agent.join("models.json"),
        r#"{"providers": {
            "alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [
                {"id": "a1", "name": "Alpha One", "reasoning": true}, {"id": "a2"}]},
            "vercel-ai-gateway": {"baseUrl": "http://y.invalid", "api": "openai-completions", "models": [{"id": "alpha/a1"}]}}}"#,
    )
    .unwrap();
    ctx.pi = PiState::from_load(&agent, config::load(&agent, &Baseline::None));
}

// User decision 2026-11-25: process pins the picked model's provider with
// --ai-provider, as a visible form value marked as set by deepsec-tui; q
// does not count it as a change; the review says who bills it; clearing it
// in the form brings back the gateway warning, and it is not set again.
#[test]
fn process_pins_the_picked_provider() {
    let Some((fx, mut ctx)) = fixture_or_skip("process_pins_the_picked_provider") else {
        return;
    };
    with_gateway_twin(&fx, &mut ctx);
    let mut app = home(ctx);
    key(&mut app, KeyCode::Enter); // process -> Model (cursor on alpha/a1)
    key(&mut app, KeyCode::Enter); // -> Thinking
    key(&mut app, KeyCode::Enter); // -> Settings
    assert_eq!(app.titles().last().unwrap(), "Settings");
    let form = render(&mut app, 120, 36).join("\n");
    assert!(form.contains("--ai-provider alpha"), "{form}");
    // The pin is not a change of the user's: q quits without asking.
    key(&mut app, KeyCode::Char('a'));
    goto_flag(&mut app, "--ai-provider");
    let row = render(&mut app, 120, 36).join("\n");
    assert!(row.contains("alpha (set by deepsec-tui)"), "{row}");
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(app.titles().last().unwrap(), "Review");
    app.wait_jobs();
    let review = render(&mut app, 120, 36).join("\n");
    assert!(review.contains("--ai-provider alpha"), "{review}");
    assert!(
        review.contains("This run uses AI and costs money on your alpha account."),
        "{review}"
    );
    assert!(!review.contains("which bills it"), "{review}");
    assert!(review.contains("alpha (set by deepsec-tui)"), "{review}");
    assert!(matches!(
        key(&mut app, KeyCode::Char('q')),
        Outcome::Quit(_)
    ));

    // Cleared in the form: the flag is gone and the gateway warning is back.
    let Some((fx, mut ctx)) = fixture_or_skip("process_pins_the_picked_provider") else {
        return;
    };
    with_gateway_twin(&fx, &mut ctx);
    let mut app = home(ctx);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    key(&mut app, KeyCode::Char('a'));
    goto_flag(&mut app, "--ai-provider");
    key(&mut app, KeyCode::Char('d'));
    key(&mut app, KeyCode::Char('r'));
    app.wait_jobs();
    let review = render(&mut app, 120, 36).join("\n");
    assert!(!review.contains("--ai-provider alpha"), "{review}");
    assert!(
        review.contains("through Vercel AI Gateway, which bills it"),
        "{review}"
    );
    // Back through the flow and forward again: still cleared.
    key(&mut app, KeyCode::Esc); // Settings
    key(&mut app, KeyCode::Esc); // Thinking
    key(&mut app, KeyCode::Enter); // Settings again
    assert_eq!(app.titles().last().unwrap(), "Settings");
    let form = render(&mut app, 120, 36).join("\n");
    assert!(!form.contains("--ai-provider alpha"), "{form}");
}

// The pin is never saved in presets: the last used settings and a saved
// preset hold the user's values only; loading them pins again from the model.
#[test]
fn provider_pin_is_never_saved() {
    let Some((fx, mut ctx)) = fixture_or_skip("provider_pin_is_never_saved") else {
        return;
    };
    with_gateway_twin(&fx, &mut ctx);
    let dir = ctx.presets_dir().unwrap();
    let mut app = home(ctx);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    goto_flag(&mut app, "--concurrency");
    key(&mut app, KeyCode::Enter);
    typ(&mut app, "3");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    app.wait_jobs();
    key(&mut app, KeyCode::Right);
    let o = key(&mut app, KeyCode::Enter);
    let log = ran(&fx, &mut app, o);
    assert!(log.contains("[--ai-provider] [alpha]"), "{log}");
    let file = std::fs::read_to_string(dir.join(crate::presets::FILE_NAME)).unwrap();
    assert!(file.contains("concurrency"), "{file}");
    assert!(!file.contains("ai-provider"), "{file}");
}

fn run_fake(fx: &Fx, plan: &super::launch::LaunchPlan) -> String {
    let log = fx.root.join("bin/log");
    let _ = std::fs::remove_file(&log);
    match plan.run.start().unwrap() {
        Started::Finished(o) => assert!(o.success()),
        Started::Running(h) => assert!(h.wait().success()),
    }
    std::fs::read_to_string(log).unwrap()
}

// Setup runs in the workspace found from the repo root, the agent dir reaches the
// child, relative paths resolve against the start folder, argv is never split.
#[test]
fn launch_reaches_child_with_cwd_agent_dir_and_paths() {
    let Some((fx, ctx)) = fixture_or_skip("launch_reaches_child_with_cwd_agent_dir_and_paths")
    else {
        return;
    };
    let agent = ctx.agent_dir.clone();
    let ws_dir = ctx.workspace.as_ref().unwrap().dir.clone();
    let mut app = home(ctx);
    home_to(&mut app, 1);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Right);
    let log = run_fake(&fx, &plan_of(key(&mut app, KeyCode::Enter)));
    assert!(log.contains(&format!("cwd: {}", ws_dir.display())), "{log}");
    assert!(
        log.contains(&format!("agent: {}", agent.display())),
        "{log}"
    );
    assert!(
        log.starts_with("argv: [setup] [--agent] [pi] [--model] [alpha/a1]"),
        "{log}"
    );

    let Some((fx, ctx)) = fixture_or_skip("launch_reaches_child_with_cwd_agent_dir_and_paths")
    else {
        return;
    };
    let repo = ctx.start_dir.clone();
    let mut app = home(ctx);
    home_to(&mut app, 11);
    key(&mut app, KeyCode::Enter);
    goto_flag(&mut app, "--out");
    key(&mut app, KeyCode::Enter);
    typ(&mut app, "my out.json");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    let o = key(&mut app, KeyCode::Enter);
    let log = ran(&fx, &mut app, o);
    assert!(
        log.contains(&format!("[--out] [{}]", repo.join("my out.json").display())),
        "{log}"
    );
    let ws_dir = app.ctx.workspace.as_ref().unwrap().dir.clone();
    assert!(log.contains(&format!("cwd: {}", ws_dir.display())), "{log}");
}

// A hand-over returns to Home with the true result; a
// signal death is never success. Only init and setup hand over, so the signal case uses setup,
// not export, which runs in the live run view (DESIGN.md §8.1).
#[test]
fn after_handoff_exit_codes() {
    let Some((_fx, ctx)) = fixture_or_skip("after_handoff_exit_codes") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 0);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Right);
    let plan = plan_of(key(&mut app, KeyCode::Enter));
    assert!(matches!(
        app.after_handoff(
            &plan,
            Ok(ExitOutcome {
                code: Some(3),
                signal: None
            })
        ),
        Outcome::Continue
    ));
    assert_eq!(app.titles(), vec!["Home"]);
    assert!(
        app.note().unwrap().text.contains("exit code 3"),
        "{:?}",
        app.note()
    );
    home_to(&mut app, 1);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Right);
    let plan = plan_of(key(&mut app, KeyCode::Enter));
    let o = app.after_handoff(
        &plan,
        Ok(ExitOutcome {
            code: None,
            signal: Some(15),
        }),
    );
    assert!(matches!(o, Outcome::Continue), "{o:?}");
    assert_eq!(app.titles(), vec!["Home"]);
    assert!(
        app.note()
            .unwrap()
            .text
            .contains("ended by SIGTERM (signal 15)"),
        "{:?}",
        app.note()
    );
}

// Process-control seam: init and setup exit 2 when they need input
// and 3 at a cost or time limit (setupErrorExitCode, cli.mjs 74603); the hand-over
// result says so instead of the generic exit-code sentence.
#[test]
fn handover_words_setup_exits_2_and_3() {
    let Some((_fx, ctx)) = fixture_or_skip("handover_words_setup_exits_2_and_3") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 0);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Right);
    let plan = plan_of(key(&mut app, KeyCode::Enter));
    let note = |code| {
        super::handover_note(
            &app.ctx.theme,
            &plan,
            &ExitOutcome {
                code: Some(code),
                signal: None,
            },
        )
        .text
    };
    let two = note(2);
    assert!(
        two.contains("needs input") && two.contains("exit code 2"),
        "{two}"
    );
    let three = note(3);
    assert!(
        three.contains("limit") && three.contains("exit code 3"),
        "{three}"
    );
    let four = note(4);
    assert!(four.contains("stopped with exit code 4"), "{four}");
}

// A missing Pi config blocks only model commands; a missing workspace does not block init.
#[test]
fn missing_pi_or_workspace_blocks_only_what_needs_it() {
    let Some((_fx, mut ctx)) = fixture_or_skip("missing_pi_or_workspace_blocks_only_what_needs_it")
    else {
        return;
    };
    ctx.pi = PiState::Missing {
        agent_dir: PathBuf::from("/nope"),
    };
    let mut app = home(ctx);
    home_to(&mut app, 3);
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles(), vec!["Home", "Settings"]);
    key(&mut app, KeyCode::Esc);
    home_to(&mut app, 4);
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles(), vec!["Home", "Error"]);

    let Some((_fx, mut ctx)) = fixture_or_skip("missing_pi_or_workspace_blocks_only_what_needs_it")
    else {
        return;
    };
    ctx.workspace = None;
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    let e = ErrorScreen::no_workspace(&app.ctx, true);
    app.push(Box::new(e));
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles(), vec!["Home", "Model"]);
}

fn ctrl(app: &mut App, c: char) -> Outcome {
    app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

/// Home with three projects loaded; the current project is the first.
/// None (after a skip line naming test) when no git runs.
fn home3(test: &str) -> Option<(Fx, App)> {
    let (fx, ctx) = fixture_with_or_skip(test, 3)?;
    let app = home(ctx);
    assert_eq!(app.ctx.projects.len(), 3);
    Some((fx, app))
}

// DESIGN.md §8.6: at 80x24 the command line and the cost block are pinned at the top, the Details
// rule follows, and the button row is the last inner row.
#[test]
fn review_pins_command_cost_and_buttons_at_80x24() {
    let Some((_fx, ctx)) = fixture_or_skip("review_pins_command_cost_and_buttons_at_80x24") else {
        return;
    };
    let mut app = home(ctx);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    for flag in ["--limit", "--concurrency", "--filter"] {
        goto_flag(&mut app, flag);
        key(&mut app, KeyCode::Enter);
        typ(&mut app, "5");
        key(&mut app, KeyCode::Enter);
    }
    key(&mut app, KeyCode::Char('r'));
    let rows = render(&mut app, 80, 24);
    let all = rows.join("\n");
    assert!(rows[2].contains("Command line"), "{all}");
    assert!(rows[3].contains("deepsec process"), "{all}");
    let cost = rows
        .iter()
        .position(|r| r.contains("$ This run uses AI"))
        .expect(&all);
    let rule = rows.iter().position(|r| r.contains("Details")).expect(&all);
    assert!(cost < rule, "{all}");
    assert!(rows[20].contains("[ Back to settings ]"), "{all}");
    // Scrolling the details never moves the pinned bands.
    for _ in 0..5 {
        key(&mut app, KeyCode::Down);
    }
    let rows = render(&mut app, 80, 24);
    assert!(
        rows[2].contains("Command line") && rows[20].contains("[ Back"),
        "{}",
        rows.join("\n")
    );
}

// DESIGN.md §8.6: a token longer than the box breaks with ↩; nothing is cut.
#[test]
fn review_breaks_long_tokens() {
    let Some((_fx, ctx)) = fixture_or_skip("review_breaks_long_tokens") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 11);
    key(&mut app, KeyCode::Enter);
    goto_flag(&mut app, "--out");
    key(&mut app, KeyCode::Enter);
    typ(&mut app, &"z".repeat(150));
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    let rows = render(&mut app, 80, 24);
    assert!(
        rows.iter()
            .any(|r| r.trim_end_matches(['┃', ' ']).ends_with('↩')),
        "{}",
        rows.join("\n")
    );
    let n: usize = rows.iter().map(|r| r.matches('z').count()).sum();
    assert!(n >= 150, "{}", rows.join("\n"));
}

// DESIGN.md §8.6 enrich: remote without credentials, branch, publish warning; enter in the box only
// moves focus; without a remote the input is not drawn and the button stays disabled.
#[test]
fn enrich_review_reads_the_remote() {
    let Some((_fx, ctx)) = fixture_or_skip("enrich_review_reads_the_remote") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 7);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    app.wait_jobs();
    let all = render(&mut app, 120, 36).join("\n");
    assert!(
        all.contains("origin https://git.example.invalid/data.git"),
        "{all}"
    );
    assert!(!all.contains("s3cret"), "{all}");
    assert!(
        all.contains("Branch    main") && all.contains("publishes your findings"),
        "{all}"
    );
    assert!(all.contains("enter next   esc cancel   F1 help"), "{all}");
    typ(&mut app, "push");
    assert!(matches!(key(&mut app, KeyCode::Enter), Outcome::Continue));
    assert_eq!(app.titles().last().unwrap(), "Review");
    // D8 (final gate): enter in the box moves to the safe button, never to
    // the one that pushes; a second enter goes back to the settings.
    let line = app.context_text().join(" ");
    assert!(line.contains("goes back to the settings"), "{line}");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles().last().unwrap(), "Settings");
    assert!(!_fx.root.join("bin/log").exists(), "deepsec was started");

    let (_fx, ctx) = fixture_with(1, false);
    let mut app = home(ctx);
    home_to(&mut app, 7);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    app.wait_jobs();
    let all = render(&mut app, 80, 24).join("\n");
    assert!(
        all.contains("No git remote in") && all.contains("add a git remote first"),
        "{all}"
    );
    assert!(!all.contains("Type push to confirm"), "{all}");
    key(&mut app, KeyCode::Right);
    assert!(matches!(key(&mut app, KeyCode::Enter), Outcome::Continue));
}

// DESIGN.md §8.11 review-step validation: Invalid block, Run disabled, focus on Back, which opens
// the form with the cursor on the first error.
#[test]
fn review_validates_on_open() {
    let Some((_fx, ctx)) = fixture_or_skip("review_validates_on_open") else {
        return;
    };
    let mut d = Draft::new(CommandId::Scan);
    d.values.insert("limit".into(), "ten".into());
    if CommandId::Scan.spec().field("limit").is_none() {
        d = Draft::new(CommandId::Export);
        d.values.insert("only-marker".into(), "ten".into());
    }
    let review = super::screens::review::ReviewScreen::new(d, &ctx);
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.push(Box::new(review));
    let all = render(&mut app, 80, 24).join("\n");
    assert!(all.contains("Fix 1 setting first"), "{all}");
    assert!(all.contains("fix the settings first"), "{all}");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles().last().unwrap(), "Settings");
    let all = render(&mut app, 120, 36).join("\n");
    assert!(all.contains("1 field needs fixing"), "{all}");
}

// Bug: after init made the first workspace, Home still said there was none until a restart.
// After a hand-over Home reads the workspace and its projects as they are on disk now.
#[test]
fn home_sees_the_workspace_init_made() {
    let (fx, mut ctx) = fixture_with(1, false);
    std::fs::remove_dir_all(ctx.start_dir.join(".deepsec")).unwrap();
    ctx.workspace = None;
    // A fake deepsec that logs and, like init, makes the workspace in its folder.
    crate::testprog::write_program(
        &fx.root.join("bin/deepsec"),
        &format!(
            "{FAKE}mkdir -p .deepsec/data/fresh-app\n: > .deepsec/deepsec.config.ts\nprintf '{{\"projectId\":\"fresh-app\",\"rootPath\":\"%s\"}}' \"$(pwd -P)\" > .deepsec/data/fresh-app/project.json\n"
        ),
    );
    let mut app = home(ctx);
    let before = render(&mut app, 120, 36).join("\n");
    assert!(before.contains("No deepsec workspace here yet"), "{before}");
    home_to(&mut app, 0);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Right);
    let plan = plan_of(key(&mut app, KeyCode::Enter));
    let log = run_fake(&fx, &plan);
    assert!(log.starts_with("argv: [init]"), "{log}");
    let o = app.after_handoff(
        &plan,
        Ok(ExitOutcome {
            code: Some(0),
            signal: None,
        }),
    );
    assert!(matches!(o, Outcome::Continue), "{o:?}");
    app.wait_jobs();
    let s = render(&mut app, 120, 36).join("\n");
    assert!(!s.contains("No deepsec workspace here yet"), "{s}");
    assert!(s.lines().next().unwrap().contains("fresh-app"), "{s}");
}

// init-project adds a project to the workspace in the run view: back on Home the
// project list has it, and the current project stays the one picked before.
#[test]
fn home_sees_the_project_init_project_added() {
    let (fx, ctx) = fixture_with(1, false);
    crate::testprog::write_program(
        &fx.root.join("bin/deepsec"),
        &format!(
            "{FAKE}mkdir -p data/api\nprintf '{{\"projectId\":\"api\",\"rootPath\":\"/y\"}}' > data/api/project.json\n"
        ),
    );
    let mut app = home(ctx);
    assert_eq!(app.ctx.project.as_deref(), Some("web-store"));
    let mut d = Draft::new(CommandId::InitProject);
    d.values.insert("id".into(), "api".into());
    d.values.insert("arg:target-root".into(), "/y".into());
    let o = app.launch(d);
    let log = ran(&fx, &mut app, o);
    assert!(log.starts_with("argv: [init-project]"), "{log}");
    app.tick();
    key(&mut app, KeyCode::Esc);
    app.wait_jobs();
    assert_eq!(app.titles(), vec!["Home"]);
    let ids: Vec<&str> = app.ctx.projects.iter().map(|p| p.id.as_str()).collect();
    assert!(ids.contains(&"api"), "{ids:?}");
    assert_eq!(app.ctx.project.as_deref(), Some("web-store"));
}

// DESIGN.md §8.1: one hand-over message per way deepsec ends; the app returns to Home.
#[test]
fn handover_results_on_home() {
    let Some((_fx, ctx)) = fixture_or_skip("handover_results_on_home") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 0);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Right);
    let plan = plan_of(key(&mut app, KeyCode::Enter));
    let cases = [
        (Some(0), None, "deepsec init finished."),
        // A code without a meaning of its own (2 and 3 have one for init
        // and setup: handover_words_setup_exits_2_and_3).
        (
            Some(4),
            None,
            "stopped with exit code 4. Nothing more was started. Run setup to continue.",
        ),
        (
            None,
            Some(2),
            "was stopped with ctrl+c. Run setup to continue from the last finished step.",
        ),
        (
            None,
            Some(9),
            "was ended by SIGKILL (signal 9). Run setup to continue.",
        ),
    ];
    for (code, signal, want) in cases {
        let o = app.after_handoff(&plan, Ok(ExitOutcome { code, signal }));
        assert!(matches!(o, Outcome::Continue));
        assert_eq!(app.titles(), vec!["Home"]);
        let text = app.context_text().join(" ");
        assert!(text.contains(want), "{text}");
    }
    let o = app.after_handoff(&plan, Err(std::io::Error::other("no such file")));
    assert!(matches!(o, Outcome::Continue));
    assert!(
        app.note()
            .unwrap()
            .text
            .starts_with("Could not start deepsec: no such file")
    );
}

// With several projects the current project reaches commands whose project-id names one
// project; metrics and export (all projects when empty) and script mode get nothing; a preset never
// brings its own project.
#[test]
fn current_project_reaches_launched_commands() {
    let Some((fx, mut app)) = home3("current_project_reaches_launched_commands") else {
        return;
    };
    let cur = app.ctx.project.clone().unwrap();
    home_to(&mut app, 3);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    let o = key(&mut app, KeyCode::Enter);
    let log = ran(&fx, &mut app, o);
    assert!(log.contains(&format!("[--project-id] [{cur}]")), "{log}");
    // Another project picked after the form opened.
    app.ctx.project = Some("docs".into());
    let draft = Draft::new(CommandId::Scan);
    let (argv, _) = super::launch::resolve(&draft, &app.ctx).unwrap();
    assert!(super::launch::command_line(&argv, false).contains("--project-id docs"));
    for c in [CommandId::Metrics, CommandId::Export] {
        let (argv, _) = super::launch::resolve(&Draft::new(c), &app.ctx).unwrap();
        assert!(
            !super::launch::command_line(&argv, false).contains("--project-id"),
            "{c:?}"
        );
    }
    app.ctx.script = Some(Format::Human);
    let (argv, _) = super::launch::resolve(&draft, &app.ctx).unwrap();
    assert!(!super::launch::command_line(&argv, false).contains("--project-id"));
    app.ctx.script = None;
    // A preset saved under another project does not move the run there.
    let mut form = super::screens::form::FormScreen::new(Draft::new(CommandId::Scan), &app.ctx);
    let mut values = crate::deepsec::Values::new();
    values.insert("project-id".into(), "api".into());
    let s = crate::presets::Settings {
        command: "scan".into(),
        model: None,
        thinking: None,
        values,
    };
    form.apply_settings(&s, &app.ctx).unwrap();
    let (argv, _) = super::launch::resolve(form.draft(), &app.ctx).unwrap();
    assert!(super::launch::command_line(&argv, false).contains("--project-id docs"));

    let Some((_fx, ctx)) = fixture_or_skip("current_project_reaches_launched_commands") else {
        return;
    };
    let app = home(ctx);
    let (argv, _) = super::launch::resolve(&Draft::new(CommandId::Scan), &app.ctx).unwrap();
    assert!(!super::launch::command_line(&argv, false).contains("--project-id"));
}

// DESIGN.md §6 Row columns and §8.1: the cost tag ends one cell before the border (the last
// cell is padding); the cost mark is the bare $ in the list and its meaning is on the context
// line of a paid command; the top block starts with the next step and holds the code folder.
#[test]
fn home_matches_the_design_rows() {
    let Some((fx, ctx)) = fixture_or_skip("home_matches_the_design_rows") else {
        return;
    };
    let runs = fx.root.join("repo/.deepsec/data/web-store/runs");
    std::fs::create_dir_all(&runs).unwrap();
    std::fs::write(
        runs.join("20261124131502-a1b2c3d4e5f60718.json"),
        r#"{"runId":"20261124131502-a1b2c3d4e5f60718","projectId":"web-store","createdAt":"2026-11-24T13:15:02.000Z","type":"scan","phase":"done","stats":{}}"#,
    )
    .unwrap();
    let mut app = home(ctx);
    let rows = render(&mut app, 120, 36);
    let all = rows.join("\n");
    let init = rows.iter().find(|r| r.contains("   init ")).unwrap();
    let cells: Vec<char> = init.chars().collect();
    assert_eq!(cells[71], '┃', "{init}");
    assert_eq!(cells[70], ' ', "{init}");
    // The cost mark is the bare $ (its meaning is in help and on the
    // context line of a paid command).
    assert!(init.contains("audit $ "), "{init}");
    assert!(
        !rows
            .iter()
            .any(|r| r.contains('┃') && r.contains("costs money")),
        "{all}"
    );
    // The top block starts with the next step and ends with the code folder.
    assert!(rows[1].contains("Next: "), "{all}");
    // The folder deepsec reads (the config's declared root), which Home's
    // request uses (guidance::request_root), not project.json's rootPath.
    assert!(
        all.contains(&format!("Code folder  {}", fx.root.join("repo").display())),
        "{all}"
    );
    key(&mut app, KeyCode::Char('g'));
    let mut seen = Vec::new();
    for _ in 0..20 {
        seen.push(app.context_text().join(" "));
        key(&mut app, KeyCode::Down);
    }
    let process = seen
        .iter()
        .find(|c| c.starts_with("An AI agent reads each candidate"))
        .unwrap();
    assert!(process.ends_with("$ Uses AI and costs money."), "{process}");
    let scan = seen
        .iter()
        .find(|c| c.starts_with("Records candidate"))
        .unwrap();
    assert!(!scan.contains("costs money"), "{scan}");
}

// DESIGN.md §3: with the ASCII glyph set every cell the shell draws is ASCII: hints (the run view's
// 'stop run…'), the help overlay, Home while it loads, notes.
#[test]
fn ascii_mode_draws_only_ascii() {
    let Some((_fx, mut ctx)) = fixture_with_or_skip("ascii_mode_draws_only_ascii", 3) else {
        return;
    };
    ctx.theme = crate::ui::theme::Theme::new(false, true);
    let non_ascii = |rows: &[String]| -> Vec<String> {
        rows.iter().filter(|r| !r.is_ascii()).cloned().collect()
    };
    // Home before its load arrived, then loaded.
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    let bad = non_ascii(&render(&mut app, 120, 36));
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    app.wait_jobs();
    for (w, h) in [(80, 24), (120, 36)] {
        let bad = non_ascii(&render(&mut app, w, h));
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }
    key(&mut app, KeyCode::Char('?'));
    for _ in 0..40 {
        let bad = non_ascii(&render(&mut app, 120, 36));
        assert!(bad.is_empty(), "{}", bad.join("\n"));
        key(&mut app, KeyCode::Down);
    }
    key(&mut app, KeyCode::Esc);
    let rows = render(&mut app, 120, 36);
    assert!(non_ascii(&rows).is_empty());
    // The run view's hints while a run is going.
    let line =
        crate::ui::widgets::hint_line(&app.ctx.theme, &[super::keys::KeyId::Stop], 80).to_string();
    assert!(
        line.is_ascii() && line.contains("esc stop run..."),
        "{line}"
    );
}

// DESIGN.md §5 hint priority, Settings form: help, review and run, move, edit, back, presets,
// advanced, default, quit; keys the table does not list come after the listed ones.
#[test]
fn form_hints_follow_the_priority_table() {
    let Some((_fx, ctx)) = fixture_or_skip("form_hints_follow_the_priority_table") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 11);
    key(&mut app, KeyCode::Enter);
    goto_flag(&mut app, "--min-severity");
    let hints = render(&mut app, 200, 36)[35].clone();
    let order = [
        "? help",
        "r review and run",
        "↑↓ move",
        "enter edit",
        "esc back",
        "s presets",
        "a advanced",
        "d default",
        "←→ change",
        "q quit",
    ];
    let pos: Vec<usize> = order
        .iter()
        .map(|o| hints.find(o).unwrap_or_else(|| panic!("{o}: {hints}")))
        .collect();
    assert!(pos.windows(2).all(|w| w[0] < w[1]), "{hints}");
}

// DESIGN.md §4: above 160 columns prose wraps at 100 cells inside its pane: the help text.
#[test]
fn prose_wraps_at_100_cells_above_160_columns() {
    let Some((_fx, ctx)) = fixture_or_skip("prose_wraps_at_100_cells_above_160_columns") else {
        return;
    };
    let mut app = home(ctx);
    key(&mut app, KeyCode::Char('?'));
    let rows = render(&mut app, 300, 40);
    let quit = rows
        .iter()
        .find(|r| r.contains("Quit deepsec-tui."))
        .unwrap();
    // The key column is 10 cells; the text after it takes at most 90.
    let start = quit.find("Quit deepsec-tui.").unwrap();
    let end = quit[start..].find("  ").map_or(quit.len(), |e| start + e);
    let used = quit[start..end].chars().count();
    assert!(used <= 90, "{used}: {quit}");
}

// A command opened before Home has loaded the project list still gets the current
// project (the first, as Home picks it), in the Review's command line and at launch.
#[test]
fn command_opened_before_projects_load_gets_the_current_project() {
    let (fx, ctx) = fixture_with(3, false);
    // No wait_jobs: Home's project load has not been delivered.
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    assert!(app.ctx.projects.is_empty());
    home_to(&mut app, 3);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    let all = render(&mut app, 120, 36).join("\n");
    assert!(all.contains("--project-id api"), "{all}");
    let o = key(&mut app, KeyCode::Enter);
    let log = ran(&fx, &mut app, o);
    assert!(log.contains("[--project-id] [api]"), "{log}");
    assert_eq!(app.ctx.project.as_deref(), Some("api"));
}

// DESIGN.md §8.5: the settings are saved as last used at every launch; a store error is a note and
// never blocks the launch.
#[test]
fn launch_saves_last_used_settings() {
    let Some((fx, mut ctx)) = fixture_or_skip("launch_saves_last_used_settings") else {
        return;
    };
    let dir = fx.root.join("presets");
    ctx.presets_dir = Some(dir.clone());
    let ws = ctx.workspace.as_ref().unwrap().dir.clone();
    let mut app = home(ctx);
    home_to(&mut app, 3);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    let o = key(&mut app, KeyCode::Enter);
    ran(&fx, &mut app, o);
    let store = crate::presets::PresetStore::load(&dir).unwrap();
    assert!(store.last_used("scan", &ws).is_some());

    let Some((fx, mut ctx)) = fixture_or_skip("launch_saves_last_used_settings") else {
        return;
    };
    let file = fx.root.join("not-a-dir");
    std::fs::write(&file, "x").unwrap();
    ctx.presets_dir = Some(file);
    let mut app = home(ctx);
    home_to(&mut app, 3);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    let o = key(&mut app, KeyCode::Enter);
    ran(&fx, &mut app, o);
    assert!(
        app.note().unwrap().text.starts_with("Could not save"),
        "{:?}",
        app.note()
    );
}

// DESIGN.md §5: ctrl+c in type mode cancels typing and never quits; type mode shows its own hints.
#[test]
fn ctrl_c_cancels_typing_and_type_hints_show() {
    let Some((_fx, ctx)) = fixture_or_skip("ctrl_c_cancels_typing_and_type_hints_show") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 11);
    key(&mut app, KeyCode::Enter);
    goto_flag(&mut app, "--out");
    key(&mut app, KeyCode::Enter);
    typ(&mut app, "abc");
    let rows = render(&mut app, 80, 24);
    assert!(
        rows[23].contains("enter save   esc cancel   F1 help"),
        "{}",
        rows[23]
    );
    assert!(!rows[23].contains("? help"), "{}", rows[23]);
    assert!(matches!(ctrl(&mut app, 'c'), Outcome::Continue));
    assert_eq!(app.titles(), vec!["Home", "Settings"]);
    assert!(!render(&mut app, 80, 24).join("\n").contains("abc"));
}

// DESIGN.md §6: enter on a choice row opens the option list and never changes a value; enter picks.
#[test]
fn enter_on_choice_row_opens_option_list() {
    let Some((_fx, ctx)) = fixture_or_skip("enter_on_choice_row_opens_option_list") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 11);
    key(&mut app, KeyCode::Enter);
    goto_flag(&mut app, "--min-severity");
    key(&mut app, KeyCode::Enter);
    let all = render(&mut app, 120, 36).join("\n");
    assert!(all.contains("(•)"), "{all}");
    assert!(!all.contains("? help"), "{all}");
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.titles(), vec!["Home", "Settings"]);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    let all = render(&mut app, 120, 36).join("\n");
    assert!(all.contains("--min-severity"), "{all}");
}

// DESIGN.md §5: q with changed settings opens the discard dialog, safe button first.
#[test]
fn quit_with_changes_asks_first() {
    let Some((_fx, ctx)) = fixture_or_skip("quit_with_changes_asks_first") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 11);
    key(&mut app, KeyCode::Enter);
    goto_flag(&mut app, "--out");
    key(&mut app, KeyCode::Enter);
    typ(&mut app, "x.json");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(
        key(&mut app, KeyCode::Char('q')),
        Outcome::Continue
    ));
    let all = render(&mut app, 80, 24).join("\n");
    assert!(
        all.contains("Discard 1 changed setting?") && all.contains("[ Keep editing ]"),
        "{all}"
    );
    assert!(!all.contains("? help"), "{all}");
    key(&mut app, KeyCode::Char('?'));
    assert!(!app.help_open());
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles(), vec!["Home", "Settings"]);
    key(&mut app, KeyCode::Char('q'));
    key(&mut app, KeyCode::Right);
    assert!(matches!(key(&mut app, KeyCode::Enter), Outcome::Quit(_)));
}

// DESIGN.md §6 Row columns and Validation: cursor at b+1, changed marker at b+2, label at b+4; the
// error line sits directly under its field from the label column.
#[test]
fn form_rows_use_the_shared_columns() {
    let Some((_fx, ctx)) = fixture_or_skip("form_rows_use_the_shared_columns") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 11);
    key(&mut app, KeyCode::Enter);
    goto_flag(&mut app, "--out");
    key(&mut app, KeyCode::Enter);
    typ(&mut app, "-");
    key(&mut app, KeyCode::Enter);
    let rows = render(&mut app, 80, 24);
    let i = rows.iter().position(|r| r.contains("Save to")).unwrap();
    let cells: Vec<char> = rows[i].chars().collect();
    assert_eq!(cells[1], '›', "{}", rows[i]);
    assert_eq!(cells[2], '●', "{}", rows[i]);
    assert_eq!(cells[3], ' ', "{}", rows[i]);
    assert_eq!(cells[4], 'S', "{}", rows[i]);
    let next: Vec<char> = rows[i + 1].chars().collect();
    assert_eq!(next[4], '✗', "{}", rows[i + 1]);
}

struct Going;
impl super::screen::Screen for Going {
    fn title(&self) -> String {
        "Run".into()
    }
    fn keys(&self) -> Vec<super::keys::KeyId> {
        Vec::new()
    }
    fn on_key(&mut self, _k: super::keys::KeyId, _e: &KeyEvent, _c: &Ctx) -> super::screen::Action {
        super::screen::Action::None
    }
    fn draw(&mut self, _f: &mut ratatui::Frame, _a: ratatui::layout::Rect, _c: &Ctx) {}
    fn run_going(&self) -> bool {
        true
    }
}

/// A run view whose child could not start: it says so when it is put on the stack, or on its
/// first tick (a start that fails later, off the UI thread).
struct FailsToStart {
    later: bool,
}
impl super::screen::Screen for FailsToStart {
    fn title(&self) -> String {
        "Run".into()
    }
    fn keys(&self) -> Vec<super::keys::KeyId> {
        Vec::new()
    }
    fn on_key(&mut self, _k: super::keys::KeyId, _e: &KeyEvent, _c: &Ctx) -> super::screen::Action {
        super::screen::Action::None
    }
    fn draw(&mut self, _f: &mut ratatui::Frame, _a: ratatui::layout::Rect, _c: &Ctx) {}
    fn on_enter(&mut self, _c: &Ctx) -> super::screen::Action {
        if self.later {
            return super::screen::Action::None;
        }
        super::screen::Action::StartFailed("No such file or directory (os error 2)".into())
    }
    fn on_tick(&mut self, _c: &Ctx) -> super::screen::Action {
        super::screen::Action::StartFailed("Permission denied (os error 13)".into())
    }
}

// DESIGN.md §8.11 Launch failure: a run view whose child could not start hands the
// reason to the shell, which stays on the Review with '✗ Could not start deepsec: <reason>.'; a
// start that works makes the stack [Home, Run].
#[test]
fn failed_start_keeps_the_review_with_the_reason() {
    let Some((_fx, ctx)) = fixture_or_skip("failed_start_keeps_the_review_with_the_reason") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 3);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    let wizard = app.titles();
    assert_eq!(wizard.last().map(String::as_str), Some("Review"));
    let o = app.launch_screen(Box::new(FailsToStart { later: false }));
    assert!(matches!(o, Outcome::Continue));
    assert_eq!(app.titles(), wizard);
    let n = app.note().unwrap();
    assert_eq!(n.kind, super::screen::NoteKind::Err);
    assert_eq!(
        n.text,
        "Could not start deepsec: No such file or directory (os error 2)."
    );
    // A failure reported after the start (off the UI thread) also returns to the Review.
    let o = app.launch_screen(Box::new(FailsToStart { later: true }));
    assert!(matches!(o, Outcome::Continue));
    assert_eq!(app.titles(), vec!["Home", "Run"]);
    app.tick();
    assert_eq!(app.titles(), wizard);
    assert_eq!(
        app.note().unwrap().text,
        "Could not start deepsec: Permission denied (os error 13)."
    );
    // The present path: a run view that starts replaces the wizard.
    app.launch_screen(Box::new(Going));
    assert_eq!(app.titles(), vec!["Home", "Run"]);
}

// DESIGN.md §4: below 80x24 a going run keeps running; q and ctrl+c do nothing there.
#[test]
fn too_small_with_a_run_going() {
    let Some((_fx, ctx)) = fixture_or_skip("too_small_with_a_run_going") else {
        return;
    };
    let mut app = home(ctx);
    app.push(Box::new(Going));
    let all = render(&mut app, 70, 20).join("\n");
    assert!(all.contains("A run is going"), "{all}");
    assert!(matches!(
        key(&mut app, KeyCode::Char('q')),
        Outcome::Continue
    ));
    assert!(matches!(ctrl(&mut app, 'c'), Outcome::Continue));
}

// DESIGN.md §4: a message wraps to up to 3 context rows; a paged one shows the next rows on the next
// key instead of acting.
#[test]
fn context_line_wraps_and_pages() {
    let Some((_fx, ctx)) = fixture_or_skip("context_line_wraps_and_pages") else {
        return;
    };
    let mut app = home(ctx);
    let long = "word ".repeat(80);
    let _ = app.apply(
        0,
        super::screen::Action::NotePaged(super::screen::Note {
            kind: super::screen::NoteKind::Warn,
            text: long.clone(),
        }),
    );
    let rows = render(&mut app, 80, 24);
    assert!(
        rows[22].contains("any key shows more"),
        "{}",
        rows.join("\n")
    );
    assert!(rows[20].contains("word"), "{}", rows.join("\n"));
    key(&mut app, KeyCode::Down);
    assert!(app.note().is_some());
    // Final gate D3: a message that was not asked to page pages too when
    // it does not fit, instead of ending in a cut word.
    let _ = app.apply(0, super::screen::Action::warn(long));
    let rows = render(&mut app, 80, 24);
    assert!(
        rows[22].contains("any key shows more"),
        "{}",
        rows.join("\n")
    );
    key(&mut app, KeyCode::Down);
    assert!(app.note().is_some());
}

// DESIGN.md §8.3: the model cursor starts on the last launch of the command, else the Pi default,
// which is marked; providers are labelled 'added by you' only when they are.
#[test]
fn model_cursor_starts_on_last_used_then_pi_default() {
    let Some((fx, ctx)) = fixture_or_skip("model_cursor_starts_on_last_used_then_pi_default")
    else {
        return;
    };
    let mut app = home(ctx);
    key(&mut app, KeyCode::Enter);
    let all = render(&mut app, 120, 36).join("\n");
    assert!(all.contains("›  a1 (your Pi default)"), "{all}");
    // Launch process with beta/b1; next time the cursor starts there.
    key(&mut app, KeyCode::Char('/'));
    typ(&mut app, "b1");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Right);
    let o = key(&mut app, KeyCode::Enter);
    ran(&fx, &mut app, o);
    let mut app2 = App::new(
        {
            let mut c = Ctx::for_tests();
            std::mem::swap(&mut c, &mut app.ctx);
            c
        },
        Box::new(HomeScreen::new()),
    );
    app2.wait_jobs();
    key(&mut app2, KeyCode::Enter);
    let all = render(&mut app2, 120, 36).join("\n");
    assert!(all.contains("›  b1"), "{all}");
}

// Observed fault: a provider with only a models.json override must not read 'added by you'.
#[test]
fn provider_label_tells_the_truth() {
    use crate::config::{Model, ModelEntry, Provider, Source};
    let Some((_fx, mut ctx)) = fixture_or_skip("provider_label_tells_the_truth") else {
        return;
    };
    let mut cfg = (*ctx.config().unwrap()).clone();
    cfg.providers.push(Provider {
        name: "gamma".into(),
        models: vec![Model {
            entry: ModelEntry {
                id: "g1".into(),
                ..ModelEntry::default()
            },
            source: Source::Catalog,
        }],
        user_defined: true,
        builtin: true,
    });
    ctx.pi = PiState::Loaded(std::sync::Arc::new(cfg));
    let mut app = home(ctx);
    key(&mut app, KeyCode::Enter);
    let rows = render(&mut app, 120, 36);
    let g = rows.iter().find(|r| r.contains(" gamma")).unwrap();
    assert!(!g.contains("added by you"), "{g}");
    let a = rows.iter().find(|r| r.contains(" alpha")).unwrap();
    assert!(a.contains("added by you in models.json"), "{a}");
}

// DESIGN.md §8.3: the provider label tells per provider where it comes from: a
// built-in provider whose models models.json changes is not 'added by you'; heading and detail
// pane agree.
#[test]
fn provider_label_names_built_in_providers_changed_in_models_json() {
    use crate::config::{Model, ModelEntry, Provider, Source};
    let Some((_fx, mut ctx)) =
        fixture_or_skip("provider_label_names_built_in_providers_changed_in_models_json")
    else {
        return;
    };
    let mut cfg = (*ctx.config().unwrap()).clone();
    let model = |id: &str, source| Model {
        entry: ModelEntry {
            id: id.into(),
            ..ModelEntry::default()
        },
        source,
    };
    cfg.providers.insert(
        0,
        Provider {
            name: "delta".into(),
            models: vec![model("d1", Source::Catalog), model("d2", Source::UserFile)],
            user_defined: true,
            builtin: true,
        },
    );
    ctx.pi = PiState::Loaded(std::sync::Arc::new(cfg));
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('g'));
    let rows = render(&mut app, 120, 36);
    let d = rows.iter().find(|r| r.contains(" delta")).unwrap();
    assert!(!d.contains("added by you"), "{d}");
    assert!(d.contains("built into Pi, changed in models.json"), "{d}");
}

// DESIGN.md §8.3: without a Pi default level the thinking cursor starts on medium (or the nearest
// supported level below), never on the deepsec default row.
#[test]
fn thinking_cursor_without_pi_default_starts_on_medium() {
    let Some((_fx, ctx)) = fixture_or_skip("thinking_cursor_without_pi_default_starts_on_medium")
    else {
        return;
    };
    let mut ctx = ctx;
    let mut cfg = (*ctx.config().unwrap()).clone();
    cfg.default_thinking_level = None;
    ctx.pi = PiState::Loaded(std::sync::Arc::new(cfg));
    let draft = Draft::new(CommandId::Process);
    let levels: Vec<String> = ["off", "minimal", "medium", "high"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let t = super::screens::thinking::ThinkingScreen::new(draft.clone(), &levels, &ctx);
    assert_eq!(t.selected(), Some(ThinkingLevel::Medium));
    let levels: Vec<String> = ["off", "minimal", "high"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let t = super::screens::thinking::ThinkingScreen::new(draft, &levels, &ctx);
    assert_eq!(t.selected(), Some(ThinkingLevel::Minimal));
}

// DESIGN.md §4 Clip rule: every state of the shell screens at 80x24, 100x30, 120x36 and 160x40
// draws no text cut without the ellipsis and nothing over a box side.
#[test]
fn golden_clip_rule_for_shell_screens() {
    type Step = fn(&mut App);
    let steps: Vec<(&str, Step)> = vec![
        ("home", |_| {}),
        ("help", |a| {
            key(a, KeyCode::Char('?'));
        }),
        ("models", |a| {
            key(a, KeyCode::Enter);
        }),
        ("models-empty", |a| {
            key(a, KeyCode::Enter);
            key(a, KeyCode::Char('/'));
            typ(a, "zzzz-no-such-model-with-a-long-name");
        }),
        ("thinking", |a| {
            key(a, KeyCode::Enter);
            key(a, KeyCode::Enter);
        }),
        ("form-process", |a| {
            for _ in 0..3 {
                key(a, KeyCode::Enter);
            }
        }),
        ("form-advanced-error", |a| {
            for _ in 0..3 {
                key(a, KeyCode::Enter);
            }
            key(a, KeyCode::Char('a'));
            goto_flag(a, "--limit");
            key(a, KeyCode::Enter);
            typ(
                a,
                "a-long-invalid-value-that-is-not-a-number-at-all-and-keeps-going",
            );
            key(a, KeyCode::Enter);
            key(a, KeyCode::Char('r'));
        }),
        ("form-export-options", |a| {
            home_to(a, 11);
            key(a, KeyCode::Enter);
            goto_flag(a, "--min-severity");
            key(a, KeyCode::Enter);
        }),
        ("discard", |a| {
            home_to(a, 11);
            key(a, KeyCode::Enter);
            key(a, KeyCode::Char(' '));
            goto_flag(a, "--out");
            key(a, KeyCode::Enter);
            typ(a, &"long/".repeat(40));
            key(a, KeyCode::Enter);
            key(a, KeyCode::Char('q'));
        }),
        ("review-process", |a| {
            for _ in 0..3 {
                key(a, KeyCode::Enter);
            }
            key(a, KeyCode::Char('r'));
        }),
        ("review-export-long", |a| {
            home_to(a, 11);
            key(a, KeyCode::Enter);
            goto_flag(a, "--out");
            key(a, KeyCode::Enter);
            typ(a, &"z".repeat(300));
            key(a, KeyCode::Enter);
            key(a, KeyCode::Char('r'));
        }),
        ("review-enrich", |a| {
            home_to(a, 7);
            key(a, KeyCode::Enter);
            key(a, KeyCode::Char('r'));
            a.wait_jobs();
        }),
        ("review-init", |a| {
            home_to(a, 0);
            for _ in 0..3 {
                key(a, KeyCode::Enter);
            }
            key(a, KeyCode::Char('r'));
        }),
        ("error-workspace", |a| {
            let e = ErrorScreen::no_workspace(&a.ctx, true);
            a.push(Box::new(e));
        }),
        ("error-deepsec", |a| {
            a.push(Box::new(ErrorScreen::no_deepsec(&a.ctx)));
        }),
        ("error-pi", |a| {
            a.ctx.pi = PiState::Failed {
                message: "bad \u{1b}[31mjson\nat line 3 ".repeat(20),
            };
            let e = ErrorScreen::pi(&a.ctx, false);
            a.push(Box::new(e));
        }),
    ];
    let mut faults = Vec::new();
    for (name, step) in &steps {
        for (w, h) in [(80u16, 24u16), (100, 30), (120, 36), (160, 40)] {
            let Some((_fx, ctx)) = fixture_with_or_skip("golden_clip_rule_for_shell_screens", 3)
            else {
                return;
            };
            let mut app = home(ctx);
            app.ctx.size = (w, h);
            step(&mut app);
            if let Err(e) = crate::ui::cliptest::check(w, h, |f| app.draw(f)) {
                faults.push(format!("{name} at {w}x{h}:\n{e}"));
            }
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

// A missing deepsec keeps the review screen and names the command line.
#[test]
fn missing_program_keeps_review() {
    let Some((_fx, mut ctx)) = fixture_or_skip("missing_program_keeps_review") else {
        return;
    };
    ctx.program = "/nonexistent/deepsec".into();
    let mut app = home(ctx);
    home_to(&mut app, 3);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    assert!(matches!(key(&mut app, KeyCode::Enter), Outcome::Continue));
    assert_eq!(app.titles().last().unwrap(), "Review");
    assert!(
        app.note().unwrap().text.contains("deepsec scan"),
        "{:?}",
        app.note()
    );
}

// Seam (presets screen and shell): the form's s key opens the presets kept in the injected
// presets folder of Ctx, never the user's own config folder.
#[test]
fn form_presets_key_uses_the_ctx_presets_folder() {
    let Some((fx, mut ctx)) = fixture_or_skip("form_presets_key_uses_the_ctx_presets_folder")
    else {
        return;
    };
    let dir = fx.root.join("presets");
    ctx.presets_dir = Some(dir.clone());
    let mut store = crate::presets::PresetStore::load(&dir).unwrap();
    store
        .save_named(
            "nightly-from-the-test-folder",
            crate::presets::Settings {
                command: "export".into(),
                model: None,
                thinking: None,
                values: Default::default(),
            },
            crate::presets::Overwrite::No,
            1_700_000_000,
        )
        .unwrap();
    let mut app = home(ctx);
    home_to(&mut app, 11);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('s'));
    app.wait_jobs();
    assert_eq!(app.titles(), vec!["Home", "Settings", "Presets"]);
    let all = render(&mut app, 120, 36).join("\n");
    assert!(all.contains("nightly-from-the-test-folder"), "{all}");
}

// Seam (presets screen and shell): a launch records the last used settings once, under the key
// the presets screen and the model picker read, also without a workspace (init).
#[test]
fn launch_records_last_used_where_the_presets_screen_reads_it() {
    let Some((fx, mut ctx)) =
        fixture_or_skip("launch_records_last_used_where_the_presets_screen_reads_it")
    else {
        return;
    };
    let dir = fx.root.join("presets");
    ctx.presets_dir = Some(dir.clone());
    ctx.workspace = None;
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    home_to(&mut app, 0);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Right);
    plan_of(key(&mut app, KeyCode::Enter));
    app.wait_jobs();
    let store = crate::presets::PresetStore::load(&dir).unwrap();
    let key_dir = super::screens::presets::last_used_key(&app.ctx);
    let last = store.last_used("init", &key_dir).expect("init recorded");
    assert_eq!(
        last.settings.model.as_ref().map(|m| m.id.as_str()),
        Some("a1")
    );
}

// DESIGN.md §8.5: recording the last used settings runs as a background job, never on the
// interface thread; a presets lock held elsewhere (PresetError::Busy) neither blocks nor delays the
// launch and shows as the warning note once the job ends.
#[test]
fn a_busy_presets_store_never_delays_the_launch() {
    use std::os::unix::io::AsRawFd;
    let Some((fx, mut ctx)) = fixture_or_skip("a_busy_presets_store_never_delays_the_launch")
    else {
        return;
    };
    let dir = fx.root.join("presets");
    std::fs::create_dir_all(&dir).unwrap();
    ctx.presets_dir = Some(dir.clone());
    ctx.workspace = None;
    let holder = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(crate::presets::LOCK_NAME))
        .unwrap();
    // SAFETY: flock on a descriptor this test owns.
    assert_eq!(unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_EX) }, 0);
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    home_to(&mut app, 0);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Right);
    let started = std::time::Instant::now();
    plan_of(key(&mut app, KeyCode::Enter));
    let took = started.elapsed();
    assert!(
        took < crate::presets::LOCK_WAIT,
        "the launch waited {took:?} for the presets lock"
    );
    app.wait_jobs();
    drop(holder);
    let note = app.note().expect("a warning note");
    assert_eq!(note.kind, super::screen::NoteKind::Warn, "{note:?}");
    assert!(
        note.text
            .starts_with("Could not save these settings as the last used ones: ")
            && note.text.contains("being changed by another deepsec-tui"),
        "{note:?}"
    );
}

// Seam (shell and run view): metrics and export run on all projects when their project field is
// empty; nothing adds --project-id, and the review recap and the run box title say 'all projects'.
#[test]
fn metrics_and_export_say_all_projects() {
    for (row, cmd) in [(13, "metrics"), (11, "export")] {
        let Some((fx, mut app)) = home3("metrics_and_export_say_all_projects") else {
            return;
        };
        home_to(&mut app, row);
        key(&mut app, KeyCode::Enter);
        if app.titles().last().unwrap() == "Settings" {
            key(&mut app, KeyCode::Char('r'));
        }
        assert_eq!(app.titles().last().unwrap(), "Review");
        let all = render(&mut app, 120, 36).join(
            "
",
        );
        assert!(all.contains("Project     all projects"), "{all}");
        let o = key(&mut app, KeyCode::Enter);
        let log = ran(&fx, &mut app, o);
        assert!(!log.contains("--project-id"), "{log}");
        let all = render(&mut app, 120, 36).join(
            "
",
        );
        assert!(all.contains(&format!("{cmd} · all projects")), "{all}");
    }
}

// DESIGN.md §8.4 exclusive group: process 'Files to investigate' is one group built from the
// rule that validates it: at 120+ columns a heading and a radio row per option, below 120 one
// choice row with the short label; a chosen option that takes a value shows its sub-field, which
// must be filled before the review, and the value reaches the command line.
#[test]
fn process_files_to_investigate_is_one_group() {
    let Some((_fx, ctx)) = fixture_or_skip("process_files_to_investigate_is_one_group") else {
        return;
    };
    let mut app = home(ctx);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    let wide = render(&mut app, 120, 36).join("\n");
    assert!(wide.contains("Files to investigate"), "{wide}");
    assert!(
        wide.contains("(•) All files waiting for investigation"),
        "{wide}"
    );
    for o in [
        "( ) Files changed since a git ref",
        "( ) Staged changes (git index)",
        "( ) Unstaged and untracked files",
        "( ) Only these files",
        "( ) Files listed in a text file",
    ] {
        assert!(wide.contains(o), "{o}\n{wide}");
    }
    let narrow = render(&mut app, 100, 30).join("\n");
    assert!(narrow.contains("‹ All waiting files ›"), "{narrow}");
    assert!(!narrow.contains("( ) Files changed"), "{narrow}");
    render(&mut app, 120, 36);
    // enter on the group opens its option list; the second option is the git ref.
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    let s = render(&mut app, 120, 36).join("\n");
    assert!(s.contains("(•) Files changed since a git ref"), "{s}");
    assert!(s.contains("Git ref"), "{s}");
    assert!(
        s.contains("Enter a git ref, such as origin/main or HEAD~3."),
        "{s}"
    );
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(app.titles().last().unwrap(), "Settings");
    // The cursor jumped to the sub-field; type the ref.
    key(&mut app, KeyCode::Enter);
    typ(&mut app, "origin/main");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(app.titles().last().unwrap(), "Review");
    let s = render(&mut app, 120, 36).join("\n");
    assert!(s.contains("--diff origin/main"), "{s}");
}

// DESIGN.md §8.4: export 'Format' is one group too; the default sends no flag, the folder
// option sends --format md-dir.
#[test]
fn export_format_is_one_group() {
    let Some((_fx, ctx)) = fixture_or_skip("export_format_is_one_group") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 11);
    key(&mut app, KeyCode::Enter);
    let wide = render(&mut app, 120, 36).join("\n");
    assert!(wide.contains("(•) One JSON file"), "{wide}");
    assert!(wide.contains("( ) A folder of markdown files"), "{wide}");
    let narrow = render(&mut app, 80, 24).join("\n");
    assert!(narrow.contains("One JSON file"), "{narrow}");
    key(&mut app, KeyCode::Char(' '));
    let narrow = render(&mut app, 80, 24).join("\n");
    assert!(narrow.contains("Markdown folder"), "{narrow}");
    // The flag of the chosen option is in the setting's help (?).
    key(&mut app, KeyCode::Char('?'));
    let help = render(&mut app, 120, 36).join("\n");
    assert!(help.contains("--format md-dir"), "{help}");
}

// DESIGN.md §8.3: a built-in provider that models.json redefines completely is not 'added by you'.
#[test]
fn built_in_provider_redefined_in_models_json_is_not_added_by_you() {
    use crate::config::{Model, ModelEntry, Provider, Source};
    let Some((_fx, mut ctx)) =
        fixture_or_skip("built_in_provider_redefined_in_models_json_is_not_added_by_you")
    else {
        return;
    };
    let mut cfg = (*ctx.config().unwrap()).clone();
    let model = |id: &str| Model {
        entry: ModelEntry {
            id: id.into(),
            ..ModelEntry::default()
        },
        source: Source::UserFile,
    };
    cfg.providers.insert(
        0,
        Provider {
            name: "delta".into(),
            models: vec![model("d1"), model("d2")],
            user_defined: true,
            builtin: true,
        },
    );
    ctx.pi = PiState::Loaded(std::sync::Arc::new(cfg));
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('g'));
    let rows = render(&mut app, 120, 36);
    let d = rows.iter().find(|r| r.contains(" delta")).unwrap();
    assert!(!d.contains("added by you"), "{d}");
    assert!(d.contains("built into Pi, changed in models.json"), "{d}");
}

/// The Review of a draft, drawn after its background reads arrived.
fn review_rows(ctx: Ctx, draft: Draft, w: u16, h: u16) -> Vec<String> {
    let mut app = home(ctx);
    let r = super::screens::review::ReviewScreen::new(draft, &app.ctx);
    app.push(Box::new(r));
    app.wait_jobs();
    render(&mut app, w, h)
}

fn process_draft() -> Draft {
    let mut d = Draft::new(CommandId::Process);
    d.model = Some(super::draft::ModelChoice {
        provider: "alpha".into(),
        id: "a1".into(),
        name: None,
    });
    d
}

fn write_run(fx: &Fx, id: &str, kind: &str, created: &str, stats: &str) {
    let runs = fx.root.join("repo/.deepsec/data/web-store/runs");
    std::fs::create_dir_all(&runs).unwrap();
    std::fs::write(
        runs.join(format!("{id}.json")),
        format!(
            r#"{{"runId":"{id}","projectId":"web-store","createdAt":"{created}","type":"{kind}","phase":"done","stats":{stats}}}"#
        ),
    )
    .unwrap();
}

// The last-cost line names the newest run of
// the command that has a cost; a newer run without a cost (or of another command)
// does not hide it (screen review #12, DESIGN.md §8.6).
#[test]
fn review_last_cost_comes_from_the_newest_run_with_a_cost() {
    let Some((fx, ctx)) = fixture_or_skip("review_last_cost_comes_from_the_newest_run_with_a_cost")
    else {
        return;
    };
    write_run(
        &fx,
        "20261120100000-aaaaaaaaaaaaaaaa",
        "process",
        "2026-11-20T10:00:00.000Z",
        r#"{"totalCostUsd": 3.5}"#,
    );
    write_run(
        &fx,
        "20261121100000-bbbbbbbbbbbbbbbb",
        "process",
        "2026-11-21T10:00:00.000Z",
        r#"{"totalCostUsd": 11.06}"#,
    );
    write_run(
        &fx,
        "20261122100000-cccccccccccccccc",
        "process",
        "2026-11-22T10:00:00.000Z",
        "{}",
    );
    write_run(
        &fx,
        "20261123100000-dddddddddddddddd",
        "revalidate",
        "2026-11-23T10:00:00.000Z",
        r#"{"totalCostUsd": 0.9}"#,
    );
    let all = review_rows(ctx, process_draft(), 120, 36).join("\n");
    let when = crate::ui::time::iso_short_local("2026-11-21T10:00:00.000Z");
    assert!(
        all.contains(&format!(
            "Your last process run here that recorded a cost: $11.06 (started {when})."
        )),
        "{all}"
    );
}

// Real run records of 2026-11-25: the newest process run was
// killed and recorded no cost, the one before cost $0.0035; a recorded 0 is
// skipped too. The line names that run's start and draws $0.0035, not $0.00.
#[test]
fn review_last_cost_keeps_a_small_cost_and_skips_zero() {
    let Some((fx, ctx)) = fixture_or_skip("review_last_cost_keeps_a_small_cost_and_skips_zero")
    else {
        return;
    };
    write_run(
        &fx,
        "20261125162931-ef69ab4387747ec1",
        "process",
        "2026-11-25T16:29:31.957Z",
        r#"{"filesProcessed": 3, "totalCostUsd": 0.0035469100000000003}"#,
    );
    write_run(
        &fx,
        "20261125163000-aaaaaaaaaaaaaaaa",
        "process",
        "2026-11-25T16:30:00.000Z",
        r#"{"filesProcessed": 0, "totalCostUsd": 0}"#,
    );
    write_run(
        &fx,
        "20261125163229-c462da35b1ac48db",
        "process",
        "2026-11-25T16:32:29.050Z",
        r#"{"filesProcessed": 0}"#,
    );
    let all = review_rows(ctx, process_draft(), 120, 36).join("\n");
    let when = crate::ui::time::iso_short_local("2026-11-25T16:29:31.957Z");
    assert!(
        all.contains(&format!(
            "Your last process run here that recorded a cost: $0.0035 (started {when})."
        )),
        "{all}"
    );
}

// The resume Review names the run once (Resumes) and the
// project once (Project); neither is repeated as a changed setting (screen review #12).
#[test]
fn resume_review_names_run_and_project_once() {
    let Some((_fx, ctx)) = fixture_or_skip("resume_review_names_run_and_project_once") else {
        return;
    };
    let mut d = process_draft();
    d.values
        .insert("run-id".into(), "20261122100000-cccccccccccccccc".into());
    d.values.insert("project-id".into(), "web-store".into());
    let rows = review_rows(ctx, d, 200, 50);
    let all = rows.join("\n");
    assert!(
        all.contains("Resumes     run 20261122100000-cccccccccccccccc"),
        "{all}"
    );
    let spec = CommandId::Process.spec();
    let run_label = spec.field("run-id").unwrap().label;
    assert!(
        !all.contains(run_label),
        "{run_label} listed as a setting:\n{all}"
    );
    // project-id's label is 'Project' too: it appears once, as the Project row.
    assert_eq!(spec.field("project-id").unwrap().label, "Project");
    assert_eq!(all.matches("Project").count(), 1, "{all}");
    assert!(all.contains("All deepsec defaults."), "{all}");
}

// A path in the Review's Details breaks after
// a '/', never inside a folder name (screen review #13, DESIGN.md §8.8).
#[test]
fn review_paths_break_after_a_slash() {
    let Some((fx, ctx)) = fixture_or_skip("review_paths_break_after_a_slash") else {
        return;
    };
    let deep = "/srv/code/with/a/rather/long/folder/name/that/must/wrap/web-store-repository";
    std::fs::write(
        fx.root.join("repo/.deepsec/data/web-store/project.json"),
        format!(r#"{{"projectId":"web-store","rootPath":"{deep}"}}"#),
    )
    .unwrap();
    let rows = review_rows(ctx, Draft::new(CommandId::Scan), 80, 30);
    let start = rows
        .iter()
        .position(|r| r.contains("Project     web-store"))
        .unwrap_or_else(|| panic!("{}", rows.join("\n")));
    let col = rows[start].find("Project").unwrap();
    let mut pieces = vec![
        rows[start][col + 12..]
            .trim_end_matches(['│', '┃', ' '])
            .to_string(),
    ];
    for r in &rows[start + 1..] {
        let label = &r[col..col + 12];
        let value = r[col + 12..].trim_end_matches(['│', '┃', ' ']);
        if !label.trim().is_empty() || value.is_empty() {
            break;
        }
        pieces.push(value.to_string());
    }
    assert!(pieces.len() > 1, "{pieces:?}");
    for p in &pieces[..pieces.len() - 1] {
        assert!(p.ends_with('/') || p.ends_with("  ("), "{pieces:?}");
    }
    assert_eq!(
        pieces.concat().replace(' ', ""),
        format!("web-store({deep})"),
        "{pieces:?}"
    );
}

// The run lock of a resume is held while the run view's child
// runs (a second launch of the run is refused) and dropped once the child
// has exited.
#[test]
fn resume_lock_lives_as_long_as_the_child() {
    let Some((fx, ctx)) = fixture_or_skip("resume_lock_lives_as_long_as_the_child") else {
        return;
    };
    write_run(&fx, "f1", "process", "2026-01-01T00:00:00.000Z", "{}");
    crate::testprog::write_program(&fx.root.join("bin/deepsec"), "#!/bin/sh\nsleep 1\n");
    let mut app = home(ctx);
    let mut d = process_draft();
    d.values.insert("run-id".into(), "f1".into());
    assert!(matches!(app.launch(d.clone()), Outcome::Continue));
    assert_eq!(app.titles(), vec!["Home", "Run"]);
    app.tick();
    assert_eq!(app.holds(), 1);
    let e = super::launch::prepare(&d, &app.ctx).unwrap_err();
    assert!(e.to_string().contains("already running"), "{e}");
    app.wait_jobs();
    app.tick();
    assert_eq!(app.holds(), 0);
    super::launch::tests::eventually_ok(&d, &app.ctx);
}

// Real run: deepsec writes "error" into the record of an interrupted run while its process
// still lives. A resume of that run is refused while the process lives (the process is the
// authority), and allowed once it is gone.
#[test]
fn a_resume_waits_for_a_live_process_whose_record_says_error() {
    let Some((fx, ctx)) =
        fixture_or_skip("a_resume_waits_for_a_live_process_whose_record_says_error")
    else {
        return;
    };
    let mut child = std::process::Command::new("sh")
        .args(["-c", "while :; do sleep 1; done", "deepsec"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    let runs = fx.root.join("repo/.deepsec/data/web-store/runs");
    std::fs::create_dir_all(&runs).unwrap();
    std::fs::write(
        runs.join("f1.json"),
        format!(
            r#"{{"runId":"f1","projectId":"web-store","createdAt":"2026-01-01T00:00:00.000Z","type":"process","phase":"error","pid":{},"stats":{{}}}}"#,
            child.id()
        ),
    )
    .unwrap();
    let mut d = process_draft();
    d.values.insert("run-id".into(), "f1".into());
    d.values.insert("project-id".into(), "web-store".into());
    let refused = super::launch::prepare(&d, &ctx).map(|_| ());
    let _ = child.kill();
    let _ = child.wait();
    let e = refused.unwrap_err();
    assert!(e.to_string().contains("still going"), "{e}");
    super::launch::tests::eventually_ok(&d, &ctx);
}

// A resume whose child cannot start (the program's interpreter is
// missing, so the spawn fails after the lock was taken) releases the run lock
// at once: the Review comes back and the run can be launched again.
#[test]
fn resume_lock_goes_when_the_child_never_starts() {
    let Some((fx, ctx)) = fixture_or_skip("resume_lock_goes_when_the_child_never_starts") else {
        return;
    };
    write_run(&fx, "f1", "process", "2026-01-01T00:00:00.000Z", "{}");
    crate::testprog::write_program(
        &fx.root.join("bin/deepsec"),
        "#!/nonexistent/interpreter\nexit 0\n",
    );
    let mut app = home(ctx);
    let mut d = process_draft();
    d.values.insert("run-id".into(), "f1".into());
    assert!(matches!(app.launch(d.clone()), Outcome::Continue));
    app.wait_jobs();
    app.tick();
    assert_ne!(app.titles().last().unwrap(), "Run", "{:?}", app.titles());
    assert!(
        app.note()
            .unwrap()
            .text
            .starts_with("Could not start deepsec"),
        "{:?}",
        app.note()
    );
    assert_eq!(app.holds(), 0);
    super::launch::tests::eventually_ok(&d, &app.ctx);
}

// A lock held for a hand-over is released by after_handoff, when
// the child has exited and when it could not start. Only init and setup hand
// over today and neither resumes, so the lock is placed directly here.
#[test]
fn handover_lock_goes_when_the_child_has_ended_or_never_started() {
    let Some((fx, ctx)) =
        fixture_or_skip("handover_lock_goes_when_the_child_has_ended_or_never_started")
    else {
        return;
    };
    write_run(&fx, "f1", "process", "2026-01-01T00:00:00.000Z", "{}");
    let mut app = home(ctx);
    let mut d = process_draft();
    d.values.insert("run-id".into(), "f1".into());
    let results: [fn() -> std::io::Result<ExitOutcome>; 2] = [
        || {
            Ok(ExitOutcome {
                code: Some(0),
                signal: None,
            })
        },
        || Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
    ];
    for result in results {
        let (plan, lock) = super::launch::tests::eventually_ok(&d, &app.ctx);
        assert!(lock.is_some());
        app.handoff_hold = lock;
        assert!(super::launch::prepare(&d, &app.ctx).is_err());
        app.after_handoff(&plan, result());
        assert_eq!(app.holds(), 0);
    }
    super::launch::tests::eventually_ok(&d, &app.ctx);
}

// The git facts confirmed on the enrich Review are read again at
// the launch; a push URL changed after the review refuses it and nothing
// starts. A draft that never passed the Review is refused too.
#[test]
fn enrich_launch_refuses_a_remote_changed_after_the_review() {
    let Some((fx, ctx)) =
        fixture_or_skip("enrich_launch_refuses_a_remote_changed_after_the_review")
    else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 7);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    app.wait_jobs();
    typ(&mut app, "push");
    key(&mut app, KeyCode::Enter);
    // The push button is reached with a move key only (D8).
    key(&mut app, KeyCode::Right);
    let data = fx.root.join("repo/.deepsec/data");
    let ok = std::process::Command::new("git")
        .arg("-C")
        .arg(&data)
        .args([
            "config",
            "remote.origin.pushurl",
            "https://other.example.invalid/d.git",
        ])
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let o = key(&mut app, KeyCode::Enter);
    assert!(matches!(o, Outcome::Continue), "{o:?}");
    assert_eq!(app.titles().last().unwrap(), "Review");
    let note = app.note().expect("a refusal").text.clone();
    assert!(note.contains("changed since the review"), "{note}");
    assert!(!fx.root.join("bin/log").exists(), "deepsec was started");
    // D1: the refusal puts the focus back on the safe button and empties
    // the box, so the next enter starts nothing.
    app.wait_jobs();
    let all = render(&mut app, 120, 36).join("\n");
    assert!(all.contains("other.example.invalid"), "{all}");
    key(&mut app, KeyCode::Enter);
    assert_ne!(app.titles().last().unwrap(), "Run");
    assert!(!fx.root.join("bin/log").exists(), "deepsec was started");
    let o = app.launch(Draft::new(CommandId::Enrich));
    assert!(matches!(o, Outcome::Continue), "{o:?}");
    assert!(app.note().unwrap().text.contains("only from its review"));
    assert!(!fx.root.join("bin/log").exists(), "deepsec was started");
}

// The advice ids added for setup and records are routed from Home:
// with no file records, w opens the scan command; paused at the coverage
// check, w opens the guide at its setup section.
#[test]
fn home_routes_the_scan_step_and_the_setup_pause() {
    let Some((fx, ctx)) = fixture_or_skip("home_routes_the_scan_step_and_the_setup_pause") else {
        return;
    };
    write_run(
        &fx,
        "20261120100000-scan",
        "scan",
        "2026-11-20T10:00:00.000Z",
        "{}",
    );
    let mut app = home(ctx);
    assert!(render(&mut app, 120, 36)[1].contains("no file records"));
    key(&mut app, KeyCode::Char('w'));
    let s = render(&mut app, 120, 36).join("\n");
    assert_eq!(app.titles().len(), 2, "{s}");
    assert!(s.contains("deepsec scan"), "{s}");
    while app.titles().len() > 1 {
        key(&mut app, KeyCode::Esc);
    }

    let data = fx.root.join("repo/.deepsec/data/web-store");
    std::fs::create_dir_all(data.join("files")).unwrap();
    std::fs::write(
        data.join("files/a.ts.json"),
        r#"{"filePath":"a.ts","projectId":"web-store","status":"pending","findings":[]}"#,
    )
    .unwrap();
    std::fs::create_dir_all(data.join("setup")).unwrap();
    let phases: serde_json::Map<String, serde_json::Value> =
        ["scaffold", "install", "login", "info", "baseline-scan"]
            .iter()
            .map(|p| (p.to_string(), serde_json::json!({"status": "complete"})))
            .collect();
    std::fs::write(
        data.join("setup/setup-state.json"),
        serde_json::json!({"version": 1, "projectId": "web-store", "phases": phases,
            "lastError": {"phase": "coverage", "code": "NO_SCAN_CANDIDATES",
                "at": "2026-11-21T10:00:00.000Z"}})
        .to_string(),
    )
    .unwrap();
    // Home reads its guidance again when it is on top again.
    key(&mut app, KeyCode::Char('m'));
    key(&mut app, KeyCode::Esc);
    app.wait_jobs();
    let top = render(&mut app, 120, 36)[1].clone();
    assert!(top.contains("Setup paused at the coverage check"), "{top}");
    key(&mut app, KeyCode::Char('w'));
    assert_eq!(app.titles().last().unwrap(), "Guide");
    let s = render(&mut app, 120, 36);
    let first = s
        .iter()
        .position(|l| l.contains("setup: continue an init"))
        .unwrap();
    assert!(first < 6, "{}", s.join("\n"));
}

// Home gathers its guidance again when it is on top again (a screen above it
// left) and after a hand-over ended (a run ends), so the next step follows the workspace.
#[test]
fn home_reads_the_guidance_again_on_return_and_after_a_run() {
    let Some((fx, ctx)) =
        fixture_or_skip("home_reads_the_guidance_again_on_return_and_after_a_run")
    else {
        return;
    };
    write_run(
        &fx,
        "20261120100000-scan",
        "scan",
        "2026-11-20T10:00:00.000Z",
        "{}",
    );
    let mut app = home(ctx);
    let top = |app: &mut App| render(app, 120, 36)[1].clone();
    // No file records yet: not "everything checked" (validation note f).
    assert!(
        top(&mut app).contains("Next: deepsec has no file records"),
        "{}",
        top(&mut app)
    );
    let files = fx.root.join("repo/.deepsec/data/web-store/files");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(
        files.join("a.ts.json"),
        r#"{"filePath":"a.ts","projectId":"web-store","status":"pending","findings":[]}"#,
    )
    .unwrap();
    key(&mut app, KeyCode::Char('p'));
    key(&mut app, KeyCode::Esc);
    app.wait_jobs();
    assert!(
        top(&mut app).contains("Next: 1 file waits"),
        "{}",
        top(&mut app)
    );
    // A hand-over (init) that ended: Home reads again.
    std::fs::write(
        files.join("b.ts.json"),
        r#"{"filePath":"b.ts","projectId":"web-store","status":"pending","findings":[]}"#,
    )
    .unwrap();
    home_to(&mut app, 0);
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter);
    }
    key(&mut app, KeyCode::Char('r'));
    key(&mut app, KeyCode::Right);
    let plan = plan_of(key(&mut app, KeyCode::Enter));
    app.after_handoff(
        &plan,
        Ok(ExitOutcome {
            code: Some(0),
            signal: None,
        }),
    );
    app.wait_jobs();
    assert!(
        top(&mut app).contains("Next: 2 files wait"),
        "{}",
        top(&mut app)
    );
}

// D8 (final gate): enter held on the enrich path, from Home's enrich row,
// from its settings and from the box with push typed, never pushes: enter
// in the box moves to the safe button, and the push button is reached
// only with a move key.
#[test]
fn held_enter_never_pushes_on_enrich() {
    let Some((fx, ctx)) = fixture_or_skip("held_enter_never_pushes_on_enrich") else {
        return;
    };
    let mut app = home(ctx);
    home_to(&mut app, 7);
    for _ in 0..60 {
        key(&mut app, KeyCode::Enter);
        app.wait_jobs();
    }
    assert_ne!(app.titles().last().unwrap(), "Run");
    assert!(!fx.root.join("bin/log").exists(), "deepsec was started");
    let mut app = home(app.ctx);
    home_to(&mut app, 7);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('r'));
    app.wait_jobs();
    typ(&mut app, "push");
    for _ in 0..60 {
        key(&mut app, KeyCode::Enter);
        app.wait_jobs();
        assert_ne!(app.titles().last().unwrap(), "Run");
    }
    assert!(!fx.root.join("bin/log").exists(), "deepsec was started");
}
