//! Child process tests with fake deepsec shell scripts. Never runs the real
//! deepsec.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use super::{
    MAX_LINE_BYTES, PI_AGENT_DIR_ENV, RunHandle, RunMode, RunPlan, Started, StdoutCopy, end_groups,
};
use crate::run::event::{
    BatchCounts, CopyEnd, ExitMeaning, ExitOutcome, Progress, RunCommand, RunEvent,
};

const TIMEOUT: Duration = Duration::from_secs(20);

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    crate::testprog::write_program(&path, &format!("#!/bin/sh\n{body}"));
    path
}

/// A plan that runs `sh <script> <args>`.
fn sh_plan(script: &Path, args: &[&str], cwd: &Path, mode: RunMode) -> RunPlan {
    let mut argv: Vec<OsString> = vec![script.into()];
    argv.extend(args.iter().map(OsString::from));
    RunPlan::new(argv, cwd, mode).with_program("/bin/sh")
}

fn monitored(plan: &RunPlan) -> RunHandle {
    match plan.start().expect("spawn") {
        Started::Running(h) => h,
        Started::Finished(_) => panic!("monitored plan finished synchronously"),
    }
}

fn handoff(plan: &RunPlan) -> ExitOutcome {
    match plan.start().expect("spawn") {
        Started::Finished(out) => out,
        Started::Running(_) => panic!("handoff plan returned a handle"),
    }
}

/// All events until the receiver disconnects; fails on a hang.
fn collect(handle: &RunHandle) -> Vec<RunEvent> {
    let deadline = Instant::now() + TIMEOUT;
    let mut events = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match handle.events.recv_timeout(left) {
            Ok(e) => events.push(e),
            Err(RecvTimeoutError::Disconnected) => return events,
            Err(RecvTimeoutError::Timeout) => {
                panic!("no disconnect within {TIMEOUT:?}: {events:?}")
            }
        }
    }
}

/// Waits for a line whose text equals `want`; returns the events before it.
fn wait_for_line(handle: &RunHandle, want: &str) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match handle.events.recv_timeout(left) {
            Ok(RunEvent::Line(l)) if l.text == want => return,
            Ok(_) => {}
            Err(e) => panic!("line {want:?} never arrived: {e:?}"),
        }
    }
}

fn texts(events: &[RunEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::Line(l) => Some(l.text.clone()),
            _ => None,
        })
        .collect()
}

fn exit_of(events: &[RunEvent]) -> ExitOutcome {
    match events.last() {
        Some(RunEvent::Exit(out)) => *out,
        other => panic!("last event is not Exit: {other:?}"),
    }
}

fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks existence. A zombie still exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

// Requirement: stdout and stderr lines arrive in order, raw keeps ANSI,
// known lines are followed by their parsed progress, Exit comes last.
// The two streams are separate pipes (review F5), so their relative order
// is only defined for writes that do not land between the same two polls:
// the stderr line is written with a pause on both sides.
// With a stdout copy, the child's stdout bytes reach it
// unchanged (ANSI, invalid UTF-8, no final newline, a line longer than one
// read) and stderr does not; the log still gets the lines of both (review F5).
#[test]
fn stdout_copy_gets_the_exact_stdout_bytes_and_no_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "json.sh",
        "printf '{\"a\": \"\\033[1mx\\033[0m\\377\"}\\n'\n\
         echo 'noise' >&2\n\
         head -c 20000 /dev/zero | tr '\\0' 'y'\n\
         printf '\\n]'\n",
    );
    let out = dir.path().join("out");
    let plan = sh_plan(&script, &[], dir.path(), RunMode::Monitored)
        .with_stdout_copy(StdoutCopy::new(std::fs::File::create(&out).unwrap()));
    let events = collect(&monitored(&plan));
    assert_eq!(exit_of(&events).code, Some(0));
    let mut want = b"{\"a\": \"\x1b[1mx\x1b[0m\xff\"}\n".to_vec();
    want.extend(std::iter::repeat_n(b'y', 20000));
    want.extend(b"\n]");
    assert_eq!(std::fs::read(&out).unwrap(), want);
    let t = texts(&events);
    assert!(t.contains(&"noise".to_string()), "{t:?}");
    assert!(t.contains(&"]".to_string()), "{t:?}");
}

fn copy_end(events: &[RunEvent]) -> Option<CopyEnd> {
    events.iter().find_map(|e| match e {
        RunEvent::CopyEnded(c) => Some(c.clone()),
        _ => None,
    })
}

// A write error of the stdout copy (a full disk: /dev/full) is
// reported as CopyEnded(Failed) before Exit, not taken for a closed reader;
// the child still runs to its end and its lines reach the log (review F5).
#[test]
fn stdout_copy_write_error_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "full.sh", "echo one\necho two\nexit 0\n");
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let plan = sh_plan(&script, &[], dir.path(), RunMode::Monitored)
        .with_stdout_copy(StdoutCopy::new(full));
    let events = collect(&monitored(&plan));
    assert_eq!(exit_of(&events).code, Some(0));
    match copy_end(&events) {
        Some(CopyEnd::Failed(msg)) => assert!(msg.contains("No space left"), "{msg}"),
        other => panic!("no copy failure reported: {other:?}"),
    }
    assert!(copy_end(&events).unwrap().incomplete());
    assert_eq!(texts(&events), vec!["one", "two"]);
}

// A reader that closes early (broken pipe) stops the copy and is
// told apart from a write error; the child runs to its end, every line
// still reaches the log (review F5).
#[test]
fn stdout_copy_reader_closed_stops_copying() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "pipe.sh",
        "i=0\nwhile [ $i -lt 2000 ]; do echo \"line $i\"; i=$((i+1)); done\nexit 0\n",
    );
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let plan = sh_plan(&script, &[], dir.path(), RunMode::Monitored).with_stdout_copy(
        StdoutCopy::new(std::fs::File::from(std::os::fd::OwnedFd::from(writer))),
    );
    let events = collect(&monitored(&plan));
    assert_eq!(exit_of(&events).code, Some(0));
    assert_eq!(copy_end(&events), Some(CopyEnd::ReaderClosed));
    assert!(!CopyEnd::ReaderClosed.incomplete());
    assert_eq!(texts(&events).len(), 2000);
}

// A stdout copy whose reader does not read blocks only the
// child's stdout (back-pressure); stderr keeps draining, so its lines
// arrive meanwhile. Once the reader reads, every byte arrives (review F5).
#[test]
fn blocked_stdout_copy_keeps_stderr_draining() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "block.sh",
        "head -c 2000000 /dev/zero &\n\
         i=0\nwhile [ $i -lt 5 ]; do echo \"e$i\" >&2; i=$((i+1)); sleep 0.05; done\n\
         wait\nexit 0\n",
    );
    let (mut reader, writer) = std::io::pipe().unwrap();
    let plan = sh_plan(&script, &[], dir.path(), RunMode::Monitored).with_stdout_copy(
        StdoutCopy::new(std::fs::File::from(std::os::fd::OwnedFd::from(writer))),
    );
    let handle = monitored(&plan);
    // Nobody reads the copy yet: the stderr lines must arrive anyway.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    while !seen.contains(&"e4".to_string()) {
        let left = deadline.saturating_duration_since(Instant::now());
        match handle.events.recv_timeout(left) {
            Ok(RunEvent::Line(l)) if l.text.starts_with('e') => seen.push(l.text),
            Ok(_) => {}
            Err(e) => {
                let _ = handle.kill();
                panic!("stderr lines stuck behind the blocked copy: {seen:?} {e:?}");
            }
        }
    }
    assert!(
        handle.try_wait().is_none(),
        "the child did not feel back-pressure"
    );
    let copier = std::thread::spawn(move || {
        use std::io::Read;
        let mut n = 0usize;
        let mut buf = [0u8; 65536];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => return n,
                Ok(k) => n += k,
            }
        }
    });
    let events = collect(&handle);
    assert_eq!(exit_of(&events).code, Some(0));
    assert_eq!(copy_end(&events), None, "{:?}", copy_end(&events));
    drop(plan);
    assert_eq!(copier.join().unwrap(), 2_000_000);
}

// When the run is reported as ended while the copy still waits
// for its reader (here a grandchild holds stdout open and nobody reads the
// copy), the copy is reported as unfinished, so it is not taken for complete (review F5).
#[test]
fn unfinished_stdout_copy_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "unfinished.sh",
        "head -c 2000000 /dev/zero &\nexit 0\n",
    );
    let (reader, writer) = std::io::pipe().unwrap();
    let plan = sh_plan(&script, &[], dir.path(), RunMode::Monitored).with_stdout_copy(
        StdoutCopy::new(std::fs::File::from(std::os::fd::OwnedFd::from(writer))),
    );
    let events = collect(&monitored(&plan));
    // Let the grandchild finish: the copy's reader goes away.
    drop(reader);
    assert_eq!(exit_of(&events).code, Some(0));
    assert_eq!(copy_end(&events), Some(CopyEnd::Unfinished));
}

// A hand-over child gets the signal that stop names; one that
// ignores it is killed after the grace and reaped. Only kill and waitpid,
// no /proc. stop names the signal once the script set its trap (review F10).
#[test]
fn handoff_until_passes_the_signal_on_and_escalates_to_sigkill() {
    let dir = tempfile::tempdir().unwrap();
    let run = |name: &str, trap: &str, grace: Duration| {
        let ready = dir.path().join(format!("{name}.ready"));
        let script = write_script(
            dir.path(),
            name,
            &format!("{trap}\n: > {name}.ready\nwhile :; do sleep 0.05; done\n"),
        );
        let started = Instant::now();
        let out = sh_plan(&script, &[], dir.path(), RunMode::Handoff)
            .run_handoff_until(|| ready.exists().then_some(libc::SIGTERM), grace)
            .unwrap();
        (out, started.elapsed())
    };
    let (out, took) = run("polite.sh", "trap 'exit 143' TERM", Duration::from_secs(10));
    assert_eq!(out.code, Some(143), "{out:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    let (out, took) = run("stubborn.sh", "trap '' TERM", Duration::from_millis(300));
    assert_eq!(out.signal, Some(libc::SIGKILL), "{out:?}");
    assert!(took >= Duration::from_millis(300), "{took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

// A SIGTERM passed on to a hand-over child
// reaches its whole process tree. The child starts a grandchild that
// ignores SIGTERM and itself exits on SIGTERM; after run_handoff_until
// returns, no process of the tree is left (review F10, validation 10).
#[test]
fn handoff_until_ends_the_whole_process_tree() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "tree.sh",
        "sh -c \"trap '' TERM; while :; do sleep 0.05; done\" &\n\
         echo $! > gc.pid\n\
         trap 'exit 143' TERM\n\
         : > tree.ready\n\
         while :; do sleep 0.05; done\n",
    );
    let ready = dir.path().join("tree.ready");
    let started = Instant::now();
    let out = sh_plan(&script, &[], dir.path(), RunMode::Handoff)
        .run_handoff_until(
            || ready.exists().then_some(libc::SIGTERM),
            Duration::from_millis(500),
        )
        .unwrap();
    assert_eq!(out.code, Some(143), "{out:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    let gc: u32 = std::fs::read_to_string(dir.path().join("gc.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while pid_alive(gc) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let survived = pid_alive(gc);
    if survived {
        // SAFETY: cleanup of the grandchild this test started.
        unsafe { libc::kill(gc as libc::pid_t, libc::SIGKILL) };
    }
    assert!(!survived, "grandchild {gc} survived the hand-over stop");
}

#[test]
fn lines_arrive_in_order_with_progress_and_exit_last() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "canned.sh",
        "printf '\\033[1mProcessing\\033[0m project \\033[1macme\\033[0m\\n'\n\
         echo '  Agent: pi (zai/glm-5.2)'\n\
         sleep 0.2; echo 'warn on stderr' >&2; sleep 0.2\n\
         printf '\\033[1mBatch 1/2\\033[0m: Processing batch 1/2 (5 files, 1 in flight)\\n'\n\
         printf '  \\033[32m  Investigation complete (3.5s, 2 turns, 4 tool calls $0.120)\\033[0m\\n'\n\
         echo '  Batch 1/2 complete: 5 analyses, 1 findings (0 in flight, 1/2 done)'\n\
         echo\n\
         printf '\\033[32mProcessing complete.\\033[0m Run: \\033[1m20261124101010-0123456789abcdef\\033[0m\\n'\n\
         printf 'no newline at end'\n",
    );
    let handle = monitored(&sh_plan(&script, &[], dir.path(), RunMode::Monitored));
    let events = collect(&handle);
    assert_eq!(
        texts(&events),
        vec![
            "Processing project acme",
            "  Agent: pi (zai/glm-5.2)",
            "warn on stderr",
            "Batch 1/2: Processing batch 1/2 (5 files, 1 in flight)",
            "    Investigation complete (3.5s, 2 turns, 4 tool calls $0.120)",
            "  Batch 1/2 complete: 5 analyses, 1 findings (0 in flight, 1/2 done)",
            "",
            "Processing complete. Run: 20261124101010-0123456789abcdef",
            "no newline at end",
        ]
    );
    match &events[0] {
        RunEvent::Line(l) => {
            assert_eq!(l.raw, "\x1b[1mProcessing\x1b[0m project \x1b[1macme\x1b[0m")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        events[1],
        RunEvent::Progress(Progress::RunStarted {
            command: RunCommand::Process,
            project: "acme".into()
        })
    );
    let batch_done_line = events
        .iter()
        .position(|e| matches!(e, RunEvent::Line(l) if l.text.contains("complete: 5 analyses")))
        .unwrap();
    assert_eq!(
        events[batch_done_line + 1],
        RunEvent::Progress(Progress::BatchFinished {
            index: 1,
            total: 2,
            counts: BatchCounts::Process {
                analyses: 5,
                findings: 1
            },
            in_flight: 0,
            done: 1,
        })
    );
    assert!(events.contains(&RunEvent::Progress(Progress::RunFinished {
        command: RunCommand::Process,
        run_id: "20261124101010-0123456789abcdef".into(),
    })));
    assert_eq!(
        exit_of(&events),
        ExitOutcome {
            code: Some(0),
            signal: None
        }
    );
}

// Requirement: argv items with spaces arrive intact; cwd, extra env and the
// Pi agent directory variable reach the child.
#[test]
fn argv_cwd_and_env_reach_child() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work space");
    std::fs::create_dir(&work).unwrap();
    let agent = dir.path().join("agent dir");
    let script = write_script(
        dir.path(),
        "echo.sh",
        "for a in \"$@\"; do printf 'arg:[%s]\\n' \"$a\"; done\n\
         printf 'cwd:%s\\n' \"$(pwd -P)\"\n\
         printf 'agent:%s\\n' \"$PI_CODING_AGENT_DIR\"\n\
         printf 'extra:%s\\n' \"$DEEPSEC_TUI_TEST_VAR\"\n",
    );
    let plan = sh_plan(
        &script,
        &["process", "--filter", "src/a b", "", "it's", "--x=1  2"],
        &work,
        RunMode::Monitored,
    )
    .with_agent_dir(&agent)
    .with_env("DEEPSEC_TUI_TEST_VAR", "v 1");
    let events = collect(&monitored(&plan));
    let cwd = std::fs::canonicalize(&work).unwrap();
    assert_eq!(
        texts(&events),
        vec![
            "arg:[process]".to_string(),
            "arg:[--filter]".to_string(),
            "arg:[src/a b]".to_string(),
            "arg:[]".to_string(),
            "arg:[it's]".to_string(),
            "arg:[--x=1  2]".to_string(),
            format!("cwd:{}", cwd.display()),
            format!("agent:{}", agent.display()),
            "extra:v 1".to_string(),
        ]
    );
    assert_eq!(PI_AGENT_DIR_ENV, "PI_CODING_AGENT_DIR");
}

// Requirement: the default program "deepsec" is looked up in PATH, so a fake
// deepsec placed first in PATH is the one that runs.
#[test]
fn default_program_is_found_in_path() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    write_script(&bin, "deepsec", "echo \"fake deepsec $1\"\n");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let plan =
        RunPlan::new(vec!["--help".into()], dir.path(), RunMode::Monitored).with_env("PATH", path);
    let handle = match plan.start() {
        Ok(Started::Running(h)) => h,
        other => panic!("spawn failed: {other:?}"),
    };
    let events = collect(&handle);
    assert_eq!(texts(&events), vec!["fake deepsec --help"]);
}

// Requirement: interrupt() sends SIGINT to the group like Ctrl-C; a child
// that handles it as deepsec does (exit 130) reports Interrupted.
#[test]
fn interrupt_ends_trapping_child_with_130() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "trap.sh",
        "trap 'echo got-INT; exit 130' INT\necho ready\nwhile :; do sleep 0.05; done\n",
    );
    let handle = monitored(&sh_plan(&script, &[], dir.path(), RunMode::Monitored));
    wait_for_line(&handle, "ready");
    handle.interrupt().unwrap();
    let events = collect(&handle);
    assert!(
        texts(&events).contains(&"got-INT".to_string()),
        "{events:?}"
    );
    let out = exit_of(&events);
    assert_eq!(out.status_code(), 130);
    assert_eq!(out.meaning(), ExitMeaning::Interrupted);
    assert!(!out.success());
    assert_eq!(handle.wait(), out);
}

// Requirement: a child without a handler dies by SIGINT; that is 130 and not success.
#[test]
fn interrupt_kills_untrapped_child_by_signal() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "plain.sh",
        "echo ready\nwhile :; do sleep 0.05; done\n",
    );
    let handle = monitored(&sh_plan(&script, &[], dir.path(), RunMode::Monitored));
    wait_for_line(&handle, "ready");
    handle.interrupt().unwrap();
    let out = exit_of(&collect(&handle));
    assert_eq!(
        out,
        ExitOutcome {
            code: None,
            signal: Some(libc::SIGINT)
        }
    );
    assert_eq!(out.status_code(), 130);
    assert!(!out.success());
}

// Requirement (F7): a child that kills itself with SIGTERM is not success,
// in both modes.
#[test]
fn self_sigterm_is_143_not_success() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "term.sh", "kill -TERM $$\nsleep 5\n");
    let out = exit_of(&collect(&monitored(&sh_plan(
        &script,
        &[],
        dir.path(),
        RunMode::Monitored,
    ))));
    assert_eq!(out.signal, Some(libc::SIGTERM));
    assert_eq!(out.status_code(), 143);
    assert_eq!(out.meaning(), ExitMeaning::Terminated);
    assert!(!out.success());

    let out = handoff(&sh_plan(&script, &[], dir.path(), RunMode::Handoff));
    assert_eq!(out.status_code(), 143);
    assert!(!out.success());
}

// Requirement: handoff returns the child's exit code (3 = limit reached
// for init and setup).
#[test]
fn handoff_returns_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "three.sh", "exit 3\n");
    let out = handoff(&sh_plan(&script, &[], dir.path(), RunMode::Handoff));
    assert_eq!(
        out,
        ExitOutcome {
            code: Some(3),
            signal: None
        }
    );
    assert_eq!(out.setup_meaning(), ExitMeaning::LimitReached);
}

// Requirement: during handoff a terminal Ctrl-C (SIGINT to the parent too)
// does not kill the parent; without the guard this test process would die.
#[test]
fn handoff_parent_survives_sigint() {
    let dir = tempfile::tempdir().unwrap();
    // $PPID is this test process. The pause lets the signal be delivered
    // before the handler is restored.
    let script = write_script(
        dir.path(),
        "ctrlc.sh",
        "kill -INT $PPID\nsleep 0.3\nexit 0\n",
    );
    let out = handoff(&sh_plan(&script, &[], dir.path(), RunMode::Handoff));
    assert_eq!(out.code, Some(0));
}

// Requirement: the receiver disconnects after Exit, and no zombie is left.
#[test]
fn receiver_ends_after_exit_and_child_is_reaped() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "quick.sh", "echo hi\nexit 1\n");
    let handle = monitored(&sh_plan(&script, &[], dir.path(), RunMode::Monitored));
    let pid = handle.pid();
    let events = collect(&handle);
    assert_eq!(exit_of(&events).meaning(), ExitMeaning::FindingsOrFailure);
    assert!(matches!(
        handle.events.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
    assert_eq!(handle.wait().code, Some(1));
    assert!(!pid_alive(pid), "pid {pid} still exists (zombie)");
    // Signalling after exit is a no-op, not an error.
    handle.interrupt().unwrap();
}

// Requirement: fast, large output arrives complete and in order.
#[test]
fn large_fast_output_arrives_complete() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "flood.sh",
        "i=0\nwhile [ $i -lt 50000 ]; do echo \"line $i\"; i=$((i+1)); done\n",
    );
    let events = collect(&monitored(&sh_plan(
        &script,
        &[],
        dir.path(),
        RunMode::Monitored,
    )));
    let lines = texts(&events);
    assert_eq!(lines.len(), 50000);
    for (i, l) in lines.iter().enumerate() {
        assert_eq!(l, &format!("line {i}"));
    }
    assert_eq!(exit_of(&events).code, Some(0));
}

// Requirement: a line longer than MAX_LINE_BYTES is delivered in chunks.
#[test]
fn overlong_line_is_chunked() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "long.sh",
        &format!(
            "awk 'BEGIN {{ for (i = 0; i < {}; i++) printf \"a\"; print \"\" }}'\n",
            MAX_LINE_BYTES + 10
        ),
    );
    let events = collect(&monitored(&sh_plan(
        &script,
        &[],
        dir.path(),
        RunMode::Monitored,
    )));
    let lens: Vec<usize> = texts(&events).iter().map(String::len).collect();
    assert_eq!(lens, vec![MAX_LINE_BYTES, 10]);
}

// Requirement: terminate() reaches the whole group, including grandchildren.
#[test]
fn terminate_reaches_grandchildren() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "tree.sh", "sleep 30 &\necho \"gc:$!\"\nwait\n");
    let handle = monitored(&sh_plan(&script, &[], dir.path(), RunMode::Monitored));
    let gc: u32 = loop {
        match handle.events.recv_timeout(TIMEOUT).expect("gc line") {
            RunEvent::Line(l) if l.text.starts_with("gc:") => break l.text[3..].parse().unwrap(),
            _ => {}
        }
    };
    handle.terminate().unwrap();
    let out = exit_of(&collect(&handle));
    assert!(!out.success());
    let deadline = Instant::now() + Duration::from_secs(5);
    while pid_alive(gc) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!pid_alive(gc), "grandchild {gc} survived terminate()");
}

/// Whether the process runs (exists and is not a zombie).
fn running(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => !s[s.rfind(')').unwrap() + 1..]
            .trim_start()
            .starts_with(['Z', 'X']),
        Err(_) => false,
    }
}

/// The pid a script wrote into `name` in `dir`.
fn pid_file(dir: &Path, name: &str) -> u32 {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(p) = std::fs::read_to_string(dir.join(name))
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return p;
        }
        assert!(Instant::now() < deadline, "no {name} file");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// Astra post-run review F16: the stop ends the whole process group, not
// only its leader. Here the leader exits on SIGINT at once while a member
// of its group ignores SIGINT: the stop must still send SIGKILL to the
// group (the old wait ended with the leader and sent none), confirm that
// no member runs, and keep the leader unreaped until then, so the group
// id it signals cannot have been reused.
#[cfg(target_os = "linux")]
#[test]
fn the_stop_ends_a_member_that_outlives_its_leader() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "group.sh",
        "sh -c 'trap \"\" INT; echo $$ > member; exec sleep 30' &\ntrap 'exit 0' INT\nwhile :; do sleep 0.1; done\n",
    );
    let handle = monitored(&sh_plan(&script, &[], dir.path(), RunMode::Monitored));
    let member = pid_file(dir.path(), "member");
    let c = handle.control();
    let start = Instant::now();
    let (killed, left) = end_groups(
        std::slice::from_ref(&c),
        Duration::from_secs(2),
        false,
        &|| false,
    );
    assert!(killed, "no SIGKILL for the member that ignored SIGINT");
    assert!(
        start.elapsed() >= Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    assert!(!running(member), "member {member} survived the stop");
    assert_eq!(left.len(), 1);
    assert!(
        left[0].running.is_empty() && !left[0].unchecked,
        "{:?}",
        left[0]
    );
    assert_eq!(left[0].words(), None);
    assert!(c.ended());
}

// Astra post-run review F16: the exited leader is kept unreaped while a
// member of its group runs (its pid, the group id, cannot be reused while
// the group is signalled) and reaped once the group is empty.
#[cfg(target_os = "linux")]
#[test]
fn the_leader_stays_unreaped_while_its_group_runs() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "bg.sh",
        "sleep 30 &\necho $! > member\nexit 0\n",
    );
    let handle = monitored(&sh_plan(&script, &[], dir.path(), RunMode::Monitored));
    let member = pid_file(dir.path(), "member");
    let pid = handle.pid();
    assert_eq!(handle.wait().code, Some(0));
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        pid_alive(pid),
        "the leader {pid} was reaped while its group runs"
    );
    assert!(!handle.control().ended());
    handle.kill().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while pid_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!running(member));
    assert!(
        !pid_alive(pid),
        "the leader {pid} was not reaped after its group ended"
    );
}

// Astra post-run review F16: a process that left the group (setsid) cannot
// be reached by a group signal; the stop names it instead of claiming the
// run ended.
#[cfg(target_os = "linux")]
#[test]
fn the_stop_names_a_process_that_left_the_group() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "away.sh",
        "setsid sh -c 'echo $$ > away; exec sleep 30' &\ntrap 'exit 0' INT\nwhile :; do sleep 0.1; done\n",
    );
    let handle = monitored(&sh_plan(&script, &[], dir.path(), RunMode::Monitored));
    let away = pid_file(dir.path(), "away");
    let (_, left) = end_groups(&[handle.control()], Duration::from_secs(2), false, &|| {
        false
    });
    let words = left[0].words().unwrap_or_default();
    // SAFETY: kill only sends a signal, to the test's own grandchild.
    unsafe {
        libc::kill(away as libc::pid_t, libc::SIGKILL);
    }
    assert_eq!(left[0].outside, vec![away], "{:?}", left[0]);
    assert!(words.contains("left its process group"), "{words}");
    assert!(words.contains(&away.to_string()), "{words}");
}

// Requirement: Exit arrives (and the receiver ends) even when a grandchild
// keeps the output pipe open after the child exits.
#[test]
fn exit_arrives_when_grandchild_holds_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "orphan.sh",
        "sleep 10 &\necho \"gc:$!\"\nexit 0\n",
    );
    let started = Instant::now();
    let handle = monitored(&sh_plan(&script, &[], dir.path(), RunMode::Monitored));
    let events = collect(&handle);
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(exit_of(&events).code, Some(0));
    if let Some(gc) = texts(&events)
        .iter()
        .find_map(|t| t.strip_prefix("gc:").and_then(|p| p.parse::<i32>().ok()))
    {
        // SAFETY: cleanup of the sleep started above.
        unsafe { libc::kill(gc, libc::SIGKILL) };
    }
}

// Requirement: output written after the child exited (by a grandchild, within
// the drain window) arrives before Exit.
#[test]
fn late_output_arrives_before_exit() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "late.sh", "(sleep 0.3; echo late) &\nexit 0\n");
    let events = collect(&monitored(&sh_plan(
        &script,
        &[],
        dir.path(),
        RunMode::Monitored,
    )));
    assert_eq!(texts(&events), vec!["late"]);
    assert_eq!(exit_of(&events).code, Some(0));
}

// Requirement: a start failure names the program and the directory.
#[test]
fn start_error_names_program_and_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let plan =
        RunPlan::new(vec![], dir.path(), RunMode::Monitored).with_program("/nonexistent/deepsec");
    let err = plan.start().unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("/nonexistent/deepsec"), "{msg}");
    assert!(msg.contains(&dir.path().display().to_string()), "{msg}");
}
