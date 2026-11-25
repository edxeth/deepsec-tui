//! Live run view tests: a fake `deepsec` shell script in a temp workspace
//! (lines in the formats of src/run/parse.rs, synthetic run and file
//! records for the disk watcher), driven through the App like a user.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::RunViewScreen;
use crate::app::ctx::Ctx;
use crate::app::draft::{Draft, ModelChoice};
use crate::app::launch::{Launch, LaunchPlan};
use crate::app::screen::NoteKind;
use crate::app::screen::Screen;
use crate::app::screens::home::HomeScreen;
use crate::app::screens::review::ReviewScreen;
use crate::app::{App, Outcome};
use crate::deepsec::{CommandId, ThinkingLevel};
use crate::run::{RunMode, RunPlan};
use crate::ui::theme::{Glyphs, UNICODE};
use crate::ui::widgets::{MIN_COLS, MIN_ROWS};
use crate::workspace;

/// Ctx::for_tests uses the neutral Unicode theme.
const G: &Glyphs = &UNICODE;

const RUN: &str = "20261124131502-a1b2c3d4e5f60718";

struct Fx {
    _tmp: tempfile::TempDir,
    /// The workspace folder (cwd of the child).
    ws: PathBuf,
    program: PathBuf,
}

fn fixture(script: &str) -> (Fx, Ctx) {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let ws = root.join("repo/.deepsec");
    std::fs::create_dir_all(ws.join("data/web-store")).unwrap();
    std::fs::write(
        ws.join("deepsec.config.ts"),
        "export default { projects: [{ id: \"web-store\", root: \"..\" }] };",
    )
    .unwrap();
    std::fs::write(
        ws.join("data/web-store/project.json"),
        r#"{"projectId":"web-store","rootPath":"/x"}"#,
    )
    .unwrap();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = bin.join("deepsec");
    crate::testprog::write_program(&program, script);
    let mut ctx = Ctx::for_tests();
    ctx.start_dir = root.join("repo");
    ctx.workspace = workspace::discover_with_data_root(&root.join("repo"), None).ok();
    assert!(ctx.workspace.is_some());
    ctx.project = Some("web-store".into());
    ctx.program = program.clone().into_os_string();
    (
        Fx {
            _tmp: tmp,
            ws,
            program,
        },
        ctx,
    )
}

fn plan(fx: &Fx, cmd: CommandId) -> LaunchPlan {
    let mut draft = Draft::new(cmd);
    if cmd.spec().field("project-id").is_some() {
        draft.values.insert("project-id".into(), "web-store".into());
    }
    let argv = vec![OsString::from(cmd.name())];
    LaunchPlan {
        draft,
        argv: argv.clone(),
        cwd: fx.ws.clone(),
        // The view must switch this to Monitored itself.
        run: RunPlan::new(argv, &fx.ws, RunMode::Handoff).with_program(&fx.program),
        command_line: format!("deepsec {} --project-id web-store", cmd.name()),
        list: None,
    }
}

fn start_with(ctx: Ctx, screen: impl FnOnce(&Ctx) -> RunViewScreen) -> App {
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    let s = screen(&app.ctx);
    app.push(Box::new(s));
    app
}

fn start(fx: &Fx, ctx: Ctx, cmd: CommandId) -> App {
    let p = plan(fx, cmd);
    start_with(ctx, |c| RunViewScreen::new(p, c))
}

fn screen(app: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
        .collect()
}

fn text(app: &mut App) -> String {
    screen(app, 120, 36).join("\n")
}

fn key(app: &mut App, code: KeyCode) -> Outcome {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn ctrl_c(app: &mut App) -> Outcome {
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
}

/// Deliver background messages until cond holds; panics after 10 s.
fn pump(app: &mut App, what: &str, mut cond: impl FnMut(&mut App, &Outcome) -> bool) -> Outcome {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let mut o = app.poll_jobs();
        if matches!(o, Outcome::Continue) {
            o = app.tick();
        }
        if cond(app, &o) {
            return o;
        }
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for(app: &mut App, needle: &str) {
    pump(app, needle, |a, _| text(a).contains(needle));
}

/// A process that is gone or a zombie.
fn alive(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => false,
        Ok(s) => {
            let state = s.rsplit(')').next().unwrap_or("").trim_start();
            !state.starts_with('Z')
        }
    }
}

fn read_pid(fx: &Fx) -> u32 {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(s) = std::fs::read_to_string(fx.ws.join("pid"))
            && let Ok(p) = s.trim().parse()
        {
            return p;
        }
        assert!(Instant::now() < until, "the fake deepsec wrote no pid");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Shell lines that write a run record with the child's pid and two file
/// records (shapes of cli.mjs runMetaSchema / fileRecordSchema).
fn records(cost_a: &str, cost_b: &str) -> String {
    format!(
        r#"mkdir -p data/web-store/runs data/web-store/files/src
printf '{{"runId":"{RUN}","type":"process","phase":"running","pid":%s,"createdAt":"2026-11-24T13:15:02Z","stats":{{}}}}' $$ > data/web-store/runs/{RUN}.json
printf '{{"filePath":"src/a.ts","status":"analyzed","analysisHistory":[{{"runId":"{RUN}"{cost_a}}}],"findings":[{{"severity":"CRITICAL","vulnSlug":"sqli","title":"t1","producedByRunId":"{RUN}"}},{{"severity":"HIGH","vulnSlug":"xss","title":"t2","producedByRunId":"{RUN}"}}]}}' > data/web-store/files/src/a.ts.json
printf '{{"filePath":"src/b.ts","status":"analyzed","analysisHistory":[{{"runId":"{RUN}"{cost_b}}}],"findings":[{{"severity":"HIGH","vulnSlug":"ssrf","title":"t3","producedByRunId":"{RUN}"}}]}}' > data/web-store/files/src/b.ts.json
"#
    )
}

fn process_script(records: &str, tail: &str) -> String {
    format!(
        r#"#!/bin/sh
echo $$ > pid
{records}
echo 'Processing project web-store'
echo 'Batch 1/2: Processing batch 1/2 (5 files, 2 in flight)'
echo 'Batch 2/2: Processing batch 2/2 (5 files, 2 in flight)'
echo '    Investigation complete (12.0s, 3 turns, 4 tool calls)'
echo '  Batch 1/2 complete: 5 analyses, 2 findings (1 in flight, 1/2 done)'
echo '  Batch 2/2 complete: 5 analyses, 1 findings (0 in flight, 2/2 done)'
echo '  Processing complete: 10 analyses, 3 findings'
{tail}
"#
    )
}

fn done_record() -> String {
    format!(
        r#"printf '{{"runId":"{RUN}","type":"process","phase":"done","pid":%s,"createdAt":"2026-11-24T13:15:02Z","stats":{{"totalCostUsd":0.75}}}}' $$ > data/web-store/runs/{RUN}.json
echo 'Processing complete. Run: {RUN}'"#
    )
}

// §5/§8.7: line-printing commands run in the view (Monitored); init and setup keep the hand-over.
#[test]
fn launch_runs_line_commands_in_the_view_and_hands_over_init() {
    let (fx, ctx) = fixture("#!/bin/sh\n");
    for cmd in [CommandId::Scan, CommandId::Process, CommandId::Export] {
        assert!(
            matches!(super::launch(plan(&fx, cmd), &ctx), Launch::Screen(_)),
            "{cmd:?}"
        );
    }
    for cmd in [CommandId::Init, CommandId::Setup] {
        match super::launch(plan(&fx, cmd), &ctx) {
            Launch::Handoff(p) => assert_eq!(p.run.mode, RunMode::Handoff),
            Launch::Screen(_) => panic!("{cmd:?} must hand over the terminal"),
        }
    }
}

// §8.7: batches from output; findings by severity and cost from the run records; findings end state.
#[test]
fn process_run_shows_counts_from_output_and_disk_and_ends_with_findings() {
    let script = process_script(
        &records(r#","costUsd":0.5"#, r#","costUsd":0.25"#),
        &format!("{}\nexit 0", done_record()),
    );
    let (fx, ctx) = fixture(&script);
    let mut app = start(&fx, ctx, CommandId::Process);
    app.wait_jobs();
    let t = text(&mut app);
    assert!(t.contains("done, 3 new findings"), "{t}");
    assert!(t.contains("Done. 3 new findings. enter opens them."), "{t}");
    assert!(t.contains("2 of 2 done"), "{t}");
    assert!(t.contains("◆ CRIT 1"), "{t}");
    assert!(t.contains("▲ HIGH 2"), "{t}");
    assert!(t.contains("■ MED 0"), "{t}");
    assert!(t.contains("$0.75"), "{t}");
    assert!(t.contains(&format!("Run {RUN}")), "{t}");
    assert!(t.contains("enter open findings"), "{t}");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles().last().unwrap(), "Findings");
}

// A resume (--run-id) is watched from its run id although
// deepsec keeps the old record with the old pid; the counts and the cost
// shown are those of this resume (the work recorded before it is left out),
// and the old phase is not taken for the end (review F20).
#[test]
fn resumed_run_shows_the_disk_counts_and_cost_of_this_resume() {
    let script = format!(
        r#"#!/bin/sh
echo 'Processing project web-store'
sleep 1.2
printf '{{"filePath":"src/b.ts","status":"analyzed","analysisHistory":[{{"runId":"{RUN}","costUsd":0.25}}],"findings":[{{"severity":"CRITICAL","vulnSlug":"sqli","title":"new","producedByRunId":"{RUN}"}}]}}' > data/web-store/files/src/b.ts.json
printf '{{"runId":"{RUN}","type":"process","phase":"done","pid":1111,"createdAt":"2026-11-24T13:15:02Z","completedAt":"2026-11-25T09:00:00Z","stats":{{"totalCostUsd":3.0}}}}' > data/web-store/runs/{RUN}.json
exit 0
"#
    );
    let (fx, ctx) = fixture(&script);
    let data = fx.ws.join("data/web-store");
    std::fs::create_dir_all(data.join("runs")).unwrap();
    std::fs::create_dir_all(data.join("files/src")).unwrap();
    std::fs::write(
        data.join(format!("runs/{RUN}.json")),
        format!(r#"{{"runId":"{RUN}","type":"process","phase":"error","pid":1111,"createdAt":"2026-11-24T13:15:02Z","completedAt":"2026-11-24T13:30:00Z","stats":{{"totalCostUsd":2.5}}}}"#),
    )
    .unwrap();
    std::fs::write(
        data.join("files/src/a.ts.json"),
        format!(r#"{{"filePath":"src/a.ts","status":"analyzed","analysisHistory":[{{"runId":"{RUN}","costUsd":1.0}}],"findings":[{{"severity":"HIGH","vulnSlug":"xss","title":"old","producedByRunId":"{RUN}"}}]}}"#),
    )
    .unwrap();
    let mut p = plan(&fx, CommandId::Process);
    p.draft.values.insert("run-id".into(), RUN.into());
    let mut app = start_with(ctx, |c| RunViewScreen::new(p, c));
    app.wait_jobs();
    let t = text(&mut app);
    assert!(t.contains("$0.25"), "{t}");
    assert!(
        !t.contains("$1.25") && !t.contains("$2.50") && !t.contains("$3.00"),
        "{t}"
    );
    assert!(t.contains("◆ CRIT 1"), "{t}");
    assert!(t.contains("▲ HIGH 0"), "{t}");
    assert!(t.contains(&format!("Run {RUN}")), "{t}");
}

// Brief: cost that is unknown is shown as unknown, never as $0.
#[test]
fn unknown_cost_is_not_shown_as_zero() {
    let script = process_script(&records("", ""), &format!("{}\nexit 0", done_record()));
    let (fx, ctx) = fixture(&script);
    let mut app = start(&fx, ctx, CommandId::Process);
    app.wait_jobs();
    let t = text(&mut app);
    assert!(t.contains("Cost      unknown"), "{t}");
    assert!(!t.contains("$0.00"), "{t}");
}

// Opus final review F22: deepsec records a cost of 0 for a model that reports
// no price (cli.mjs 70411-70415, 72900), so a recorded zero is not drawn as
// $0.00, as if the run were known to be free; the file records' sum and the
// run record's total say the same.
#[test]
fn a_recorded_zero_cost_says_no_cost_reported() {
    let zero = r#","costUsd":0"#;
    let script = process_script(&records(zero, zero), &format!("{}\nexit 0", done_record()));
    let (fx, ctx) = fixture(&script);
    let mut app = start(&fx, ctx, CommandId::Process);
    app.wait_jobs();
    let t = text(&mut app);
    assert!(t.contains("Cost      no cost reported"), "{t}");
    assert!(!t.contains("$0.00"), "{t}");
    let record = done_record().replace(r#""totalCostUsd":0.75"#, r#""totalCostUsd":0"#);
    let script = process_script("mkdir -p data/web-store/runs", &format!("{record}\nexit 0"));
    let (fx, ctx) = fixture(&script);
    let mut app = start(&fx, ctx, CommandId::Process);
    app.wait_jobs();
    let t = text(&mut app);
    assert!(t.contains("Cost      no cost reported"), "{t}");
    assert!(!t.contains("$0.00"), "{t}");
}

// §8.11 "Before the first batch": no bar, zero counts, cost not known yet.
#[test]
fn start_state_waits_for_the_first_batch() {
    let script = "#!/bin/sh\necho $$ > pid\necho 'Processing project web-store'\nwhile :; do sleep 0.1; done\n";
    let (fx, ctx) = fixture(script);
    let mut app = start(&fx, ctx, CommandId::Process);
    wait_for(&mut app, "Processing project web-store");
    let t = text(&mut app);
    assert!(t.contains("Batches   waiting for the first batch…"), "{t}");
    assert!(t.contains("◆ CRIT 0"), "{t}");
    assert!(t.contains("Cost      not known yet"), "{t}");
    assert!(!t.contains("$0.00"), "{t}");
    assert!(t.contains("esc stop run…"), "{t}");
    let pid = read_pid(&fx);
    drop(app);
    assert!(!alive(pid));
}

fn ended(script: &str, cmd: CommandId) -> (Fx, App) {
    let (fx, ctx) = fixture(script);
    let mut app = start(&fx, ctx, cmd);
    app.wait_jobs();
    (fx, app)
}

// §8.7 mapping: "batch(es) errored" exit 1 is a failure with the last error, not findings; quit returns deepsec's code.
#[test]
fn errored_batches_exit_1_is_failed_with_last_error() {
    let script = "#!/bin/sh
echo 'Processing project web-store'
echo 'Batch 1/2: Processing batch 1/2 (5 files, 2 in flight)'
echo '  Batch 1/2 failed: Agent output did not include the target file (1 in flight, 1/2 done)'
echo '  Batch 2/2 complete: 5 analyses, 1 findings (0 in flight, 2/2 done)'
echo '1 batch(es) errored — exiting 1 (agent failure, not a clean review).'
exit 1
";
    let (_fx, mut app) = ended(script, CommandId::Process);
    let t = text(&mut app);
    assert!(t.contains("✗ failed"), "{t}");
    assert!(
        t.contains("Failed: deepsec exited with code 1. 1 batch failed; its files are retried"),
        "{t}"
    );
    assert!(
        t.contains("✗ Last error: Batch 1/2 failed: Agent output did not include"),
        "{t}"
    );
    assert!(t.contains("r review and run"), "{t}");
    assert!(matches!(
        key(&mut app, KeyCode::Char('q')),
        Outcome::Quit(1)
    ));
}

// §8.7 mapping: direct mode exits 1 on findings; that is the findings state, not a failure.
#[test]
fn direct_mode_exit_1_with_new_findings_is_findings() {
    let script = "#!/bin/sh
echo 'Direct process project web-store'
echo '3 new finding(s) — exiting 1'
exit 1
";
    let (_fx, mut app) = ended(script, CommandId::Process);
    let t = text(&mut app);
    assert!(t.contains("done, 3 new findings"), "{t}");
    assert!(!t.contains("failed"), "{t}");
}

// §9: exit 2 needs input, exit 3 limit reached (init and setup only:
// cli.mjs setupErrorExitCode), a quota line is out of credits; quit
// returns the code.
#[test]
fn exit_2_3_and_quota_have_their_own_end_states() {
    let (_fx, mut app) = ended(
        "#!/bin/sh\necho 'error: setup needs a model'\nexit 2\n",
        CommandId::Setup,
    );
    let t = text(&mut app);
    assert!(t.contains("! needs input"), "{t}");
    assert!(matches!(
        key(&mut app, KeyCode::Char('q')),
        Outcome::Quit(2)
    ));

    let (_fx, mut app) = ended("#!/bin/sh\nexit 3\n", CommandId::Init);
    let t = text(&mut app);
    assert!(t.contains("! limit reached"), "{t}");
    assert!(matches!(
        key(&mut app, KeyCode::Char('q')),
        Outcome::Quit(3)
    ));

    let script = "#!/bin/sh
echo 'Batch 1/4: Processing batch 1/4 (5 files, 1 in flight)'
echo '  Batch 1/4 complete: 5 analyses, 0 findings (0 in flight, 1/4 done)'
echo '  Processing stopped: northwind quota/credits exhausted (5 analyses, 0 batch(es) failed before stop)'
exit 1
";
    let (_fx, mut app) = ended(script, CommandId::Process);
    let t = text(&mut app);
    assert!(t.contains("! out of credits"), "{t}");
    assert!(
        t.contains("Stopped: northwind credits ran out after 1 of 4 batches."),
        "{t}"
    );
}

// For every command but init and setup, deepsec exits 2 or
// 3 only on a failure (printFatal of a non-setup error is 1, Node's own
// codes are failures); the run view says so instead of 'needs input' or
// 'limit reached' (validation D5).
#[test]
fn exit_2_and_3_outside_init_and_setup_are_failures() {
    for cmd in [CommandId::Scan, CommandId::Process, CommandId::Export] {
        for code in [2, 3] {
            let (_fx, mut app) = ended(&format!("#!/bin/sh\nexit {code}\n"), cmd);
            let t = text(&mut app);
            assert!(!t.contains("needs input"), "{cmd:?} {code}: {t}");
            assert!(!t.contains("limit reached"), "{cmd:?} {code}: {t}");
            assert!(
                t.contains(&format!("Failed: deepsec exited with code {code}.")),
                "{cmd:?} {code}: {t}"
            );
            assert!(matches!(
                key(&mut app, KeyCode::Char('q')),
                Outcome::Quit(c) if c == code
            ));
        }
    }
}

// §8.7 mapping: a signal the user did not send is a failure that names the signal.
#[test]
fn killed_by_a_signal_is_failed_with_its_name() {
    let (_fx, mut app) = ended("#!/bin/sh\necho started\nkill -KILL $$\n", CommandId::Scan);
    let t = text(&mut app);
    assert!(t.contains("✗ failed"), "{t}");
    assert!(t.contains("Failed: deepsec was ended by SIGKILL."), "{t}");
    assert!(matches!(
        key(&mut app, KeyCode::Char('q')),
        Outcome::Quit(137)
    ));
}

// A failed copy of deepsec's stdout to the app's redirected
// stdout (a full disk: /dev/full) shows as an error line, the end state
// says the output is incomplete, and quitting after the run exits non-zero
// although deepsec itself exited 0 (review F5).
#[test]
fn failed_stdout_copy_is_an_error_and_a_non_zero_exit() {
    let (fx, ctx) = fixture("#!/bin/sh\necho '{\"findings\": []}'\nexit 0\n");
    let mut p = plan(&fx, CommandId::Export);
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    p.run = p.run.with_stdout_copy(crate::run::StdoutCopy::new(full));
    let mut app = start_with(ctx, |c| RunViewScreen::new(p, c));
    app.wait_jobs();
    let t = text(&mut app);
    assert!(t.contains("✗ Could not copy deepsec's stdout"), "{t}");
    assert!(
        t.contains("The copy of deepsec's output to stdout is incomplete."),
        "{t}"
    );
    match key(&mut app, KeyCode::Char('q')) {
        Outcome::Quit(code) => assert_ne!(code, 0),
        _ => panic!("q after the run does not quit"),
    }
}

// A reader of the copy that left early (broken pipe) is said
// as such, and the exit code stays deepsec's own (review F5).
#[test]
fn closed_stdout_reader_is_said_and_keeps_the_exit_code() {
    let (fx, ctx) = fixture("#!/bin/sh\necho '{\"findings\": []}'\nexit 0\n");
    let mut p = plan(&fx, CommandId::Export);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let file = std::fs::File::from(std::os::fd::OwnedFd::from(writer));
    p.run = p.run.with_stdout_copy(crate::run::StdoutCopy::new(file));
    let mut app = start_with(ctx, |c| RunViewScreen::new(p, c));
    app.wait_jobs();
    let t = text(&mut app);
    assert!(
        t.contains("The reader of stdout closed early; copying stopped there."),
        "{t}"
    );
    assert!(matches!(
        key(&mut app, KeyCode::Char('q')),
        Outcome::Quit(0)
    ));
}

// §8.11 "Commands with no batches": time and end state, no bar, no severity counts.
#[test]
fn scan_shows_time_and_end_state_without_a_bar() {
    let script = "#!/bin/sh
echo 'Scanning project web-store'
echo 'Scan complete in 1.2s — 97 file(s) with candidates, 188 total matches'
exit 0
";
    let (_fx, mut app) = ended(script, CommandId::Scan);
    let t = text(&mut app);
    assert!(t.contains("✓ done"), "{t}");
    assert!(t.contains("Done. 188 candidate spots in 97 files."), "{t}");
    assert!(t.contains("Time      0m 0"), "{t}");
    assert!(!t.contains("Batches"), "{t}");
    assert!(!t.contains("Findings"), "{t}");
    assert!(!t.contains("Cost"), "{t}");
}

// Brief: "nothing to do" is its own end state.
#[test]
fn nothing_to_do_is_shown() {
    let (_fx, mut app) = ended(
        "#!/bin/sh\necho 'Processing project web-store'\necho '  No files to process'\nexit 0\n",
        CommandId::Process,
    );
    let t = text(&mut app);
    assert!(t.contains("Nothing to do: No files to process."), "{t}");
}

// §8.7: the log follows the newest line, pauses on scroll up (new lines do not move it), G follows again.
#[test]
fn log_follows_newest_and_pauses_on_scroll() {
    let script = "#!/bin/sh
i=1; while [ $i -le 50 ]; do echo \"line $i\"; i=$((i+1)); done
while [ ! -f go ]; do sleep 0.05; done
while [ $i -le 100 ]; do echo \"line $i\"; i=$((i+1)); done
exit 0
";
    let (fx, ctx) = fixture(script);
    let mut app = start(&fx, ctx, CommandId::Scan);
    wait_for(&mut app, "line 50\u{20}");
    let t = text(&mut app);
    assert!(t.contains("following newest"), "{t}");
    key(&mut app, KeyCode::Up);
    let t = text(&mut app);
    assert!(t.contains("paused · G jumps to newest"), "{t}");
    assert!(t.contains("↓ 1 newer"), "{t}");
    assert!(!t.contains("line 50\u{20}"), "{t}");
    std::fs::write(fx.ws.join("go"), "").unwrap();
    app.wait_jobs();
    let t = text(&mut app);
    assert!(t.contains("paused"), "{t}");
    assert!(t.contains("↓ 51 newer"), "{t}");
    assert!(!t.contains("line 100"), "{t}");
    key(&mut app, KeyCode::Char('G'));
    let t = text(&mut app);
    assert!(t.contains("following newest"), "{t}");
    assert!(t.contains("line 100"), "{t}");
}

/// The rows inside the log box.
fn log_rows(app: &mut App, w: u16, h: u16) -> (String, Vec<String>) {
    let rows = screen(app, w, h);
    let top = rows.iter().position(|r| r.contains("━ Log ━")).unwrap();
    let header = rows[top].clone();
    let body = rows[top + 1..]
        .iter()
        .take_while(|r| r.starts_with('┃'))
        .cloned()
        .collect();
    (header, body)
}

// Up/k and Down/j scroll the log by one visual row also
// when the top line is a wrapped line taller than one row (cut or not),
// and the header leaves 'following newest' on the first scroll (validation D2).
#[test]
fn log_scrolls_by_rows_through_wrapped_lines() {
    // 60 unbroken 150-character tokens: two rows each at 120 columns.
    let script = "#!/bin/sh
i=10; while [ $i -lt 70 ]; do printf 'L%s-%0146d\\n' $i 0; i=$((i+1)); done
exit 0
";
    // Both parities of the log height: one leaves the top line cut.
    for h in [36, 37] {
        let (_fx, mut app) = ended(script, CommandId::Scan);
        let (header, mut rows) = log_rows(&mut app, 120, h);
        assert!(header.contains("following newest"), "{h}: {header}");
        for (n, code) in [KeyCode::Up, KeyCode::Char('k'), KeyCode::Up]
            .into_iter()
            .enumerate()
        {
            key(&mut app, code);
            let (header, now) = log_rows(&mut app, 120, h);
            assert!(header.contains("paused"), "{h} after {n}: {header}");
            assert_eq!(now[1..], rows[..rows.len() - 1], "{h} after {n}");
            rows = now;
        }
        key(&mut app, KeyCode::Char('j'));
        let (_, now) = log_rows(&mut app, 120, h);
        assert_eq!(now[..now.len() - 1], rows[1..], "{h} after j");
        rows = now;
        key(&mut app, KeyCode::Down);
        let (header, now) = log_rows(&mut app, 120, h);
        assert_eq!(now[..now.len() - 1], rows[1..], "{h} after Down");
        assert!(header.contains("paused"), "{h}: {header}");
        // One more row down reaches the end: following again.
        key(&mut app, KeyCode::Down);
        let (header, _) = log_rows(&mut app, 120, h);
        assert!(header.contains("following newest"), "{h}: {header}");
    }
}

// §8.7: the log keeps the last 5,000 lines.
#[test]
fn log_keeps_the_last_5000_lines() {
    let script =
        "#!/bin/sh\nawk 'BEGIN { for (i = 1; i <= 6000; i++) print \"line \" i }'\nexit 0\n";
    let (_fx, mut app) = ended(script, CommandId::Scan);
    key(&mut app, KeyCode::Char('g'));
    let rows = screen(&mut app, 120, 36);
    let first = rows.iter().find(|r| r.contains("line ")).unwrap();
    assert!(first.contains("line 1001 "), "{first}");
}

// §8.7 stop flow: dialog with the safe button focused, SIGINT to the group, stopping, then stopped.
#[test]
fn stop_dialog_interrupts_the_child_and_shows_stopped() {
    let script = "#!/bin/sh
echo $$ > pid
trap 'echo \"Processing stopped by interrupt (5 analyses kept).\"; exit 130' INT
echo 'Processing project web-store'
echo '  Resuming run: 20261124131502-a1b2c3d4e5f60718'
echo 'Batch 1/4: Processing batch 1/4 (5 files, 3 in flight)'
echo '  Batch 1/4 complete: 5 analyses, 0 findings (3 in flight, 1/4 done)'
while :; do sleep 0.1; done
";
    let (fx, ctx) = fixture(script);
    let mut app = start(&fx, ctx, CommandId::Process);
    wait_for(&mut app, "1 of 4 done");
    let pid = read_pid(&fx);
    key(&mut app, KeyCode::Esc);
    let t = text(&mut app);
    assert!(t.contains("Stop this run?"), "{t}");
    // The safe button is focused: enter keeps the run going.
    key(&mut app, KeyCode::Enter);
    assert!(!text(&mut app).contains("Stop this run?"));
    std::thread::sleep(Duration::from_millis(200));
    app.poll_jobs();
    assert!(alive(pid), "enter on the focused button must keep the run");
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    wait_for(&mut app, &format!("{} stopped", G.stopped));
    let t = text(&mut app);
    assert!(t.contains("Stopped by you after 1 of 4 batches."), "{t}");
    assert!(t.contains("r review and run"), "{t}");
    assert!(!alive(pid));
    // What r opens after the stop: a_stopped_process_run_opens_a_new_run_through_the_rerun_recipe.
}

// §5 Stopping a run: while stopping (SIGINT sent, grace running), ctrl+c
// sends SIGKILL at once instead of after the grace. (Replaces the old
// SIGTERM 'forced stop': deepsec treats SIGTERM as SIGINT, cli.mjs 48150-48151.)
#[test]
fn ctrl_c_while_stopping_ends_the_child_at_once() {
    let script = "#!/bin/sh\necho $$ > pid\ntrap '' INT TERM\necho 'Batch 1/4: Processing batch 1/4 (5 files, 3 in flight)'\nwhile :; do sleep 0.1; done\n";
    let (fx, ctx) = fixture(script);
    let p = plan(&fx, CommandId::Process);
    let mut app = start_with(ctx, |c| {
        RunViewScreen::new(p, c).with_kill_after(Duration::from_secs(60))
    });
    wait_for(&mut app, "Batch 1/4");
    let pid = read_pid(&fx);
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    let t = text(&mut app);
    assert!(t.contains(&format!("{} stopping…", G.stopped)), "{t}");
    assert!(t.contains("ctrl+c end now"), "{t}");
    std::thread::sleep(Duration::from_millis(200));
    app.poll_jobs();
    assert!(alive(pid), "the child ignores SIGINT");
    ctrl_c(&mut app);
    wait_for(&mut app, &format!("{} stopped", G.stopped));
    let t = flat(&mut app);
    assert!(
        t.contains(
            "The 3 batches in progress were lost; the provider may still charge for the part they did."
        ),
        "{t}"
    );
    assert!(!alive(pid));
}

/// A fake deepsec that acts on SIGINT as deepsec 2.3.16 with the Pi agent
/// did in the real run (evidence 07-process-run4-ctrl-c.transcript.txt,
/// timeline run4: phase running 16:29:32 -> error 16:29:33 -> done
/// 16:29:54, exit 0): the handler marks the run record `error` and the run
/// goes on with its batches, then writes `done` and exits 0. Records
/// shortened from the real ones.
fn real_sigint_script() -> String {
    let rec = |phase: &str, extra: &str| {
        format!(
            r#"printf '{{"runId":"{RUN}","projectId":"web-store","rootPath":"/x","createdAt":"2026-11-25T16:29:31.957Z","type":"process","phase":"{phase}","pid":%s,"hostname":"h","stats":{{}}{extra}}}' $$ > data/web-store/runs/{RUN}.json"#
        )
    };
    format!(
        r#"#!/bin/sh
echo $$ > pid
mkdir -p data/web-store/runs data/web-store/files/src
{running}
printf '{{"filePath":"src/db.ts","projectId":"web-store","status":"processing","lockedByRunId":"{RUN}","lockedAt":"2026-11-25T16:29:32.100Z","analysisHistory":[],"findings":[]}}' > data/web-store/files/src/db.ts.json
mark_error() {{
{error}
}}
trap mark_error INT TERM
echo 'Processing project web-store'
echo '  Agent: pi (anthropic/claude-haiku-5-5)'
echo 'Batch 1/3: Processing batch 1/3 (1 files, 1 in flight)'
echo '  > Investigating 1 file(s) with Pi (anthropic/claude-haiku-5-5)'
echo '    Pi turn 1 (investigate)'
i=0; while [ $i -lt 80 ]; do sleep 0.1; i=$((i+1)); done
echo '    Investigation complete (4.7s, 1 turns, 1 tool calls $0.001 548 tokens)'
echo '  Batch 1/3 complete: 1 analyses, 0 findings (0 in flight, 1/3 done)'
{done}
echo 'Processing complete. Run: {RUN}'
exit 0
"#,
        running = rec("running", ""),
        error = rec("error", r#","completedAt":"2026-11-25T16:29:33.190Z""#),
        done = rec("done", r#","completedAt":"2026-11-25T16:29:54.382Z""#),
    )
}

/// The real run 20261125163121-9d97a809e7f4d44b (timeline run2 16:31:22 ->
/// 16:31:37, screens/stop): the record says `error` from the stop's SIGINT
/// while the batch goes on; then src/backup.ts gets 3 new findings beside 3
/// older ones, the record says `done`, and deepsec exits 0. Shortened.
fn error_then_done_script() -> String {
    const OLD: &str = "20261125162527-225b843abe8d0229";
    let rec = |phase: &str, extra: &str| {
        format!(
            r#"printf '{{"runId":"{RUN}","projectId":"web-store","rootPath":"/x","createdAt":"2026-11-25T16:31:21.904Z","type":"process","phase":"{phase}","pid":%s,"hostname":"h","stats":{{{extra}}}}}' $$ > data/web-store/runs/{RUN}.json"#
        )
    };
    let f = |sev: &str, run: &str| {
        format!(
            r#"{{"severity":"{sev}","vulnSlug":"x","title":"{sev} {run}","producedByRunId":"{run}"}}"#
        )
    };
    let old = [f("CRITICAL", OLD), f("MEDIUM", OLD), f("BUG", OLD)].join(",");
    let new = [f("HIGH", RUN), f("MEDIUM", RUN), f("BUG", RUN)].join(",");
    format!(
        r#"#!/bin/sh
mkdir -p data/web-store/runs data/web-store/files/src
{running}
printf '{{"filePath":"src/backup.ts","status":"processing","lockedByRunId":"{RUN}","analysisHistory":[{{"runId":"{OLD}","costUsd":0.00186513}}],"findings":[{old}]}}' > data/web-store/files/src/backup.ts.json
echo 'Processing project web-store'
echo 'Batch 1/1: Processing batch 1/1 (1 files, 1 in flight)'
sleep 0.6
{error}
sleep 1.2
echo '    Investigation complete (11.7s, 1 turns, 1 tool calls $0.002 2067 tokens)'
echo '  Batch 1/1 complete: 1 analyses, 4 findings (0 in flight, 1/1 done)'
printf '{{"filePath":"src/backup.ts","status":"analyzed","analysisHistory":[{{"runId":"{OLD}","costUsd":0.00186513}},{{"runId":"{RUN}","costUsd":0.0017243249999999999}}],"findings":[{old},{new}]}}' > data/web-store/files/src/backup.ts.json
{done}
echo '  Processing complete: 1 analyses, 3 findings'
echo 'Processing complete. Run: {RUN}'
echo '  Analyses: 1'
echo '  Findings: 3'
exit 0
"#,
        running = rec("running", ""),
        error = rec("error", "").replace(
            r#""stats":{}"#,
            r#""stats":{},"completedAt":"2026-11-25T16:31:30.061Z""#
        ),
        done = rec(
            "done",
            r#""filesProcessed":1,"findingsCount":3,"totalCostUsd":0.0017243249999999999"#
        ),
    )
}

// Item 2: the live counts follow the run until the child exits, past the
// record's early `error` mark: the severities of the 3 new findings and
// the batch's cost are shown at the end (the real run showed 0 everywhere
// and $0.00 beside '3 new findings').
#[test]
fn counts_follow_the_run_past_an_early_error_mark() {
    let (fx, ctx) = fixture(&error_then_done_script());
    let mut app = start(&fx, ctx, CommandId::Process);
    pump(&mut app, "end", |a, _| {
        text(a).contains("done, 3 new findings")
    });
    // The last disk polls come after the exit.
    pump(&mut app, "counts", |a, _| text(a).contains("▲ HIGH 1"));
    let t = text(&mut app);
    assert!(t.contains("■ MED 1"), "{t}");
    assert!(t.contains("○ BUG 1"), "{t}");
    assert!(t.contains("◆ CRIT 0"), "{t}");
    // Item 5: new and total, as the file had 3 findings before.
    assert!(
        t.contains("Done. 3 new findings, 6 in all in the 1 file it reviewed."),
        "{t}"
    );
    // Item 3: the batch's $0.0017 is not drawn as $0.00.
    assert!(t.contains("Cost      $0.0017 "), "{t}");
}

// Item 4: a direct check says how many files it reads before its first
// batch, and a long batch shows the agent's turn and tool calls (real
// lines of the change check of 2026-11-25, 06-tui-stdout.txt).
#[test]
fn direct_files_and_agent_activity_are_shown() {
    let script = "#!/bin/sh
echo $$ > pid
printf '\\033[1mDirect process\\033[0m project web-store\\n'
echo '  Source: files-from:/tmp/list'
echo '  Files: 2'
echo '  Agent: pi (anthropic/claude-haiku-5-5)'
sleep 0.5
echo 'Batch 1/2: Processing batch 1/2 (1 files, 1 in flight)'
echo '  > Investigating 1 file(s) with Pi (anthropic/claude-haiku-5-5)'
echo '    Pi turn 1 (investigate)'
echo '    tool: read: src/greet.ts'
echo '    tool: grep: .'
while :; do sleep 0.1; done
";
    let (fx, ctx) = fixture(script);
    let mut p = plan(&fx, CommandId::Process);
    p.draft
        .values
        .insert("files-from".into(), "/tmp/list".into());
    let mut app = start_with(ctx, |c| RunViewScreen::new(p, c));
    wait_for(&mut app, "2 files to check, waiting for the first batch");
    wait_for(&mut app, "1 running, agent turn 1, 2 tool calls");
}

// Real run 4 (item 1): deepsec does not stop on SIGINT; the stop must end
// it anyway, soon, and keep deepsec's own end mark (`error`) in the run
// record, which lets a new run take the held file back (isReclaimableLock,
// cli.mjs 72703-72716). The dialog must not promise that deepsec finishes
// the running batches and stops.
#[test]
fn stop_ends_a_deepsec_that_goes_on_after_sigint() {
    let (fx, ctx) = fixture(&real_sigint_script());
    let p = plan(&fx, CommandId::Process);
    let mut app = start_with(ctx, |c| {
        RunViewScreen::new(p, c).with_kill_after(Duration::from_millis(500))
    });
    wait_for(&mut app, "Pi turn 1");
    let pid = read_pid(&fx);
    key(&mut app, KeyCode::Esc);
    let t = flat(&mut app);
    assert!(!t.contains("will finish the batches"), "{t}");
    assert!(t.contains("A batch still running then is lost"), "{t}");
    assert!(t.contains("Keep running"), "{t}");
    key(&mut app, KeyCode::Right);
    let asked = Instant::now();
    key(&mut app, KeyCode::Enter);
    wait_for(&mut app, &format!("{} stopped", G.stopped));
    assert!(
        asked.elapsed() < Duration::from_secs(5),
        "{:?}",
        asked.elapsed()
    );
    assert!(!alive(pid));
    let t = flat(&mut app);
    assert!(t.contains("Stopped by you after 0 of 3 batches."), "{t}");
    assert!(
        t.contains(
            "The batch in progress was lost; the provider may still charge for the part it did."
        ),
        "{t}"
    );
    let rec =
        std::fs::read_to_string(fx.ws.join(format!("data/web-store/runs/{RUN}.json"))).unwrap();
    assert!(rec.contains(r#""phase":"error""#), "{rec}");
}

// §5: q while running asks; "Stop run and quit" stops the child, then the app quits with its code.
#[test]
fn quit_while_running_stops_the_child_first() {
    let script = "#!/bin/sh\necho $$ > pid\ntrap 'exit 130' INT\necho running\nwhile :; do sleep 0.1; done\n";
    let (fx, ctx) = fixture(script);
    let mut app = start(&fx, ctx, CommandId::Scan);
    wait_for(&mut app, "running");
    let pid = read_pid(&fx);
    assert!(matches!(
        key(&mut app, KeyCode::Char('q')),
        Outcome::Continue
    ));
    let t = text(&mut app);
    assert!(t.contains("[ Stop run and quit ]"), "{t}");
    assert!(alive(pid));
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    let o = pump(&mut app, "quit", |_, o| matches!(o, Outcome::Quit(_)));
    assert!(matches!(o, Outcome::Quit(130)), "{o:?}");
    assert!(!alive(pid));
}

// Launch plan guard: the run view keeps the whole launch plan
// alive while the child runs and drops it once the child's exit was
// observed; a start failure drops it at once. Driven without the App so
// the screen's own state can be read.
#[test]
fn the_launch_plan_lives_until_the_child_exit_is_observed() {
    use crate::app::screen::{Action, Envelope, Reporter};
    let (fx, ctx) = fixture("#!/bin/sh\nsleep 0.5\necho done\nexit 0\n");
    let mut s = RunViewScreen::new(plan(&fx, CommandId::Scan), &ctx);
    assert!(s.holds_launch_plan());
    let (tx, rx) = std::sync::mpsc::channel::<Envelope>();
    let mut jobs = Vec::new();
    match s.on_enter(&ctx) {
        Action::Batch(actions) => {
            for a in actions {
                if let Action::Spawn(job) = a {
                    let r = Reporter {
                        id: 1,
                        tx: tx.clone(),
                    };
                    jobs.push(std::thread::spawn(move || job(r)));
                }
            }
        }
        other => panic!("no jobs started: {other:?}"),
    }
    assert!(s.holds_launch_plan(), "dropped while the child runs");
    let until = Instant::now() + Duration::from_secs(10);
    while s.exit.is_none() {
        assert!(s.holds_launch_plan(), "dropped before the exit");
        let left = until.saturating_duration_since(Instant::now());
        if let Envelope::Msg(_, m) = rx.recv_timeout(left).expect("no exit event") {
            let _ = s.on_message(m, &ctx);
        }
    }
    assert!(!s.holds_launch_plan(), "kept after the exit");
    drop(s);
    for j in jobs {
        j.join().unwrap();
    }

    let mut p = plan(&fx, CommandId::Scan);
    p.run.program = "/nonexistent/deepsec".into();
    let mut s = RunViewScreen::new(p, &ctx);
    let _ = s.on_enter(&ctx);
    assert!(!s.holds_launch_plan(), "kept although nothing started");
}

// Brief: SIGTERM/SIGHUP end the event loop and drop the App; that must end the child too.
#[test]
fn dropping_the_app_ends_a_running_child() {
    let script =
        "#!/bin/sh\necho $$ > pid\ntrap '' INT\necho running\nwhile :; do sleep 0.1; done\n";
    let (fx, ctx) = fixture(script);
    let mut app = start(&fx, ctx, CommandId::Scan);
    wait_for(&mut app, "running");
    let pid = read_pid(&fx);
    assert!(alive(pid));
    drop(app);
    assert!(!alive(pid), "the child outlived the app");
}

// §6 Clean text: escape sequences, control and bidi characters in a log line never reach the screen.
#[test]
fn hostile_log_line_is_drawn_clean() {
    let script = "#!/bin/sh\nprintf '\\033]0;pwned\\007evil \\033[31mred\\033[0m\\033[2J end\\001\\342\\200\\256tail\\n'\nexit 0\n";
    let (_fx, mut app) = ended(script, CommandId::Scan);
    let mut t = Terminal::new(TestBackend::new(120, 36)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let all: String = buf.content().iter().map(|c| c.symbol()).collect();
    assert!(all.contains("evil red end"), "{all}");
    assert!(all.contains("tail"), "{all}");
    assert!(!all.contains("pwned"), "{all}");
    for c in ['\u{1b}', '\u{7}', '\u{1}', '\u{202e}'] {
        assert!(!all.contains(c), "{c:?} reached the screen");
    }
}

/// A running process with a long model id and a long log line.
fn running_layout_app() -> (Fx, App) {
    let long = "x".repeat(150);
    let script = format!(
        "#!/bin/sh\necho $$ > pid\n{}\necho 'Processing project web-store'\necho 'Batch 3/40: Processing batch 3/40 (5 files, 3 in flight)'\necho '  Batch 2/40 complete: 5 analyses, 1 findings (3 in flight, 2/40 done)'\necho '  tool: read: {long} END'\nwhile :; do sleep 0.1; done\n",
        records(r#","costUsd":1.5"#, r#","costUsd":2.25"#)
    );
    let (fx, ctx) = fixture(&script);
    let mut p = plan(&fx, CommandId::Process);
    p.draft.model = Some(ModelChoice {
        provider: "northwind".into(),
        id: "nw-sage-3-with-a-very-long-model-identifier-that-cannot-fit-anywhere-at-all".into(),
        name: None,
    });
    p.draft.thinking = Some(ThinkingLevel::High);
    let mut app = start_with(ctx, |c| RunViewScreen::new(p, c));
    wait_for(&mut app, "2 of 40 done");
    wait_for(&mut app, "END");
    wait_for(&mut app, "$3.75 so far");
    (fx, app)
}

const BOX: &str = "┌┐└┘│┏┓┗┛┃─━";

// §4 clip rule and §8.7 pinned parts at 120x36, 100x30, 80x24.
#[test]
fn layout_keeps_pinned_parts_and_cuts_only_with_ellipsis() {
    let (_fx, mut app) = running_layout_app();
    for (w, h) in [(120u16, 36u16), (100, 30), (80, 24)] {
        let rows = screen(&mut app, w, h);
        let all = rows.join("\n");
        let at = |s: &str| rows.iter().position(|r| r.contains(s));
        assert!(rows[1].starts_with('┌'), "{w}x{h}\n{all}");
        assert!(rows[1].contains("process · web-store"), "{w}x{h}\n{all}");
        assert!(
            rows[1].contains(&format!("{} running", G.running)),
            "{w}x{h}\n{all}"
        );
        assert!(
            rows[2].contains("Running. esc or ctrl+c stops it"),
            "{w}x{h}\n{all}"
        );
        let bar = if w >= 120 { 40 } else { 20 };
        let batches = &rows[at("Batches").unwrap()];
        assert_eq!(
            batches.chars().filter(|c| *c == '█' || *c == '░').count(),
            bar,
            "{w}x{h}"
        );
        assert!(batches.contains("2 of 40 done · 3 running"), "{w}x{h}");
        assert!(at("Findings  ◆ CRIT 1").is_some(), "{w}x{h}\n{all}");
        // The long model id is cut in the middle with the ellipsis, the level stays.
        let model = &rows[at("Model").unwrap()];
        assert!(
            model.contains("northwind/nw") && model.contains('…'),
            "{model}"
        );
        assert!(model.contains("· high"), "{model}");
        assert!(at("following newest").is_some(), "{w}x{h}\n{all}");
        // The long log line wraps; its end is shown.
        assert!(all.contains("END"), "{w}x{h}\n{all}");
        // Nothing drawn on or past the right border of the body rows.
        for r in &rows[1..rows.len() - 2] {
            let last = r.chars().last().unwrap();
            let first = r.chars().next().unwrap();
            assert!(BOX.contains(first) && BOX.contains(last), "{w}x{h}: {r}");
        }
        assert!(rows[h as usize - 1].contains("esc stop run…"), "{w}x{h}");
        // The log at 80x24 has at least 11 rows.
        if (w, h) == (80, 24) {
            let log_top = at("Log").unwrap();
            assert!(h as usize - 3 - log_top - 2 >= 11, "{all}");
        }
    }
}

// §8.11 resize during a run and too small during a run: the run keeps going; its view comes back.
#[test]
fn too_small_during_a_run_keeps_it_running() {
    let (fx, mut app) = running_layout_app();
    let pid = read_pid(&fx);
    // The shell's minimum size (DESIGN.md §4 says 80x24; the shell decides).
    let small = screen(&mut app, MIN_COLS - 1, MIN_ROWS - 1).join("\n");
    assert!(small.contains("Terminal too small"), "{small}");
    assert!(alive(pid));
    let back = screen(&mut app, 80, 24).join("\n");
    assert!(back.contains("2 of 40 done"), "{back}");
}

// §8.11 Run quiet: no output for 60 s changes the status sentence.
#[test]
fn quiet_run_says_how_long_there_was_no_output() {
    let (fx, ctx) = fixture("#!/bin/sh\n");
    let mut s = RunViewScreen::new(plan(&fx, CommandId::Process), &ctx);
    s.last_output = Instant::now() - Duration::from_secs(72);
    let mut t = Terminal::new(TestBackend::new(80, 21)).unwrap();
    t.draw(|f| s.draw(f, f.area(), &ctx)).unwrap();
    let all: String = t
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(
        all.contains("Running. No output for 1m 12s. A batch can take several minutes."),
        "{all}"
    );
}

// DESIGN.md §4: too small while a run is going: the screen says the
// run keeps running, q and ctrl+c do nothing there, and the run goes on.
#[test]
fn too_small_during_a_run_says_so_and_ignores_q_and_ctrl_c() {
    let script = "#!/bin/sh\necho $$ > pid\necho running\nwhile :; do sleep 0.1; done\n";
    let (fx, ctx) = fixture(script);
    let mut app = start(&fx, ctx, CommandId::Scan);
    wait_for(&mut app, "running");
    let pid = read_pid(&fx);
    // Drawing at a size sets the size the keys are judged at.
    let small = screen(&mut app, MIN_COLS - 1, MIN_ROWS).join("\n");
    assert!(small.contains("Terminal too small"), "{small}");
    assert!(
        small.contains("A run is going. It keeps running"),
        "{small}"
    );
    assert!(!small.contains("press q to quit"), "{small}");
    assert!(matches!(
        key(&mut app, KeyCode::Char('q')),
        Outcome::Continue
    ));
    assert!(matches!(ctrl_c(&mut app), Outcome::Continue));
    let small = screen(&mut app, MIN_COLS, MIN_ROWS - 1).join("\n");
    assert!(small.contains("A run is going"), "{small}");
    assert!(matches!(
        key(&mut app, KeyCode::Char('q')),
        Outcome::Continue
    ));
    std::thread::sleep(Duration::from_millis(200));
    app.poll_jobs();
    assert!(alive(pid), "the run must keep going");
    // Back at a usable size: the run view as it was, no stop dialog.
    let back = screen(&mut app, MIN_COLS, MIN_ROWS).join("\n");
    assert!(back.contains(&format!("{} running", G.running)), "{back}");
    assert!(!back.contains("Stop this run?"), "{back}");
}

// DESIGN.md §8.11 Launch failure: a child that cannot be started
// keeps the user on the Review with the reason on the context line; no run
// view with a dead empty run.
#[test]
fn start_failure_stays_on_the_review_with_the_reason() {
    // Executable and on disk, so the launch check passes; exec fails.
    let (fx, ctx) = fixture("#!/nonexistent/interpreter\n");
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    let draft = plan(&fx, CommandId::Scan).draft;
    let review = ReviewScreen::new(draft, &app.ctx);
    app.push(Box::new(review));
    app.wait_jobs();
    // scan is free: focus starts on the Run button.
    let o = key(&mut app, KeyCode::Enter);
    assert!(matches!(o, Outcome::Continue), "{o:?}");
    assert_eq!(app.titles(), ["Home", "Review"]);
    let note = app.note().expect("an error note");
    assert_eq!(note.kind, NoteKind::Err);
    assert!(
        note.text.starts_with("Could not start deepsec: "),
        "{}",
        note.text
    );
    let t = text(&mut app);
    assert!(t.contains("Could not start deepsec: "), "{t}");
    assert!(t.contains("deepsec scan"), "the command line stays: {t}");
}

// Findings opened from an ended run are read when they open, so a
// record written after the run ended is there (no stale cache).
#[test]
fn findings_opened_after_the_run_include_records_written_after_it() {
    let script = process_script(
        &records(r#","costUsd":0.5"#, r#","costUsd":0.25"#),
        &format!("{}\nexit 0", done_record()),
    );
    let (fx, ctx) = fixture(&script);
    let mut app = start(&fx, ctx, CommandId::Process);
    app.wait_jobs();
    assert!(text(&mut app).contains("done, 3 new findings"));
    std::fs::write(
        fx.ws.join("data/web-store/files/src/late.ts.json"),
        format!(
            r#"{{"filePath":"src/late.ts","status":"analyzed","analysisHistory":[{{"runId":"{RUN}"}}],"findings":[{{"severity":"CRITICAL","vulnSlug":"rce","title":"Written after the run ended","producedByRunId":"{RUN}"}}]}}"#
        ),
    )
    .unwrap();
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles().last().unwrap(), "Findings");
    app.wait_jobs();
    let t = text(&mut app);
    assert!(t.contains("Written after the run ended"), "{t}");
    assert!(t.contains("4 of 4 shown"), "{t}");
}

/// A process run that fails with exit 1 after naming its run id and an error line.
fn failed_with_error(error: &str) -> String {
    format!(
        "#!/bin/sh
echo 'Processing project web-store'
echo '  Resuming run: {RUN}'
echo 'Batch 1/2: Processing batch 1/2 (5 files, 2 in flight)'
echo '  Batch 1/2 failed: {error} (1 in flight, 1/2 done)'
echo '1 batch(es) errored — exiting 1 (agent failure, not a clean review).'
exit 1
"
    )
}

fn context_rows_of(rows: &[String]) -> Vec<String> {
    // The context rows sit between the bottom of the log box and the hints.
    let end = rows.len() - 1;
    let start = rows
        .iter()
        .rposition(|r| r.starts_with('┗') || r.starts_with('└'))
        .unwrap()
        + 1;
    rows[start..end]
        .iter()
        .map(|r| r.trim_end().to_string())
        .collect()
}

// DESIGN.md §4, §6: the context line of an ended run is built from
// whole parts in priority order (last error, then the run id), wrapped to
// at most 3 rows; a part that does not fit is dropped whole, and a first
// part longer than 3 rows ends its third row with the ellipsis.
#[test]
fn ended_context_line_keeps_whole_parts_in_priority_order() {
    let (_fx, mut app) = ended(
        &failed_with_error("Agent output was empty"),
        CommandId::Process,
    );
    let rows = screen(&mut app, 80, 24);
    let ctx = context_rows_of(&rows).join("\n");
    assert!(
        ctx.contains("✗ Last error: Batch 1/2 failed: Agent output was empty"),
        "{ctx}"
    );
    assert!(ctx.contains(&format!("Run {RUN}")), "{ctx}");

    let long = "word ".repeat(80);
    let (_fx, mut app) = ended(&failed_with_error(long.trim()), CommandId::Process);
    for (w, h) in [(80u16, 24u16), (100, 30), (120, 36)] {
        let rows = screen(&mut app, w, h);
        let ctx = context_rows_of(&rows);
        assert_eq!(ctx.len(), 3, "{w}x{h}: {ctx:?}");
        assert!(
            ctx[0].contains("✗ Last error: Batch 1/2 failed: word"),
            "{ctx:?}"
        );
        assert!(ctx[2].ends_with('…'), "{w}x{h}: {ctx:?}");
        // The run id is dropped whole, never shown in part.
        assert!(!ctx.join(" ").contains("Run 2026"), "{ctx:?}");
        crate::ui::cliptest::check(w, h, |f| app.draw(f)).unwrap();
    }
}

/// Every state of DESIGN.md §8.7 and §8.11 for the run view, as (name, app).
fn all_states() -> Vec<(&'static str, Fx, App)> {
    let mut out = Vec::new();
    let long_model = || ModelChoice {
        provider: "northwind".into(),
        id: "nw-sage-3".into(),
        name: None,
    };
    let mk = |script: &str, cmd: CommandId, wait: &str| {
        let (fx, ctx) = fixture(script);
        let mut p = plan(&fx, cmd);
        if p.draft.uses_model() {
            p.draft.model = Some(long_model());
            p.draft.thinking = Some(ThinkingLevel::High);
        }
        let mut app = start_with(ctx, |c| RunViewScreen::new(p, c));
        if wait.is_empty() {
            app.wait_jobs();
        } else {
            wait_for(&mut app, wait);
        }
        (fx, app)
    };
    let forever = "while :; do sleep 0.1; done";
    let (fx, app) = mk(
        &format!("#!/bin/sh\necho $$ > pid\necho 'Processing project web-store'\n{forever}\n"),
        CommandId::Process,
        "Processing project",
    );
    out.push(("start", fx, app));
    let (fx, app) = running_layout_app();
    out.push(("running", fx, app));
    let (fx, mut app) = running_layout_app();
    key(&mut app, KeyCode::Esc);
    out.push(("stop-dialog", fx, app));
    let (fx, mut app) = mk(
        &format!(
            "#!/bin/sh\necho $$ > pid\ntrap '' INT\necho 'Batch 1/4: Processing batch 1/4 (5 files, 3 in flight)'\n{forever}\n"
        ),
        CommandId::Process,
        "Batch 1/4",
    );
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    out.push(("stopping", fx, app));
    let script = process_script(
        &records(r#","costUsd":0.5"#, r#","costUsd":0.25"#),
        &format!("{}\nexit 0", done_record()),
    );
    let (fx, app) = mk(&script, CommandId::Process, "");
    out.push(("findings", fx, app));
    let (fx, app) = mk(
        "#!/bin/sh\necho 'Batch 1/2: Processing batch 1/2 (5 files, 1 in flight)'\necho '  Batch 1/2 complete: 5 analyses, 0 findings (1 in flight, 1/2 done)'\necho '  Batch 2/2 complete: 5 analyses, 0 findings (0 in flight, 2/2 done)'\nexit 0\n",
        CommandId::Process,
        "",
    );
    out.push(("done", fx, app));
    let (fx, mut app) = mk(
        &format!(
            "#!/bin/sh\necho $$ > pid\ntrap 'exit 130' INT\necho '  Resuming run: {RUN}'\necho 'Batch 1/4: Processing batch 1/4 (5 files, 3 in flight)'\necho '  Batch 1/4 complete: 5 analyses, 0 findings (3 in flight, 1/4 done)'\n{forever}\n"
        ),
        CommandId::Process,
        "1 of 4 done",
    );
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    wait_for(&mut app, "Stopped by you");
    out.push(("stopped", fx, app));
    let (fx, app) = mk(
        &failed_with_error(
            "Agent output did not include any of the 5 target file(s). First 400 chars: I could not open src/api/search/facets/build-elastic-query-from-filters.ts because the path was outside the root",
        ),
        CommandId::Process,
        "",
    );
    out.push(("failed", fx, app));
    let (fx, app) = mk(
        "#!/bin/sh\necho 'Batch 1/4: Processing batch 1/4 (5 files, 1 in flight)'\necho '  Batch 1/4 complete: 5 analyses, 0 findings (0 in flight, 1/4 done)'\necho '  Processing stopped: northwind quota/credits exhausted (5 analyses, 0 batch(es) failed before stop)'\nexit 1\n",
        CommandId::Process,
        "",
    );
    out.push(("credits", fx, app));
    let (fx, app) = mk(
        "#!/bin/sh\necho 'error: needs a model'\nexit 2\n",
        CommandId::Setup,
        "",
    );
    out.push(("needs-input", fx, app));
    let (fx, app) = mk("#!/bin/sh\nexit 3\n", CommandId::Init, "");
    out.push(("limit", fx, app));
    let (fx, app) = mk(
        "#!/bin/sh\necho started\nkill -KILL $$\n",
        CommandId::Process,
        "",
    );
    out.push(("signal", fx, app));
    let (fx, app) = mk(
        "#!/bin/sh\necho 'Processing project web-store'\necho '  No files to process'\nexit 0\n",
        CommandId::Process,
        "",
    );
    out.push(("nothing", fx, app));
    let (fx, app) = mk(
        &format!("#!/bin/sh\necho $$ > pid\necho 'Scanning project web-store'\n{forever}\n"),
        CommandId::Scan,
        "Scanning project",
    );
    out.push(("nobatch-running", fx, app));
    let (fx, app) = mk(
        "#!/bin/sh\necho 'Scan complete in 1.2s — 97 file(s) with candidates, 188 total matches'\nexit 0\n",
        CommandId::Scan,
        "",
    );
    out.push(("nobatch-done", fx, app));
    let (fx, app) = mk(
        "#!/bin/sh\necho 'enriched'\nexit 0\n",
        CommandId::Enrich,
        "",
    );
    out.push(("nobatch-paid-done", fx, app));
    let (fx, app) = mk(
        "#!/bin/sh\necho 'Revalidating project web-store'\nexit 0\n",
        CommandId::Revalidate,
        "",
    );
    out.push(("revalidate-done", fx, app));
    out
}

const SIZES: [(u16, u16); 4] = [(80, 24), (100, 30), (120, 36), (160, 40)];

/// Text renderings of the run view for the record (running, the stop dialog, stopping, stopped,
/// done and done with findings at 80x24 and 120x36), when DEEPSEC_TUI_SAVE_RENDERINGS names a
/// folder (Home and the other screens: whole_tests::save_home_renderings).
#[test]
fn save_run_view_renderings() {
    let Some(dir) = std::env::var_os("DEEPSEC_TUI_SAVE_RENDERINGS") else {
        return;
    };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let keep = [
        "running",
        "stop-dialog",
        "stopping",
        "stopped",
        "done",
        "findings",
    ];
    for (name, _fx, mut app) in all_states() {
        if !keep.contains(&name) {
            continue;
        }
        for (w, h) in [(80u16, 24u16), (120, 36)] {
            let s = screen(&mut app, w, h).join("\n");
            std::fs::write(dir.join(format!("run-{name}-{w}x{h}.txt")), s + "\n").unwrap();
        }
    }
}

// DESIGN.md §4 Clip rule, §8.7, §8.11: every state of the run view
// (start, running, stop dialog, stopping, each end state, nothing to do,
// commands with no batches) at every size: nothing cut without the
// ellipsis, nothing drawn on a border.
#[test]
fn golden_clip_rule_for_every_run_view_state() {
    for (name, _fx, mut app) in all_states() {
        for (w, h) in SIZES {
            if let Err(e) = crate::ui::cliptest::check(w, h, |f| app.draw(f)) {
                panic!("{name} at {w}x{h}:\n{e}");
            }
        }
    }
}

fn body_text(s: &mut RunViewScreen, ctx: &Ctx, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| s.draw(f, f.area(), ctx)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
        .collect()
}

// DESIGN.md §6: the summary facts are whole at every size: six
// four-digit severity counts take two rows instead of being cut, and the
// revalidate totals drop whole parts instead of cutting one.
#[test]
fn summary_facts_with_big_numbers_are_never_cut() {
    let (fx, mut ctx) = fixture("#!/bin/sh\n");
    let mut s = RunViewScreen::new(plan(&fx, CommandId::Process), &ctx);
    let by = [
        ("CRITICAL", 1234),
        ("HIGH", 5678),
        ("MEDIUM", 9012),
        ("HIGH_BUG", 3456),
        ("BUG", 7890),
        ("LOW", 4321),
    ];
    s.facts.disk = Some(crate::run::disk::DiskProgress {
        findings_by_severity: by.iter().map(|(k, n)| (k.to_string(), *n)).collect(),
        cost_usd: Some(1234.5),
        ..Default::default()
    });
    s.facts.stats.batches_total = Some(12345);
    s.facts.stats.batches_done = 12000;
    s.facts.stats.batches_failed = 123;
    s.facts.in_flight = Some(12);
    let mut r = RunViewScreen::new(plan(&fx, CommandId::Revalidate), &ctx);
    r.facts.revalidate = Some([1234, 5678, 901, 2345, 678, 9012, 345]);
    for (w, h) in SIZES {
        ctx.size = (w, h);
        let body = h - 3;
        crate::ui::cliptest::check(w, body, |f| s.draw(f, f.area(), &ctx))
            .unwrap_or_else(|e| panic!("process {w}x{h}:\n{e}"));
        let all = body_text(&mut s, &ctx, w, body).join("\n");
        for word in ["CRIT 1234", "HIGH 5678", "MED 9012", "BUG 7890", "LOW 4321"] {
            assert!(all.contains(word), "{w}x{h}: {word}\n{all}");
        }
        assert!(all.contains("12000 of 12345 done"), "{all}");
        crate::ui::cliptest::check(w, body, |f| r.draw(f, f.area(), &ctx))
            .unwrap_or_else(|e| panic!("revalidate {w}x{h}:\n{e}"));
        let rows = body_text(&mut r, &ctx, w, body);
        let checked = rows.iter().find(|r| r.contains("Checked")).unwrap();
        assert!(checked.contains("1234 of 5678 findings"), "{checked}");
        assert!(!checked.contains('…'), "a part was cut: {checked}");
    }
}

// DESIGN.md §5: the stop dialog shows no '? help' and '?' does
// nothing there; its hints are buttons, press and esc back (prototype 21).
#[test]
fn stop_dialog_has_no_help_and_hints_esc_back() {
    let script = "#!/bin/sh\necho $$ > pid\necho running\nwhile :; do sleep 0.1; done\n";
    let (fx, ctx) = fixture(script);
    let mut app = start(&fx, ctx, CommandId::Scan);
    wait_for(&mut app, "running");
    key(&mut app, KeyCode::Esc);
    let rows = screen(&mut app, 80, 24);
    let hints = rows.last().unwrap();
    assert!(
        hints.contains("enter press") && hints.contains("esc back"),
        "{hints}"
    );
    assert!(!hints.contains("? help"), "{hints}");
    key(&mut app, KeyCode::Char('?'));
    assert!(!app.help_open());
    assert!(text(&mut app).contains("Stop this run?"));
    key(&mut app, KeyCode::Esc);
    assert!(!text(&mut app).contains("Stop this run?"));
    let _ = read_pid(&fx);
}

// DESIGN.md §8.11 Launch failure, §5: when deepsec cannot start, the user is back on the Review
// they came from, and esc walks back through the screens before it (Settings, Thinking, Model).
#[test]
fn start_failure_returns_to_the_original_review_and_esc_walks_back() {
    let (fx, ctx) = fixture("#!/nonexistent/interpreter\n");
    let mut app = App::new(ctx, Box::new(HomeScreen::new()));
    app.wait_jobs();
    let draft = plan(&fx, CommandId::Scan).draft;
    app.push(Box::new(crate::app::screens::form::FormScreen::new(
        draft.clone(),
        &app.ctx,
    )));
    let review = ReviewScreen::new(draft, &app.ctx).opened_from_form();
    app.push(Box::new(review));
    app.wait_jobs();
    let before = app.titles();
    assert_eq!(before, ["Home", "Settings", "Review"]);
    let o = key(&mut app, KeyCode::Enter);
    assert!(matches!(o, Outcome::Continue), "{o:?}");
    assert_eq!(app.titles(), before);
    assert!(app.note().is_some_and(|n| n.kind == NoteKind::Err));
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.titles(), ["Home", "Settings"]);
}

// DESIGN.md §4 pane titles, §8.7, §2 Markers: the summary box draws through the shared pane
// widget, '┌─ <cmd> · <project> ─…─ ✓ done ─┐'; the status marker keeps its colour, the word
// after it is in the default ink.
#[test]
fn summary_title_uses_the_pane_form_and_keeps_the_marker_colour() {
    use ratatui::style::Color;
    let (fx, ctx) = fixture(
        "#!/bin/sh\necho 'Batch 1/1: Processing batch 1/1 (5 files, 1 in flight)'\necho '  Batch 1/1 complete: 5 analyses, 0 findings (0 in flight, 1/1 done)'\nexit 0\n",
    );
    let p = plan(&fx, CommandId::Process);
    let mut app = start_with(ctx, |c| RunViewScreen::new(p, c));
    app.wait_jobs();
    let mut t = Terminal::new(TestBackend::new(120, 36)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let row: String = (0..120).map(|x| buf[(x, 1)].symbol()).collect();
    assert!(row.starts_with("┌─ process"), "{row}");
    assert!(row.ends_with("─ ✓ done ─┐"), "{row}");
    let mark = row.chars().position(|c| c == '✓').unwrap() as u16;
    assert_eq!(buf[(mark, 1)].fg, Color::Green, "{:?}", buf[(mark, 1)]);
    for x in mark + 2..mark + 6 {
        assert_eq!(buf[(x, 1)].fg, Color::Reset, "{:?}", buf[(x, 1)]);
    }
    // The log box: '┏━ Log ━…━ following newest ━┓'.
    let log = (2..36)
        .map(|y| (0..120).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .find(|r| r.contains(" Log "))
        .unwrap();
    assert!(log.starts_with("┏━ Log ━"), "{log}");
    assert!(log.ends_with("━ following newest ━┓"), "{log}");
}

// ---------------------------------------------------------------- run again

/// The screen as one line of words: borders gone, rows joined, so a
/// sentence wrapped over two rows is found whole.
fn flat(app: &mut App) -> String {
    screen(app, 120, 36)
        .iter()
        .map(|r| r.replace(['┃', '│'], " ").trim().to_string())
        .filter(|r| !r.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The Pi config of the fixture: one model, alpha/a1, so a re-run keeps
/// the model and level of the run that stopped.
fn with_pi(fx: &Fx, mut ctx: Ctx) -> Ctx {
    use crate::app::ctx::PiState;
    use crate::config::{self, Baseline};
    let agent = fx.ws.join("../../agent");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(
        agent.join("models.json"),
        r#"{"providers": {"alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions",
            "models": [{"id": "a1", "name": "Alpha One", "reasoning": true}]}}}"#,
    )
    .unwrap();
    std::fs::write(
        agent.join("settings.json"),
        r#"{"defaultModel": "alpha/a1"}"#,
    )
    .unwrap();
    ctx.agent_dir = agent.clone();
    ctx.pi = PiState::from_load(&agent, config::load(&agent, &Baseline::None));
    ctx
}

/// A run of cmd with alpha/a1 at level high and the extra values, ended
/// by the script.
fn ended_with(script: &str, cmd: CommandId, values: &[(&str, &str)]) -> (Fx, App) {
    let (fx, ctx) = fixture(script);
    let ctx = with_pi(&fx, ctx);
    let mut p = plan(&fx, cmd);
    if p.draft.uses_model() {
        p.draft.model = Some(ModelChoice {
            provider: "alpha".into(),
            id: "a1".into(),
            name: None,
        });
        p.draft.thinking = Some(ThinkingLevel::High);
    }
    for (k, v) in values {
        p.draft.values.insert((*k).into(), (*v).into());
    }
    let mut app = start_with(ctx, |c| RunViewScreen::new(p, c));
    app.wait_jobs();
    (fx, app)
}

/// A process run that prints its run id, then fails (exit 1).
const FAILED_WITH_RUN_ID: &str = "#!/bin/sh
echo 'Processing project web-store'
echo '  Resuming run: 20261124131502-a1b2c3d4e5f60718'
echo 'Batch 1/2: Processing batch 1/2 (5 files, 2 in flight)'
echo '  Batch 1/2 failed: Agent output did not include the target file (1 in flight, 1/2 done)'
echo '1 batch(es) errored — exiting 1 (agent failure, not a clean review).'
exit 1
";

// F7: a stopped full process run is run again as a new run through the
// re-run recipe Past runs uses (rerun-process: limit 50, the run's model
// and level), never as a resume by run id; the words say the finished
// batches are kept and point to no resume in Past runs.
#[test]
fn a_stopped_process_run_opens_a_new_run_through_the_rerun_recipe() {
    let script = "#!/bin/sh
echo $$ > pid
trap 'exit 130' INT
echo 'Processing project web-store'
echo '  Resuming run: 20261124131502-a1b2c3d4e5f60718'
echo 'Batch 1/4: Processing batch 1/4 (5 files, 3 in flight)'
echo '  Batch 1/4 complete: 5 analyses, 0 findings (3 in flight, 1/4 done)'
while :; do sleep 0.1; done
";
    let (fx, ctx) = fixture(script);
    let ctx = with_pi(&fx, ctx);
    let mut p = plan(&fx, CommandId::Process);
    p.draft.model = Some(ModelChoice {
        provider: "alpha".into(),
        id: "a1".into(),
        name: None,
    });
    p.draft.thinking = Some(ThinkingLevel::High);
    let mut app = start_with(ctx, |c| RunViewScreen::new(p, c));
    wait_for(&mut app, "1 of 4 done");
    key(&mut app, KeyCode::Esc);
    let dialog = flat(&mut app);
    assert!(dialog.contains("Finished batches are kept"), "{dialog}");
    assert!(dialog.contains("continues with what is left"), "{dialog}");
    assert!(!dialog.contains("Past runs"), "{dialog}");
    assert!(!dialog.to_lowercase().contains("resume"), "{dialog}");
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    wait_for(&mut app, &format!("{} stopped", G.stopped));
    let t = flat(&mut app);
    assert!(t.contains("Stopped by you after 1 of 4 batches."), "{t}");
    assert!(t.contains("Finished batches are kept"), "{t}");
    assert!(!t.to_lowercase().contains("resume"), "{t}");
    assert!(t.contains("r review and run"), "{t}");
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(app.titles().last().unwrap(), "Review");
    let s = screen(&mut app, 200, 50).join("\n");
    assert!(!s.contains("--run-id"), "{s}");
    assert!(s.contains("--limit 50"), "{s}");
    assert!(s.contains("--project-id web-store"), "{s}");
    assert!(s.contains("--model alpha/a1"), "{s}");
    assert!(s.contains("--thinking-level high"), "{s}");
    assert!(s.contains("Finish an AI review that stopped"), "{s}");
}

// Opus final review F20 (repro R9b): a stopped new-pass run (`process
// --reinvestigate 7`) is run again as that pass. A plain `process` would
// review the files the pass held without marker 7 (cli.mjs 72935), so they
// stay in pass 7 (72737-72746) and the next pass run pays for them again.
// The re-run keeps the pass number, the file limit and the path filter.
#[test]
fn a_stopped_pass_runs_again_as_the_same_pass() {
    let (_fx, mut app) = ended_with(
        FAILED_WITH_RUN_ID,
        CommandId::Process,
        &[("reinvestigate", "7"), ("limit", "3"), ("filter", "src/")],
    );
    let t = flat(&mut app);
    assert!(t.contains("the same pass (7)"), "{t}");
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(app.titles().last().unwrap(), "Review");
    let s = screen(&mut app, 200, 50).join("\n");
    assert!(s.contains("--reinvestigate 7"), "{s}");
    assert!(s.contains("--limit 3"), "{s}");
    assert!(s.contains("--filter src/"), "{s}");
    assert!(!s.contains("--run-id"), "{s}");
    // `--reinvestigate` without a number reads every file again: its re-run
    // keeps that and says so, never "what is left".
    let (_fx, mut app) = ended_with(
        FAILED_WITH_RUN_ID,
        CommandId::Process,
        &[("reinvestigate", "")],
    );
    let t = flat(&mut app);
    assert!(!t.contains("continues with what is left"), "{t}");
    assert!(t.contains("reads every file again"), "{t}");
    key(&mut app, KeyCode::Char('r'));
    let s = screen(&mut app, 200, 50).join("\n");
    assert!(s.contains("--reinvestigate"), "{s}");
    assert!(!s.contains("--reinvestigate 7"), "{s}");
}

// F7: after an out-of-credits stop the words say what to do first (add
// credits), and r opens the same new run, without a run id.
#[test]
fn out_of_credits_says_what_to_do_first_and_runs_again_without_a_run_id() {
    let script = "#!/bin/sh
echo '  Resuming run: 20261124131502-a1b2c3d4e5f60718'
echo 'Batch 1/4: Processing batch 1/4 (5 files, 1 in flight)'
echo '  Batch 1/4 complete: 5 analyses, 0 findings (0 in flight, 1/4 done)'
echo '  Processing stopped: northwind quota/credits exhausted (5 analyses, 0 batch(es) failed before stop)'
exit 1
";
    let (_fx, mut app) = ended_with(script, CommandId::Process, &[]);
    let t = flat(&mut app);
    assert!(t.contains("! out of credits"), "{t}");
    assert!(
        t.contains("Stopped: northwind credits ran out after 1 of 4 batches. First add credits"),
        "{t}"
    );
    assert!(!t.to_lowercase().contains("resume"), "{t}");
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(app.titles().last().unwrap(), "Review");
    let s = screen(&mut app, 200, 50).join("\n");
    assert!(!s.contains("--run-id"), "{s}");
    assert!(s.contains("--limit 50"), "{s}");
}

// F7: a failed revalidate or triage run opens a new run of its own re-run
// recipe, as in Past runs (rerun-revalidate, rerun-triage), without a run id.
#[test]
fn a_failed_revalidate_or_triage_run_opens_its_rerun_recipe() {
    let (_fx, mut app) = ended_with(FAILED_WITH_RUN_ID, CommandId::Revalidate, &[]);
    let t = flat(&mut app);
    assert!(t.contains("Finished batches are kept"), "{t}");
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(app.titles().last().unwrap(), "Review");
    let s = screen(&mut app, 200, 50).join("\n");
    assert!(s.contains("deepsec revalidate"), "{s}");
    // The stopped run had no severity floor (all severities): the new one
    // keeps that (review round 2 F15), instead of the recipe's HIGH.
    assert!(!s.contains("--min-severity"), "{s}");
    assert!(!s.contains("--run-id"), "{s}");

    // Review round 2 F15: the re-run keeps what made the stopped re-check
    // that run. With --force deepsec re-checks findings that have a verdict
    // (cli.mjs 73127), so without it an after-fix re-check would check
    // nothing; the words say that it checks them again, not "what is left".
    let (_fx, mut app) = ended_with(
        FAILED_WITH_RUN_ID,
        CommandId::Revalidate,
        &[
            ("force", ""),
            ("min-severity", "LOW"),
            ("filter", "src/api/"),
        ],
    );
    let t = flat(&mut app);
    assert!(!t.contains("continues with what is left"), "{t}");
    assert!(t.contains("checks its findings again"), "{t}");
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(app.titles().last().unwrap(), "Review");
    let s = screen(&mut app, 200, 50).join("\n");
    assert!(s.contains("--force"), "{s}");
    assert!(s.contains("--min-severity LOW"), "{s}");
    assert!(s.contains("--filter src/api/"), "{s}");
    // All severities (no floor) stays all severities.
    let (_fx, mut app) = ended_with(FAILED_WITH_RUN_ID, CommandId::Revalidate, &[("force", "")]);
    key(&mut app, KeyCode::Char('r'));
    let s = screen(&mut app, 200, 50).join("\n");
    assert!(!s.contains("--min-severity"), "{s}");

    let (_fx, mut app) = ended_with("#!/bin/sh\nexit 1\n", CommandId::Triage, &[]);
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(app.titles().last().unwrap(), "Review");
    let s = screen(&mut app, 200, 50).join("\n");
    assert!(s.contains("deepsec triage"), "{s}");
    assert!(s.contains("Finish a triage that stopped"), "{s}");
}

// F7: a stopped change check offers the matching check as Past runs does:
// a list made again now (uncommitted), deepsec's own diff again (--diff
// <ref>), or the settings when no list is known. Review round 2 F13 (repro
// R6): its words state the cost of each kind. A list made again leaves out
// the files the stopped run finished (they have a review newer than the
// direct-mode scan, scanFiles 66816 then 72921-72940); only deepsec's own
// --diff <ref> claims every file again (72741-72752, 72802-72816).
#[test]
fn a_stopped_change_check_offers_the_matching_check() {
    let (_fx, mut app) = ended_with(
        FAILED_WITH_RUN_ID,
        CommandId::Process,
        &[("diff-working", "")],
    );
    let t = flat(&mut app);
    assert!(t.contains("leaves out the files already reviewed"), "{t}");
    assert!(!t.contains("reads all its files again"), "{t}");
    assert!(!t.to_lowercase().contains("resume"), "{t}");
    key(&mut app, KeyCode::Char('r'));
    let note = app.note().unwrap().text.clone();
    assert!(note.contains("did not keep the list"), "{note}");
    app.wait_jobs();
    assert_ne!(app.titles().last().unwrap(), "Review");

    let (_fx, mut app) = ended_with(FAILED_WITH_RUN_ID, CommandId::Process, &[("diff", "main")]);
    let t = flat(&mut app);
    assert!(t.contains("reads all its files again"), "{t}");
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(app.titles().last().unwrap(), "Review");
    let s = screen(&mut app, 200, 50).join("\n");
    assert!(s.contains("--diff main"), "{s}");
    assert!(!s.contains("--run-id"), "{s}");

    let (_fx, mut app) = ended_with(
        FAILED_WITH_RUN_ID,
        CommandId::Process,
        &[("files", "src/a.ts")],
    );
    let t = flat(&mut app);
    assert!(t.contains("choose the files again"), "{t}");
    assert!(!t.contains("reads all its files again"), "{t}");
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(app.titles().last().unwrap(), "Settings");
    assert!(app.note().unwrap().text.contains("kept no list"));
}

// F7: the stop dialog of a change check says that running it again reads
// all its files again, and sends nobody to Past runs.
#[test]
fn stop_dialog_of_a_change_check_says_its_files_are_read_again() {
    let script = "#!/bin/sh\necho $$ > pid\ntrap 'exit 130' INT\necho 'Batch 1/4: Processing batch 1/4 (5 files, 3 in flight)'\nwhile :; do sleep 0.1; done\n";
    let (fx, ctx) = fixture(script);
    let mut p = plan(&fx, CommandId::Process);
    p.draft.values.insert("diff".into(), "main".into());
    let mut app = start_with(ctx, |c| RunViewScreen::new(p, c));
    wait_for(&mut app, "Batch 1/4");
    key(&mut app, KeyCode::Esc);
    let t = flat(&mut app);
    assert!(t.contains("Stop this run?"), "{t}");
    assert!(t.contains("Finished batches are kept"), "{t}");
    assert!(t.contains("reads all its files again"), "{t}");
    assert!(!t.contains("Past runs"), "{t}");
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    wait_for(&mut app, &format!("{} stopped", G.stopped));
}

// ------------------------------------------------- stop run of 2026-11-25

/// The stop run of 2026-11-25 (evidence2, run 20261125180318-e86429d5e87464c4,
/// shortened): batch 1 (src/backup.ts) prints its agent's cost, then its
/// batch line with 5 findings, and only then is its file record written
/// (cost 0.002252125, 1 CRITICAL, 2 MEDIUM, 2 BUG); batch 2 (src/users.ts)
/// starts and never ends. deepsec ignores SIGINT here (as with the Pi
/// agent). Each step waits for a file the test creates: go1, go2, go3.
fn stop_run_script() -> String {
    let rec = format!(
        r#"printf '{{"runId":"{RUN}","projectId":"web-store","createdAt":"2026-11-25T18:03:18.960Z","type":"process","phase":"running","pid":%s,"stats":{{}}}}' $$ > data/web-store/runs/{RUN}.json"#
    );
    let f = |sev: &str| {
        format!(
            r#"{{"severity":"{sev}","vulnSlug":"x","title":"{sev}","producedByRunId":"{RUN}"}}"#
        )
    };
    let new = [f("CRITICAL"), f("MEDIUM"), f("MEDIUM"), f("BUG"), f("BUG")].join(",");
    format!(
        r#"#!/bin/sh
echo $$ > pid
mkdir -p data/web-store/runs data/web-store/files/src
{rec}
printf '{{"filePath":"src/backup.ts","status":"processing","lockedByRunId":"{RUN}","analysisHistory":[],"findings":[]}}' > data/web-store/files/src/backup.ts.json
printf '{{"filePath":"src/users.ts","status":"processing","lockedByRunId":"{RUN}","analysisHistory":[],"findings":[]}}' > data/web-store/files/src/users.ts.json
trap '' INT
echo 'Processing project web-store'
echo 'Batch 1/3: Processing batch 1/3 (1 files, 1 in flight)'
echo '  > Investigating 1 file(s) with Pi (anthropic/claude-haiku-5-5)'
echo '    Pi turn 1 (investigate)'
echo '    tool: read: src/backup.ts'
while [ ! -f go1 ]; do sleep 0.05; done
echo '    Investigation complete (12.8s, 1 turns, 2 tool calls $0.002 2222 tokens)'
while [ ! -f go2 ]; do sleep 0.05; done
echo '  Batch 1/3 complete: 1 analyses, 5 findings (0 in flight, 1/3 done)'
while [ ! -f go3 ]; do sleep 0.05; done
printf '{{"filePath":"src/backup.ts","status":"analyzed","analysisHistory":[{{"runId":"{RUN}","costUsd":0.002252125}}],"findings":[{new}]}}' > data/web-store/files/src/backup.ts.json
echo 'Batch 2/3: Processing batch 2/3 (1 files, 1 in flight)'
echo '  > Investigating 1 file(s) with Pi (anthropic/claude-haiku-5-5)'
echo '    Pi turn 1 (investigate)'
while :; do sleep 0.1; done
"#
    )
}

fn go(fx: &Fx, step: &str) {
    std::fs::write(fx.ws.join(step), "").unwrap();
}

/// The text inside the stop dialog's box, rows joined with spaces.
fn dialog_text(app: &mut App) -> String {
    let rows: Vec<Vec<String>> = screen(app, 120, 36)
        .iter()
        .map(|r| r.chars().map(String::from).collect())
        .collect();
    let Some(top) = rows
        .iter()
        .position(|r| r.concat().contains("Stop this run?"))
    else {
        return String::new();
    };
    let left = rows[top].iter().position(|c| c == "┏").unwrap();
    let right = left + 1 + rows[top][left + 1..].iter().position(|c| c == "┓").unwrap();
    let mut out = Vec::new();
    for r in &rows[top + 1..] {
        if r[left] == "┗" {
            break;
        }
        out.push(r[left + 1..right].concat().trim().to_string());
    }
    out.join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// Stop run of 2026-11-25 (item 1): the dialog does not pause the run, and
// the batch running when it opened finished before the confirm and was
// kept. The dialog says what happens at the confirm, shows the live batch
// line so a batch is seen to finish, and claims nothing about cost it
// cannot know: deepsec records none for a lost batch, the provider may
// still charge for its part.
#[test]
fn stop_dialog_speaks_of_the_moment_of_confirming_and_shows_the_live_batches() {
    let (fx, ctx) = fixture(&stop_run_script());
    let p = plan(&fx, CommandId::Process);
    let mut app = start_with(ctx, |c| {
        RunViewScreen::new(p, c).with_kill_after(Duration::from_millis(300))
    });
    wait_for(&mut app, "tool: read: src/backup.ts");
    key(&mut app, KeyCode::Esc);
    let d = dialog_text(&mut app);
    assert!(d.contains("ended when you confirm"), "{d}");
    assert!(d.contains("A batch still running then is lost"), "{d}");
    assert!(
        d.contains("a batch that finishes before that is kept"),
        "{d}"
    );
    assert!(
        d.contains("deepsec records no cost for a lost batch"),
        "{d}"
    );
    assert!(
        d.contains("the provider may still charge for the part it did"),
        "{d}"
    );
    assert!(!d.contains("paid for"), "{d}");
    assert!(!d.contains("the batch in progress"), "{d}");
    assert!(d.contains("0 of 3 done · 1 running"), "{d}");
    go(&fx, "go1");
    go(&fx, "go2");
    go(&fx, "go3");
    pump(&mut app, "the batch to finish inside the dialog", |a, _| {
        dialog_text(a).contains("1 of 3 done · 1 running")
    });
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    wait_for(&mut app, &format!("{} stopped", G.stopped));
}

// Stop run of 2026-11-25 (item 3): one frame showed '$0.002 so far' (the
// agent's cost line) beside 0 findings, because the batch line had counted
// 5 findings that the file records, the source of the severities, did not
// hold yet. A frame never shows the cost of a batch whose findings are not
// counted: the agent's cost waits for its batch line, and findings the
// output counted ahead of the records are shown as a total, marked as
// updating.
#[test]
fn a_frame_never_shows_a_cost_ahead_of_its_findings() {
    let (fx, ctx) = fixture(&stop_run_script());
    let mut app = start(&fx, ctx, CommandId::Process);
    wait_for(&mut app, "tool: read: src/backup.ts");
    // The disk watcher has read the records (all zero) by now.
    std::thread::sleep(Duration::from_millis(1200));
    app.poll_jobs();
    go(&fx, "go1");
    wait_for(&mut app, "Investigation complete");
    let t = text(&mut app);
    assert!(t.contains("Cost      not known yet"), "{t}");
    go(&fx, "go2");
    wait_for(&mut app, "1/3 done)");
    let t = text(&mut app);
    assert!(
        t.contains("Findings  5 new; severities are still being read from the run records"),
        "{t}"
    );
    assert!(t.contains("$0.002 so far"), "{t}");
    go(&fx, "go3");
    pump(&mut app, "the records", |a, _| text(a).contains("◆ CRIT 1"));
    let t = text(&mut app);
    assert!(t.contains("■ MED 2"), "{t}");
    assert!(t.contains("○ BUG 2"), "{t}");
    assert!(t.contains("$0.0023 so far"), "{t}");
}

// Stop run of 2026-11-25 (item 2): the stopped run's end state shows the
// cost the file records hold for its kept batch and says that the lost
// batch's cost is not in it; the sentence claims nothing it cannot know.
#[test]
fn stopped_end_state_says_the_lost_batch_cost_is_not_included() {
    let (fx, ctx) = fixture(&stop_run_script());
    let p = plan(&fx, CommandId::Process);
    let mut app = start_with(ctx, |c| {
        RunViewScreen::new(p, c).with_kill_after(Duration::from_millis(300))
    });
    go(&fx, "go1");
    go(&fx, "go2");
    go(&fx, "go3");
    wait_for(&mut app, "Batch 2/3");
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    wait_for(&mut app, &format!("{} stopped", G.stopped));
    pump(&mut app, "the records", |a, _| text(a).contains("◆ CRIT 1"));
    let t = flat(&mut app);
    assert!(
        t.contains("Cost $0.0023 recorded; the lost batch's cost is not included"),
        "{t}"
    );
    assert!(t.contains("Stopped by you after 1 of 3 batches."), "{t}");
    assert!(
        t.contains(
            "The batch in progress was lost; the provider may still charge for the part it did."
        ),
        "{t}"
    );
    assert!(!t.contains("paid for"), "{t}");
    // DESIGN.md §4 Clip rule: the longer cost words are never cut.
    for (w, h) in SIZES {
        if let Err(e) = crate::ui::cliptest::check(w, h, |f| app.draw(f)) {
            panic!("{w}x{h}:\n{e}");
        }
    }
}
