//! Pseudo-terminal tests of the real binary: the terminal is restored after
//! SIGTERM and after a panic, a SIGTERM during a hand-over reaches the child
//! (and kills one that ignores it), nothing but the child writes to stdout,
//! a monitored child's stdout reaches a redirected stdout exactly, and an
//! app killed with SIGKILL takes its monitored child along. Linux only
//! (openpty, /proc for the liveness checks, the parent-death signal).
//! The panic is triggered by DEEPSEC_TUI_TEST_PANIC=1, which only debug
//! builds read (src/tui.rs).
#![cfg(target_os = "linux")]

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "../src/testprog.rs"]
mod testprog;

const BIN: &str = env!("CARGO_BIN_EXE_deepsec-tui");

struct Pty {
    master: Option<File>,
    slave: Option<OwnedFd>,
    out: Arc<Mutex<Vec<u8>>>,
    stop: Arc<AtomicBool>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl Pty {
    fn master(&self) -> File {
        self.master.as_ref().unwrap().try_clone().unwrap()
    }

    fn slave_fd(&self) -> i32 {
        self.slave.as_ref().unwrap().as_raw_fd()
    }

    /// The terminal goes away, as with tmux kill-session: every copy of
    /// the master side is closed (the reader thread's too), and so is the
    /// test's own copy of the slave side; only the app holds the slave.
    fn hang_up(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(r) = self.reader.take() {
            r.join().unwrap();
        }
        self.master = None;
        self.slave = None;
    }
}

/// Held while a pty is opened and while a process is spawned: the fds that
/// openpty returns are inheritable until they are marked close-on-exec, and
/// a copy of a master side in another test's app would keep that terminal
/// alive after its test closed it.
static FORK_LOCK: Mutex<()> = Mutex::new(());

fn open_pty() -> Pty {
    let guard = FORK_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (mut m, mut s) = (0, 0);
    let ws = libc::winsize {
        ws_row: 30,
        ws_col: 100,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: openpty writes two fds; the pointers are valid.
    let rc = unsafe {
        libc::openpty(
            &mut m,
            &mut s,
            std::ptr::null_mut(),
            std::ptr::null(),
            &ws as *const _ as *mut _,
        )
    };
    assert_eq!(rc, 0, "openpty");
    for fd in [m, s] {
        // SAFETY: fcntl on an fd that was just opened.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    drop(guard);
    // SAFETY: both fds were just opened and are owned here.
    let master = unsafe { File::from_raw_fd(m) };
    let slave = unsafe { OwnedFd::from_raw_fd(s) };
    let out = Arc::new(Mutex::new(Vec::new()));
    let mut reader = master.try_clone().unwrap();
    let mut answer = master.try_clone().unwrap();
    let sink = Arc::clone(&out);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_r = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while !stop_r.load(Ordering::SeqCst) {
            // Poll with a timeout so hang_up can end this thread.
            let mut pfd = libc::pollfd {
                fd: reader.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd.
            if unsafe { libc::poll(&mut pfd, 1, 50) } <= 0 {
                continue;
            }
            let Ok(n) = reader.read(&mut buf) else { break };
            if n == 0 {
                break;
            }
            // Answer a cursor position query (ESC [ 6 n) as a terminal would.
            if buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
                let _ = answer.write_all(b"\x1b[1;1R");
            }
            sink.lock().unwrap().extend_from_slice(&buf[..n]);
        }
    });
    Pty {
        master: Some(master),
        slave: Some(slave),
        out,
        stop,
        reader: Some(handle),
    }
}

struct Fx {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

fn fixture(fake: &str) -> Fx {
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
        r#"{"projectId":"web-store","rootPath":"/x"}"#,
    )
    .unwrap();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    testprog::write_program(&bin.join("deepsec"), fake);
    Fx { _tmp: tmp, root }
}

/// The app under test; killed with SIGKILL when a test fails before it
/// ended, so a failing test never leaves it behind.
struct AppProc(Child);

impl Drop for AppProc {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// Start the app on the pty. With session, it leads a new session whose
/// controlling terminal is the pty (as in a terminal window); without, it
/// only has the pty as stdin and stderr.
fn spawn_with(fx: &Fx, pty: &Pty, stdout: Stdio, env: &[(&str, &str)], session: bool) -> AppProc {
    let fd = pty.slave_fd();
    let dup = || {
        // SAFETY: a close-on-exec dup of an open fd; the new fd is owned by
        // the Stdio (the child gets it as 0 or 2 without the flag).
        Stdio::from(unsafe { OwnedFd::from_raw_fd(libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3)) })
    };
    let path = format!(
        "{}:{}",
        fx.root.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut cmd = Command::new(BIN);
    cmd.arg("--agent-dir")
        .arg(fx.root.join("agent"))
        .current_dir(fx.root.join("repo"))
        .env("PATH", path)
        .env("HOME", &fx.root)
        .env("XDG_CONFIG_HOME", fx.root.join("config"))
        .env("TERM", "xterm-256color")
        .env("LANG", "C.UTF-8")
        .env("DEEPSEC_LOG", fx.root.join("log"))
        .stdin(dup())
        .stdout(stdout)
        .stderr(dup());
    for (k, v) in env {
        cmd.env(k, v);
    }
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if session && libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let _guard = FORK_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    AppProc(cmd.spawn().unwrap())
}

fn spawn(fx: &Fx, pty: &Pty, stdout: Stdio, env: &[(&str, &str)]) -> AppProc {
    spawn_with(fx, pty, stdout, env, true)
}

fn output(pty: &Pty) -> String {
    String::from_utf8_lossy(&pty.out.lock().unwrap()).into_owned()
}

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn wait_exit_within(app: &mut AppProc, limit: Duration) -> std::process::ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(s) = app.0.try_wait().unwrap() {
            return s;
        }
        assert!(start.elapsed() < limit, "app did not exit within {limit:?}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn wait_exit(app: &mut AppProc) -> std::process::ExitStatus {
    wait_exit_within(app, Duration::from_secs(20))
}

/// The terminal is back: canonical mode and echo on, the alternate screen
/// left, the cursor shown.
fn assert_restored(pty: &Pty) {
    // SAFETY: tcgetattr fills the struct for an open terminal fd.
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::tcgetattr(pty.slave_fd(), &mut t) }, 0);
    assert!(t.c_lflag & libc::ICANON != 0, "ICANON off after exit");
    assert!(t.c_lflag & libc::ECHO != 0, "ECHO off after exit");
    std::thread::sleep(Duration::from_millis(100));
    let out = output(pty);
    let enter = out
        .rfind("\u{1b}[?1049h")
        .expect("entered the alternate screen");
    let leave = out
        .rfind("\u{1b}[?1049l")
        .expect("left the alternate screen");
    assert!(leave > enter, "left before the last enter");
    assert!(
        out[leave..].contains("\u{1b}[?25h"),
        "cursor not shown again"
    );
}

fn drawn(pty: &Pty) -> bool {
    output(pty).contains("Commands")
}

/// Whether a process still runs (a zombie counts as ended).
fn alive(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .is_some_and(|state| state != "Z" && state != "X"),
        Err(_) => false,
    }
}

const IDLE: &str = "#!/bin/sh\nexit 0\n";

/// A fake deepsec that writes its pid to the log, prints a line, then
/// runs for 30 s unless a signal ends it.
const SLOW: &str = "#!/bin/sh\necho $$ > \"$DEEPSEC_LOG\"\ntrap 'echo TERM >> \"$DEEPSEC_LOG\"; exit 143' TERM\ntrap 'echo HUP >> \"$DEEPSEC_LOG\"; exit 129' HUP\necho CHILD-STARTED\ni=0\nwhile [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done\nexit 0\n";

/// Keys as a person types them. Enter waits until the view the key before
/// it opened has been there longer than the pause after a new view (600
/// ms, DESIGN.md §5 "Enter after a new view"); every other key 250 ms.
fn send(pty: &Pty, keys: &[&str]) {
    let mut m = pty.master();
    for k in keys {
        if *k == "\r" {
            std::thread::sleep(Duration::from_millis(700));
        }
        m.write_all(k.as_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Home -> scan (row above process) -> Settings -> Review -> Run (free:
/// focus starts on Run). scan runs in the live run view.
fn launch_scan(pty: &Pty) {
    send(pty, &["\u{1b}[A", "\r", "r", "\r"]);
}

/// Home -> setup (three rows above process) -> Model -> Thinking ->
/// Settings -> Review -> the hand-over button (paid: focus starts on
/// Back). setup hands the terminal to deepsec.
fn launch_setup(pty: &Pty) {
    let up = "\u{1b}[A";
    send(pty, &[up, up, up, "\r", "\r", "\r", "r", "\t", "\r"]);
}

fn child_pid(fx: &Fx) -> i32 {
    let log = fx.root.join("log");
    wait_for("child start", || {
        std::fs::read_to_string(&log).is_ok_and(|t| t.ends_with('\n'))
    });
    let text = std::fs::read_to_string(&log).unwrap();
    text.lines().next().unwrap().trim().parse().unwrap()
}

// SIGTERM to the app restores the terminal and exits 128 + 15.
#[test]
fn sigterm_restores_the_terminal() {
    let fx = fixture(IDLE);
    let pty = open_pty();
    let mut app = spawn(&fx, &pty, Stdio::null(), &[]);
    wait_for("first draw", || drawn(&pty));
    // SAFETY: signal to our own child.
    unsafe { libc::kill(app.0.id() as i32, libc::SIGTERM) };
    let status = wait_exit(&mut app);
    assert_eq!(status.code(), Some(143), "{status:?}");
    assert_restored(&pty);
}

// A panic restores the terminal (panic hook and the guard's drop).
#[test]
fn panic_restores_the_terminal() {
    let fx = fixture(IDLE);
    let pty = open_pty();
    let mut app = spawn(&fx, &pty, Stdio::null(), &[("DEEPSEC_TUI_TEST_PANIC", "1")]);
    let status = wait_exit(&mut app);
    assert_eq!(status.code(), Some(101), "{status:?}");
    assert_restored(&pty);
    assert!(output(&pty).contains("test panic"));
}

// The interface is drawn on stderr; stdout holds only what the
// hand-over child printed.
#[test]
fn only_the_child_writes_to_stdout() {
    let fx = fixture("#!/bin/sh\necho CHILD-OUT\nexit 0\n");
    let pty = open_pty();
    let mut app = spawn(&fx, &pty, Stdio::piped(), &[]);
    let mut stdout = app.0.stdout.take().unwrap();
    let got = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&got);
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = stdout.read_to_end(&mut v);
        *sink.lock().unwrap() = v;
    });
    wait_for("first draw", || drawn(&pty));
    launch_setup(&pty);
    // The child ran when its line reached the pipe; then the app is back
    // on Home (the alternate screen entered a second time).
    wait_for("hand-over", || {
        output(&pty).matches("\u{1b}[?1049h").count() >= 2
    });
    std::thread::sleep(Duration::from_millis(300));
    send(&pty, &["q"]);
    let status = wait_exit(&mut app);
    let o = output(&pty);
    let tail = &o[o.rfind("\u{1b}[?1049h").unwrap_or(0)..];
    assert_eq!(status.code(), Some(1), "{status:?} {tail:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(String::from_utf8_lossy(&got.lock().unwrap()), "CHILD-OUT\n");
    assert_restored(&pty);
}

/// A fake deepsec for a monitored run: JSON on stdout (the last line
/// without a newline), noise on stderr in between.
const JSON_OUT: &str = "#!/bin/sh\necho noise-1 >&2\nprintf '{\"findings\": [\\n'\necho noise-2 >&2\nprintf '  {\"id\": \"F-1\"}\\n]}'\necho noise-3 >&2\nexit 0\n";

// Stdout belongs to deepsec. With the app's stdout redirected
// to a file, a monitored run's stdout reaches the file byte for byte and
// stderr does not; both still show in the log.
#[test]
fn monitored_child_stdout_reaches_a_redirected_stdout_exactly() {
    let fx = fixture(JSON_OUT);
    let pty = open_pty();
    let out_path = fx.root.join("out.json");
    let out = File::create(&out_path).unwrap();
    let mut app = spawn(&fx, &pty, Stdio::from(out), &[]);
    wait_for("first draw", || drawn(&pty));
    launch_scan(&pty);
    // The ended run view offers 'back' (the running one does not); its
    // hint is drawn after the last log line.
    wait_for("run end", || {
        let o = output(&pty);
        o.rfind("noise-3").is_some_and(|i| o[i..].contains("back"))
    });
    let o = output(&pty);
    assert!(o.contains("noise-2"), "stderr not in the log");
    assert!(o.contains("F-1"), "stdout not in the log");
    send(&pty, &["q"]);
    let status = wait_exit(&mut app);
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert_eq!(
        std::fs::read_to_string(&out_path).unwrap(),
        "{\"findings\": [\n  {\"id\": \"F-1\"}\n]}"
    );
    assert_restored(&pty);
}

// With the app's stdout on a full disk (/dev/full) the copy of
// a monitored run's stdout fails: the run view says so and the app exits
// non-zero (74) although deepsec exited 0.
#[test]
fn failed_stdout_copy_makes_the_app_exit_non_zero() {
    let fx = fixture(JSON_OUT);
    let pty = open_pty();
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let mut app = spawn(&fx, &pty, Stdio::from(full), &[]);
    wait_for("first draw", || drawn(&pty));
    launch_scan(&pty);
    wait_for("run end", || {
        let o = output(&pty);
        o.rfind("noise-3").is_some_and(|i| o[i..].contains("back"))
    });
    assert!(output(&pty).contains("incomplete"), "end state silent");
    send(&pty, &["q"]);
    let status = wait_exit(&mut app);
    assert_eq!(status.code(), Some(74), "{status:?}");
    assert_restored(&pty);
}

// A SIGTERM to the app while a hand-over child has the terminal
// reaches the child; the app then exits 143 (validation 10).
#[test]
fn sigterm_during_handover_reaches_the_child() {
    let fx = fixture(SLOW);
    let pty = open_pty();
    let mut app = spawn(&fx, &pty, Stdio::null(), &[]);
    wait_for("first draw", || drawn(&pty));
    launch_setup(&pty);
    let pid = child_pid(&fx);
    // SAFETY: signal to our own child.
    unsafe { libc::kill(app.0.id() as i32, libc::SIGTERM) };
    let status = wait_exit(&mut app);
    assert_eq!(status.code(), Some(143), "{status:?}");
    let text = std::fs::read_to_string(fx.root.join("log")).unwrap();
    assert!(text.contains("TERM"), "{text}");
    assert!(!alive(pid), "hand-over child {pid} left behind");
}

/// Ends a process the test started (also when the test fails first).
struct KillOnDrop(i32);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if alive(self.0) {
            // SAFETY: SIGKILL to a process this test started.
            unsafe { libc::kill(self.0, libc::SIGKILL) };
        }
    }
}

fn log_text(fx: &Fx) -> String {
    std::fs::read_to_string(fx.root.join("log")).unwrap_or_default()
}

/// The process group and the terminal's foreground group of pid, from
/// /proc/<pid>/stat (fields 5 and 8).
fn groups(pid: i32) -> (i32, i32) {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let rest: Vec<&str> = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .collect();
    (rest[2].parse().unwrap(), rest[5].parse().unwrap())
}

/// A fake deepsec that logs its pid, its process group and the terminal's
/// foreground group, ends with 130 on SIGINT and otherwise runs for 30 s.
const FOREGROUND: &str = "#!/bin/sh\necho $$ > \"$DEEPSEC_LOG\"\ntrap 'echo INT >> \"$DEEPSEC_LOG\"; exit 130' INT\nread -r _ _ _ _ pg _ _ tp _ < /proc/$$/stat\necho \"pg $pg $tp\" >> \"$DEEPSEC_LOG\"\ni=0\nwhile [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done\nexit 0\n";

// A hand-over child leads its own process group, which is the
// terminal's foreground group while it runs; a Ctrl-C typed at the
// keyboard reaches the child and not the app; afterwards the app takes the
// terminal back, draws again and still restores it at exit.
#[test]
fn handover_child_owns_the_foreground_and_gets_ctrl_c() {
    let fx = fixture(FOREGROUND);
    let pty = open_pty();
    let mut app = spawn(&fx, &pty, Stdio::null(), &[]);
    let app_pid = app.0.id() as i32;
    wait_for("first draw", || drawn(&pty));
    launch_setup(&pty);
    let pid = child_pid(&fx);
    let _child = KillOnDrop(pid);
    wait_for("groups logged", || log_text(&fx).contains("pg "));
    let line = log_text(&fx)
        .lines()
        .find_map(|l| l.strip_prefix("pg ").map(str::to_string))
        .unwrap();
    let (pg, tp) = line.split_once(' ').unwrap();
    assert_eq!(
        pg.parse::<i32>().unwrap(),
        pid,
        "child does not lead a group"
    );
    assert_eq!(
        tp.parse::<i32>().unwrap(),
        pid,
        "child group not in the foreground"
    );
    send(&pty, &["\u{3}"]);
    wait_for("child got SIGINT", || log_text(&fx).contains("INT"));
    wait_for("child end", || !alive(pid));
    wait_for("terminal back with the app", || {
        groups(app_pid).1 == app_pid
    });
    wait_for("drawn again", || {
        output(&pty).matches("\u{1b}[?1049h").count() >= 2
    });
    assert!(alive(app_pid), "the app got the Ctrl-C");
    // SAFETY: signal to our own child.
    unsafe { libc::kill(app_pid, libc::SIGTERM) };
    let status = wait_exit(&mut app);
    assert_eq!(status.code(), Some(143), "{status:?}");
    assert_restored(&pty);
}

/// A fake deepsec whose own child ignores SIGTERM and SIGHUP; the fake
/// itself ends on SIGTERM.
const TREE: &str = "#!/bin/sh\necho $$ > \"$DEEPSEC_LOG\"\nsh -c \"trap '' TERM HUP; while :; do sleep 0.1; done\" &\necho \"gc $!\" >> \"$DEEPSEC_LOG\"\ntrap 'exit 143' TERM\ni=0\nwhile [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done\nexit 0\n";

// A SIGTERM to the app during a hand-over ends
// the child's whole process tree, also a grandchild that ignores SIGTERM
// (SIGKILL to the group after the grace).
#[test]
fn sigterm_during_handover_ends_the_whole_tree() {
    let fx = fixture(TREE);
    let pty = open_pty();
    let mut app = spawn(&fx, &pty, Stdio::null(), &[]);
    wait_for("first draw", || drawn(&pty));
    launch_setup(&pty);
    let pid = child_pid(&fx);
    let _child = KillOnDrop(pid);
    wait_for("grandchild logged", || log_text(&fx).contains("gc "));
    let gc: i32 = log_text(&fx)
        .lines()
        .find_map(|l| l.strip_prefix("gc ").map(|p| p.trim().parse().unwrap()))
        .unwrap();
    let _gc = KillOnDrop(gc);
    // SAFETY: signal to our own child.
    unsafe { libc::kill(app.0.id() as i32, libc::SIGTERM) };
    let status = wait_exit_within(&mut app, Duration::from_secs(10));
    assert_eq!(status.code(), Some(143), "{status:?}");
    assert!(!alive(pid), "hand-over child {pid} left behind");
    wait_for("grandchild end", || !alive(gc));
    assert_restored(&pty);
}

/// A fake deepsec that stops itself once (as Ctrl-Z would) and logs when
/// it runs again.
const SELF_STOP: &str = "#!/bin/sh\necho $$ > \"$DEEPSEC_LOG\"\nkill -TSTP $$\necho RESUMED >> \"$DEEPSEC_LOG\"\nexit 0\n";

// A hand-over child in its own foreground group that is
// stopped (Ctrl-Z) does not leave the app waiting for good: the app stops
// its own job (here an orphaned group, which ignores that), then gives the
// terminal back to the child and continues it.
#[test]
fn stopped_handover_child_is_continued() {
    let fx = fixture(SELF_STOP);
    let pty = open_pty();
    let mut app = spawn(&fx, &pty, Stdio::null(), &[]);
    let app_pid = app.0.id() as i32;
    wait_for("first draw", || drawn(&pty));
    launch_setup(&pty);
    let pid = child_pid(&fx);
    let _child = KillOnDrop(pid);
    wait_for("child resumed", || log_text(&fx).contains("RESUMED"));
    wait_for("child end", || !alive(pid));
    wait_for("terminal back with the app", || {
        groups(app_pid).1 == app_pid
    });
    // SAFETY: signal to our own child.
    unsafe { libc::kill(app_pid, libc::SIGTERM) };
    let status = wait_exit(&mut app);
    assert_eq!(status.code(), Some(143), "{status:?}");
    assert_restored(&pty);
}

/// A fake deepsec that ignores SIGTERM and SIGHUP and runs for 30 s.
const STUBBORN: &str = "#!/bin/sh\ntrap '' TERM HUP\necho $$ > \"$DEEPSEC_LOG\"\ni=0\nwhile [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done\nexit 0\n";

// A hand-over child that ignores the SIGTERM
// passed on to it is killed after a bounded wait and reaped; the app then
// restores the terminal and exits 143. Without /proc (works on macOS).
#[test]
fn sigterm_during_handover_kills_a_child_that_ignores_it() {
    let fx = fixture(STUBBORN);
    let pty = open_pty();
    let mut app = spawn(&fx, &pty, Stdio::null(), &[]);
    wait_for("first draw", || drawn(&pty));
    launch_setup(&pty);
    let pid = child_pid(&fx);
    // SAFETY: signal to our own child.
    unsafe { libc::kill(app.0.id() as i32, libc::SIGTERM) };
    let status = wait_exit_within(&mut app, Duration::from_secs(10));
    assert_eq!(status.code(), Some(143), "{status:?}");
    // Reaped by the app before it exited: gone, not even a zombie (an
    // unreaped child of an exited parent would be re-parented and linger).
    assert!(!alive(pid), "hand-over child {pid} left behind");
    assert_restored(&pty);
}

// A SIGTERM to the app while a monitored run is going ends the run's child
// too (DESIGN.md §8.7: quitting never leaves a child behind).
#[test]
fn sigterm_during_a_monitored_run_ends_the_child() {
    let fx = fixture(SLOW);
    let pty = open_pty();
    let mut app = spawn(&fx, &pty, Stdio::null(), &[]);
    wait_for("first draw", || drawn(&pty));
    launch_scan(&pty);
    let pid = child_pid(&fx);
    // SAFETY: signal to our own child.
    unsafe { libc::kill(app.0.id() as i32, libc::SIGTERM) };
    let status = wait_exit(&mut app);
    assert_eq!(status.code(), Some(143), "{status:?}");
    wait_for("child end", || !alive(pid));
    assert_restored(&pty);
}

/// A fake deepsec that behaves as deepsec 2.3.16 with the Pi agent: it
/// notes SIGINT, SIGTERM and SIGHUP and goes on (its shutdown handler marks
/// the run record and does not exit while signal-exit also listens, cli.mjs
/// 48140-48152), so only SIGKILL ends it before its 30 s are up.
const GOES_ON: &str = "#!/bin/sh\necho $$ > \"$DEEPSEC_LOG\"\ntrap 'echo INT >> \"$DEEPSEC_LOG\"' INT\ntrap 'echo TERM >> \"$DEEPSEC_LOG\"' TERM\ntrap 'echo HUP >> \"$DEEPSEC_LOG\"' HUP\necho CHILD-STARTED\ni=0\nwhile [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done\nexit 0\n";

// An app killed with SIGKILL (no handler, no destructor) does not leave its
// monitored child running, also when the child, as deepsec with the Pi
// agent, answers SIGTERM by marking its record and going on: the parent-death
// signal of a monitored child is SIGKILL (Linux; owner's
// decision 2026-11-25). This test used to expect TERM from a fake that exits
// on it; that premise was wrong for the real deepsec.
#[test]
fn sigkill_of_the_app_ends_the_monitored_child() {
    let fx = fixture(GOES_ON);
    let pty = open_pty();
    let mut app = spawn(&fx, &pty, Stdio::null(), &[]);
    wait_for("first draw", || drawn(&pty));
    launch_scan(&pty);
    let pid = child_pid(&fx);
    app.0.kill().unwrap();
    app.0.wait().unwrap();
    // The fake runs 30 s unless SIGKILL ends it; wait_for gives up at 20 s.
    wait_for("child end", || !alive(pid));
    let text = log_text(&fx);
    assert!(!text.contains("TERM"), "{text}");
}

/// The app gets end (SIGTERM or a hang-up) during a monitored run of a
/// deepsec that goes on after signals. It must end the child as the stop
/// does: SIGINT first (deepsec writes its mark), SIGKILL after the stop's
/// 2 s grace, never SIGTERM, and exit well before the old 5 s wait.
fn app_end_stops_the_run_like_the_stop(end: fn(&mut Pty, &AppProc), code: i32) {
    let fx = fixture(GOES_ON);
    let mut pty = open_pty();
    let mut app = spawn(&fx, &pty, Stdio::null(), &[]);
    wait_for("first draw", || drawn(&pty));
    launch_scan(&pty);
    let pid = child_pid(&fx);
    let start = Instant::now();
    end(&mut pty, &app);
    let status = wait_exit_within(&mut app, Duration::from_millis(4500));
    assert_eq!(status.code(), Some(code), "{status:?}");
    assert!(
        start.elapsed() >= Duration::from_millis(1500),
        "the child got no grace after the interrupt: {:?}",
        start.elapsed()
    );
    wait_for("child end", || !alive(pid));
    let text = log_text(&fx);
    assert!(text.contains("INT"), "{text}");
    assert!(!text.contains("TERM"), "{text}");
}

// DESIGN.md §5 "Stopping a run": a SIGTERM to the app ends a monitored
// deepsec with the stop's sequence (SIGINT, 2 s, SIGKILL).
#[test]
fn sigterm_of_the_app_stops_a_run_that_goes_on_like_the_stop() {
    app_end_stops_the_run_like_the_stop(sigterm, 143);
}

// The same when the terminal goes away (SIGHUP to the app).
#[test]
fn hang_up_of_the_app_stops_a_run_that_goes_on_like_the_stop() {
    app_end_stops_the_run_like_the_stop(hang_up, 129);
}

/// Close the terminal under a running app and require an orderly end
/// within a few seconds: exit 129 as after a SIGHUP (not a panic's 101,
/// not killed by a signal), with any monitored child ended.
fn hang_up_ends_the_app(session: bool, launch: Option<fn(&Pty)>) {
    let fx = fixture(SLOW);
    let mut pty = open_pty();
    let mut app = spawn_with(&fx, &pty, Stdio::null(), &[], session);
    wait_for("first draw", || drawn(&pty));
    let pid = launch.map(|l| {
        l(&pty);
        child_pid(&fx)
    });
    pty.hang_up();
    let status = wait_exit_within(&mut app, Duration::from_secs(8));
    assert_eq!(status.code(), Some(129), "not an orderly exit: {status:?}");
    if let Some(pid) = pid {
        wait_for("child end", || !alive(pid));
    }
}

// The runaway defect: when the terminal goes away (tmux kill-session), the
// app ends instead of spinning on end of input; as session leader it gets
// SIGHUP and exits 129.
#[test]
fn terminal_hang_up_ends_the_app() {
    hang_up_ends_the_app(true, None);
}

// The same without a controlling terminal: no SIGHUP arrives, only end of
// input on stdin.
#[test]
fn end_of_input_ends_the_app() {
    hang_up_ends_the_app(false, None);
}

// A hang-up during a monitored run ends the run's child too.
#[test]
fn terminal_hang_up_during_a_run_ends_the_child() {
    hang_up_ends_the_app(true, Some(launch_scan));
}

/// The event loop is stuck (DEEPSEC_TUI_TEST_STALL=1 parks it once a signal
/// is pending or the terminal is gone, as crossterm's endless read did), so
/// only the watchdog in src/tui.rs can end the app. It must still exit
/// 128 + signal within a few seconds and end the monitored run's child,
/// which only works when the run view registered it with tui::watch_child
/// (process::exit runs no destructors).
fn watchdog_ends_a_stuck_app(end: fn(&mut Pty, &AppProc), session: bool, code: i32) -> Pty {
    let fx = fixture(SLOW);
    let mut pty = open_pty();
    let mut app = spawn_with(
        &fx,
        &pty,
        Stdio::null(),
        &[("DEEPSEC_TUI_TEST_STALL", "1")],
        session,
    );
    wait_for("first draw", || drawn(&pty));
    launch_scan(&pty);
    let pid = child_pid(&fx);
    end(&mut pty, &app);
    let status = wait_exit_within(&mut app, Duration::from_secs(8));
    assert_eq!(status.code(), Some(code), "{status:?}");
    // The fake runs 30 s unless a signal ends it; wait_for gives up at 20 s.
    wait_for("child end", || !alive(pid));
    pty
}

fn sigterm(_: &mut Pty, app: &AppProc) {
    // SAFETY: signal to our own child.
    unsafe { libc::kill(app.0.id() as i32, libc::SIGTERM) };
}

fn hang_up(pty: &mut Pty, _: &AppProc) {
    pty.hang_up();
}

// SIGTERM while the event loop is stuck: the watchdog ends the
// monitored child, restores the terminal and exits 143.
#[test]
fn watchdog_ends_a_stuck_app_and_its_run_after_sigterm() {
    let pty = watchdog_ends_a_stuck_app(sigterm, true, 143);
    assert_restored(&pty);
}

// The terminal closes while the event loop is stuck (SIGHUP to
// the session leader): the watchdog ends the child and exits 129.
#[test]
fn watchdog_ends_a_stuck_app_and_its_run_after_a_hang_up() {
    watchdog_ends_a_stuck_app(hang_up, true, 129);
}

// The same with no controlling terminal: no SIGHUP arrives, the
// watchdog sees the input gone by itself.
#[test]
fn watchdog_ends_a_stuck_app_and_its_run_at_end_of_input() {
    watchdog_ends_a_stuck_app(hang_up, false, 129);
}
