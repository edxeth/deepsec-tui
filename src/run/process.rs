//! Starting deepsec as a child process.
//!
//! Unix only (Linux and macOS): process groups and signals come from
//! `std::os::unix` and `libc`.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::ansi::strip_ansi;
use super::event::{CopyEnd, ExitOutcome, OutputLine, RunEvent};
use super::parse::parse_line;

/// Program started when the plan does not override it.
pub const DEFAULT_PROGRAM: &str = "deepsec";

/// Environment variable through which deepsec's Pi backend finds the Pi agent
/// directory. deepsec calls Pi's `getAgentDir()` (cli.mjs 70303), which reads
/// `${APP_NAME.toUpperCase()}_CODING_AGENT_DIR` with APP_NAME "pi"
/// (@earendil-works/pi-coding-agent dist/config.js 490-511); deepsec's own
/// local-credential probe reads the same name (cli.mjs 75512).
pub const PI_AGENT_DIR_ENV: &str = "PI_CODING_AGENT_DIR";

/// Longest line delivered as one event; longer output is split into chunks of
/// this many bytes so a child cannot grow memory without a newline.
pub const MAX_LINE_BYTES: usize = 64 * 1024;

/// How long a monitored deepsec gets after the SIGINT of a stop before
/// SIGKILL (DESIGN.md §5 "Stopping a run"). The run view's stop and the
/// app's own end (SIGTERM, SIGHUP, a lost terminal, src/tui.rs) use the same
/// sequence. deepsec 2.3.16 marks the run record `error` at once on SIGINT
/// or SIGTERM (flushActiveRuns, cli.mjs 48130-48152) but does not exit while
/// another listener for the signal is installed (48146), and the one from
/// signal-exit, loaded with the Pi agent's proper-lockfile, is one: it goes
/// on with every remaining batch. The grace gives the handler time to write
/// the record and a deepsec that does exit time to do so.
pub const STOP_GRACE: Duration = Duration::from_secs(2);

/// After the child exits, how long to keep reading output still in the pipe
/// (a grandchild can hold the write end open) before the exit event is sent.
const DRAIN_AFTER_EXIT: Duration = Duration::from_secs(2);

/// How the child uses the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// The child inherits stdin, stdout and stderr (init and setup draw their
    /// own dashboard) and leads its own process group, which is the
    /// terminal's foreground group while it runs. The caller must leave raw
    /// mode and the alternate screen first.
    Handoff,
    /// The child runs in its own process group, stdin is /dev/null, and
    /// stdout and stderr go into two pipes whose lines become
    /// [`RunEvent`]s in arrival order. With [`RunPlan::stdout_copy`] the
    /// stdout bytes are also copied there unchanged.
    Monitored,
}

/// Where a monitored child's stdout is copied, byte for byte and in order,
/// besides becoming log lines (review F5: stdout belongs to deepsec).
#[derive(Debug, Clone)]
pub struct StdoutCopy(Arc<File>);

impl StdoutCopy {
    /// Copies into `file` (tests pass one end of a pipe or a file).
    pub fn new(file: File) -> Self {
        StdoutCopy(Arc::new(file))
    }

    /// Copies into this process's own stdout (a duplicate of fd 1).
    pub fn app_stdout() -> io::Result<Self> {
        use std::os::fd::AsFd;
        let fd = io::stdout().as_fd().try_clone_to_owned()?;
        Ok(StdoutCopy::new(File::from(fd)))
    }
}

/// Two copies are equal when they write to the same open file.
impl PartialEq for StdoutCopy {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for StdoutCopy {}

/// Everything needed to start one child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPlan {
    pub program: OsString,
    /// Arguments after the program, passed as-is (no shell).
    pub args: Vec<OsString>,
    /// Working directory of the child: the deepsec workspace directory.
    pub cwd: PathBuf,
    /// Variables added to (or replacing in) the inherited environment.
    pub env: Vec<(OsString, OsString)>,
    pub mode: RunMode,
    /// Monitored mode: also write the child's stdout here. Handoff mode
    /// ignores it (the child writes to the inherited stdout itself).
    pub stdout_copy: Option<StdoutCopy>,
}

/// The result of [`RunPlan::start`].
#[derive(Debug)]
pub enum Started {
    /// Handoff mode: the child already ended.
    Finished(ExitOutcome),
    /// Monitored mode: the child is running.
    Running(RunHandle),
}

impl RunPlan {
    /// A plan for `deepsec <args>` in `cwd`.
    pub fn new(args: Vec<OsString>, cwd: impl Into<PathBuf>, mode: RunMode) -> Self {
        RunPlan {
            program: OsString::from(DEFAULT_PROGRAM),
            args,
            cwd: cwd.into(),
            env: Vec::new(),
            mode,
            stdout_copy: None,
        }
    }

    /// Copies a monitored child's stdout to `copy` as well.
    pub fn with_stdout_copy(mut self, copy: StdoutCopy) -> Self {
        self.stdout_copy = Some(copy);
        self
    }

    /// Replaces the program (tests use a fake deepsec script).
    pub fn with_program(mut self, program: impl Into<OsString>) -> Self {
        self.program = program.into();
        self
    }

    /// Adds one environment variable for the child.
    pub fn with_env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Points deepsec's Pi backend at `dir` (the TUI's `--agent-dir`).
    pub fn with_agent_dir(self, dir: &Path) -> Self {
        self.with_env(PI_AGENT_DIR_ENV, dir.as_os_str())
    }

    /// Starts the child according to [`RunPlan::mode`]. Handoff blocks until
    /// the child ends; Monitored returns at once.
    pub fn start(&self) -> io::Result<Started> {
        match self.mode {
            RunMode::Handoff => self.run_handoff().map(Started::Finished),
            RunMode::Monitored => self.spawn_monitored().map(Started::Running),
        }
    }

    /// The child's command; `parent_death` is the signal it gets when this
    /// process dies (see [`end_with_parent`]).
    fn command(&self, parent_death: libc::c_int) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.args).current_dir(&self.cwd);
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        end_with_parent(&mut cmd, parent_death);
        cmd
    }

    fn start_error(&self, err: io::Error) -> io::Error {
        io::Error::new(
            err.kind(),
            format!(
                "failed to start {} in {}: {err}",
                Path::new(&self.program).display(),
                self.cwd.display()
            ),
        )
    }

    fn run_handoff(&self) -> io::Result<ExitOutcome> {
        self.run_handoff_until(|| None, Duration::ZERO)
    }

    /// Handoff mode with a way to end the child early.
    ///
    /// The child gets the inherited stdin, stdout and stderr and leads its
    /// own process group, which becomes the foreground group of the
    /// controlling terminal while it runs (review F10): a Ctrl-C or Ctrl-Z
    /// at the keyboard reaches the child's tree and not the app, and the app
    /// takes the terminal back once the child ended. Without a controlling
    /// terminal the child still leads its own group.
    ///
    /// Polls every 20 ms until the child ends, and `stop`; once `stop`
    /// names a signal, sends it (and SIGCONT) to the child's whole group,
    /// waits up to `grace` for the child to end and the group to empty,
    /// then sends SIGKILL to the group and reaps the child. The first poll
    /// comes right after the spawn, so a signal the app got before the child
    /// existed is passed on too. The child is reaped only here, so its pid
    /// (and with it the group id) cannot be reused while the child is
    /// signalled. A child stopped from the keyboard (Ctrl-Z) stops the app
    /// as well, as a shell's job; when the app is continued, so is the
    /// child, with the terminal. Ignores [`RunPlan::mode`].
    pub fn run_handoff_until(
        &self,
        stop: impl Fn() -> Option<libc::c_int>,
        grace: Duration,
    ) -> io::Result<ExitOutcome> {
        use std::os::fd::AsRawFd;
        let tty = handoff::controlling_tty();
        let tty_fd = tty.as_ref().map(AsRawFd::as_raw_fd);
        // A hand-over child owns the terminal and is seen there; it keeps
        // SIGTERM as its parent-death signal (see end_with_parent).
        let mut cmd = self.command(libc::SIGTERM);
        cmd.stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        handoff::lead_foreground_group(&mut cmd, tty_fd);
        // Without a controlling terminal (or before the switch below) a
        // terminal Ctrl-C could still reach the app's group: survive it.
        // The child starts with default dispositions (exec resets handlers).
        let _guard = TerminalSignalGuard::install();
        let child = cmd.spawn().map_err(|e| self.start_error(e))?;
        let pid = libc::pid_t::try_from(child.id()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("pid {} does not fit pid_t", child.id()),
            )
        })?;
        // From here on only handoff::Tree waits for the child; the std handle
        // holds no pipes and its drop neither waits nor kills.
        drop(child);
        let mut tree = handoff::Tree::new(pid, tty_fd, child_name(self));
        let poll = Duration::from_millis(20);
        let sig = loop {
            if let Some(out) = tree.try_reap()? {
                return Ok(out);
            }
            if let Some(sig) = stop() {
                break sig;
            }
            thread::sleep(poll);
        };
        tree.signal(sig);
        tree.signal(libc::SIGCONT);
        // The child stays unreaped until the group was signalled for the
        // last time, so its id cannot name a reused group (see Shared).
        let gone = |tree: &handoff::Tree| -> io::Result<bool> {
            Ok(tree.exited_unreaped()?
                && group::members(tree.pid() as u32).is_some_and(|m| m.is_empty()))
        };
        let deadline = Instant::now() + grace;
        let mut ended = gone(&tree)?;
        while !ended && Instant::now() < deadline {
            thread::sleep(poll);
            ended = gone(&tree)?;
        }
        // SIGKILL to what is left of the group (a member that ignored the
        // signal; where the group cannot be listed, whatever is left), then
        // reap the child.
        if !ended {
            tree.signal(libc::SIGKILL);
        }
        tree.reap()
    }

    fn spawn_monitored(&self) -> io::Result<RunHandle> {
        let (out_reader, out_writer) = io::pipe()?;
        let (err_reader, err_writer) = io::pipe()?;
        // Nobody would see a monitored child that outlives the app, and
        // deepsec goes on after SIGTERM: SIGKILL (see end_with_parent).
        let mut cmd = self.command(libc::SIGKILL);
        cmd.stdin(Stdio::null())
            .stdout(out_writer)
            .stderr(err_writer)
            .process_group(0);
        let child = cmd.spawn().map_err(|e| self.start_error(e))?;
        // The Command holds our copies of the write ends; drop it so the
        // readers see EOF when the child (and its descendants) close theirs.
        drop(cmd);
        let pid = child.id();

        let shared = Arc::new(Shared {
            pid,
            state: Mutex::new(Child::default()),
            exited: Condvar::new(),
        });
        let (internal_tx, internal_rx) = mpsc::channel::<Internal>();
        let (tx, rx) = mpsc::channel::<RunEvent>();

        // The copy to the app's stdout has its own thread, so a
        // slow or failing copy never stops the pipes from being read (review F5).
        let queue = match self.stdout_copy.clone() {
            Some(copy) => {
                let (qtx, qrx) = mpsc::sync_channel::<Vec<u8>>(COPY_QUEUE_CHUNKS);
                let copier_tx = internal_tx.clone();
                thread::Builder::new()
                    .name(format!("deepsec-{pid}-copier"))
                    .spawn(move || copy_stdout(&copy, &qrx, &copier_tx))?;
                Some(qtx)
            }
            None => None,
        };
        let copying = queue.is_some();
        let reader_tx = internal_tx.clone();
        thread::Builder::new()
            .name(format!("deepsec-{pid}-reader"))
            .spawn(move || read_pipes(out_reader, err_reader, queue, &reader_tx))?;

        let waiter_shared = Arc::clone(&shared);
        thread::Builder::new()
            .name(format!("deepsec-{pid}-waiter"))
            .spawn(move || {
                // The std handle holds no pipes (the Command's ends were
                // dropped, the readers own ours); from here on only this
                // thread and Shared wait for the child, by pid.
                drop(child);
                // The exit, without reaping: the zombie keeps the pid, and
                // with it the group id, from being reused (see Shared).
                let out = wait_unreaped(pid).unwrap_or(ExitOutcome {
                    code: None,
                    signal: None,
                });
                lock(&waiter_shared.state).exit = Some(out);
                // Most often nothing of the group is left: reaped before
                // the exit is reported, so no zombie outlives the Exit event.
                if group::members(pid).is_some_and(|m| m.is_empty()) {
                    waiter_shared.reap();
                }
                waiter_shared.exited.notify_all();
                let _ = internal_tx.send(Internal::Exited(out));
                reap_when_alone(&waiter_shared);
            })?;

        thread::Builder::new()
            .name(format!("deepsec-{pid}-events"))
            .spawn(move || forward(&internal_rx, &tx, copying))?;

        Ok(RunHandle {
            events: rx,
            control: RunControl { pid, shared },
        })
    }
}

fn child_name(plan: &RunPlan) -> String {
    Path::new(&plan.program).display().to_string()
}

/// A running monitored child.
#[derive(Debug)]
pub struct RunHandle {
    /// Events in order; disconnects after [`RunEvent::Exit`].
    pub events: Receiver<RunEvent>,
    control: RunControl,
}

impl RunHandle {
    /// A cloneable control for another thread.
    pub fn control(&self) -> RunControl {
        self.control.clone()
    }

    // pid, interrupt, terminate, kill and try_wait mirror RunControl for the
    // owner of the handle; the app uses the control, the process tests these.
    pub fn pid(&self) -> u32 {
        self.control.pid
    }

    /// SIGINT to the child's process group, as Ctrl-C would send.
    pub fn interrupt(&self) -> io::Result<()> {
        self.control.interrupt()
    }

    /// SIGTERM to the child's process group.
    pub fn terminate(&self) -> io::Result<()> {
        self.control.terminate()
    }

    /// SIGKILL to the child's process group.
    pub fn kill(&self) -> io::Result<()> {
        self.control.kill()
    }

    /// Blocks until the child has ended and been reaped.
    pub fn wait(&self) -> ExitOutcome {
        self.control.wait()
    }

    /// The outcome if the child has ended.
    pub fn try_wait(&self) -> Option<ExitOutcome> {
        self.control.try_wait()
    }
}

/// Signals and waits for a monitored child. Dropping it (or the handle) does
/// not stop the child; it is still reaped when it ends.
#[derive(Debug, Clone)]
pub struct RunControl {
    pid: u32,
    shared: Arc<Shared>,
}

/// The child's state, shared by the waiter and every [RunControl].
///
/// Why the leader stays unreaped (Astra post-run review F16): the group id
/// is the leader's pid, and a pid number stays taken while its process
/// exists, also as a zombie. So while the leader is unreaped, a signal to
/// the group reaches this group (or nobody), never a group that reused the
/// number. A pidfd would not do: it keeps no pid number from reuse and
/// signals one process, not a group. The waiter therefore only notes the
/// exit (waitid with WNOWAIT) and reaps under the same lock that every
/// group signal takes, once no member of the group runs any more (Linux,
/// where the group can be listed) or once nothing can signal it any more
/// (every RunControl dropped). A stop (end_groups) signals before either.
#[derive(Debug)]
struct Shared {
    pid: u32,
    state: Mutex<Child>,
    exited: Condvar,
}

#[derive(Debug, Default)]
struct Child {
    /// The leader's exit, once it ended (it may be unreaped still).
    exit: Option<ExitOutcome>,
    /// The leader was reaped: its pid may belong to another process now.
    reaped: bool,
}

/// How often the waiter looks whether the exited leader can be reaped.
const REAP_POLL: Duration = Duration::from_millis(250);

/// Blocks until the child `pid` ends; leaves it unreaped.
fn wait_unreaped(pid: u32) -> io::Result<ExitOutcome> {
    let id = libc::id_t::try_from(pid).map_err(|_| io::Error::other("pid out of range"))?;
    loop {
        // SAFETY: siginfo_t is plain data for which all-zero is valid;
        // waitid writes only into it. The pid is our own unreaped child.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: as above; WNOWAIT leaves the child waitable.
        let rc = unsafe { libc::waitid(libc::P_PID, id, &mut info, libc::WEXITED | libc::WNOWAIT) };
        if rc == 0 {
            // SAFETY: a successful waitid for an exited child fills the
            // status field.
            let status = unsafe { info.si_status() };
            return Ok(match info.si_code {
                libc::CLD_EXITED => ExitOutcome {
                    code: Some(status),
                    signal: None,
                },
                _ => ExitOutcome {
                    code: None,
                    signal: Some(status),
                },
            });
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// The waiter, after the exit: reaps the leader once no member of its group
/// runs (Linux) or no RunControl is left to signal it.
fn reap_when_alone(shared: &Arc<Shared>) {
    loop {
        let alone = Arc::strong_count(shared) == 1;
        if alone || group::members(shared.pid).is_some_and(|m| m.is_empty()) {
            shared.reap();
            return;
        }
        thread::sleep(REAP_POLL);
    }
}

impl Shared {
    /// Reaps the exited leader, under the lock the group signals take.
    fn reap(&self) {
        let mut st = lock(&self.state);
        if st.reaped || st.exit.is_none() {
            return;
        }
        let Ok(pid) = libc::pid_t::try_from(self.pid) else {
            return;
        };
        let mut status = 0;
        // SAFETY: waitpid on our own exited child; status is a valid int.
        unsafe {
            libc::waitpid(pid, &mut status, libc::WNOHANG);
        }
        st.reaped = true;
    }
}

impl Drop for Shared {
    /// Nothing can signal the group any more: the zombie may go.
    fn drop(&mut self) {
        self.reap();
    }
}

/// What a stop left of a monitored child's process group.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Leftover {
    /// The child's pid (the group id).
    pub pid: u32,
    /// Members of the group still running after the SIGKILL.
    pub running: Vec<u32>,
    /// Processes started under the child that had left its group (setsid
    /// or setpgid) when the stop began: a group signal does not reach them.
    pub outside: Vec<u32>,
    /// The group cannot be listed on this system (only Linux can): whether
    /// every member ended is not known.
    pub unchecked: bool,
}

impl Leftover {
    /// What the user must know, or None when every member ended.
    pub fn words(&self) -> Option<String> {
        let pids = |v: &[u32]| v.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
        let mut out = Vec::new();
        if !self.running.is_empty() {
            out.push(format!(
                "{} process(es) of deepsec's process group still run after SIGKILL (pid {}). Look at them with ps.",
                self.running.len(),
                pids(&self.running)
            ));
        }
        if !self.outside.is_empty() {
            out.push(format!(
                "{} process(es) started by deepsec had left its process group, so the stop could not reach them (pid {}). Look at them with ps.",
                self.outside.len(),
                pids(&self.outside)
            ));
        }
        if self.unchecked {
            out.push(
                "deepsec-tui cannot list deepsec's process group on this system, so it cannot confirm that every process of it ended.".to_string(),
            );
        }
        (!out.is_empty()).then(|| out.join(" "))
    }
}

/// How long the members get to die after the SIGKILL.
const KILL_WAIT: Duration = Duration::from_secs(1);

/// The stop's sequence for monitored children (DESIGN.md §5 "Stopping a
/// run"), for the run view and the app's own end: SIGINT to each group
/// (unless `interrupted` says the caller sent it), so deepsec writes its
/// `error` mark; up to `grace` (or until `hurry`) for each group to empty,
/// not only its leader to exit (a member that ignores SIGINT outlives a
/// leader that exits on it); then SIGKILL to each group with a member
/// left, and a last short wait. The leaders stay unreaped all along (see
/// Shared), so no signal can reach a reused group id. Returns whether a
/// SIGKILL was sent, and what is left of each group.
pub fn end_groups(
    controls: &[RunControl],
    grace: Duration,
    interrupted: bool,
    hurry: &dyn Fn() -> bool,
) -> (bool, Vec<Leftover>) {
    // Before the signals: a process that left the group is found through
    // its parent, which an ended leader no longer is.
    let outside: Vec<Vec<u32>> = controls
        .iter()
        .map(|c| group::outside(c.pid).unwrap_or_default())
        .collect();
    if !interrupted {
        for c in controls {
            if !c.ended() {
                let _ = c.interrupt();
            }
        }
    }
    let wait_all = |limit: Duration, hurry: &dyn Fn() -> bool| {
        let until = Instant::now() + limit;
        while !controls.iter().all(RunControl::ended) && Instant::now() < until && !hurry() {
            thread::sleep(Duration::from_millis(20));
        }
    };
    wait_all(grace, hurry);
    let mut killed = false;
    for c in controls {
        if !c.ended() {
            let _ = c.kill();
            killed = true;
        } else if group::members(c.pid).is_none() {
            // The group cannot be listed: whatever is left of it goes.
            let _ = c.kill();
        }
    }
    wait_all(KILL_WAIT, &|| false);
    let left = controls
        .iter()
        .zip(outside)
        .map(|(c, outside)| {
            let running = group::members(c.pid);
            Leftover {
                pid: c.pid,
                unchecked: running.is_none(),
                running: running.unwrap_or_default(),
                outside,
            }
        })
        .collect();
    (killed, left)
}

impl RunControl {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn interrupt(&self) -> io::Result<()> {
        self.signal_group(libc::SIGINT)
    }

    pub fn terminate(&self) -> io::Result<()> {
        self.signal_group(libc::SIGTERM)
    }

    pub fn kill(&self) -> io::Result<()> {
        self.signal_group(libc::SIGKILL)
    }

    pub fn wait(&self) -> ExitOutcome {
        let mut st = lock(&self.shared.state);
        loop {
            if let Some(out) = st.exit {
                return out;
            }
            st = self
                .shared
                .exited
                .wait(st)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    /// The leader's outcome once it ended. Members of its group may still
    /// run (see [RunControl::ended]).
    pub fn try_wait(&self) -> Option<ExitOutcome> {
        lock(&self.shared.state).exit
    }

    /// The leader ended and no member of its group runs. Where the group
    /// cannot be listed (not Linux), the leader's end alone.
    pub fn ended(&self) -> bool {
        self.try_wait().is_some() && group::members(self.pid).is_none_or(|m| m.is_empty())
    }

    /// Sends `sig` to the process group led by the child. Does nothing once
    /// the leader was reaped, so a reused group id is never signalled; the
    /// waiter reaps under the same lock, which is held across `kill` (see
    /// Shared: until then the leader, live or a zombie, keeps the id).
    fn signal_group(&self, sig: libc::c_int) -> io::Result<()> {
        let st = lock(&self.shared.state);
        if st.reaped {
            return Ok(());
        }
        let pgid = libc::pid_t::try_from(self.pid).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("pid {} does not fit pid_t", self.pid),
            )
        })?;
        // SAFETY: kill has no memory-safety preconditions. A negative pid
        // addresses the process group; the child leads its own group
        // (process_group(0)), so pgid == pid.
        let rc = unsafe { libc::kill(-pgid, sig) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            // The group is already gone.
            return Ok(());
        }
        Err(io::Error::new(
            err.kind(),
            format!("failed to send signal {sig} to process group {pgid}: {err}"),
        ))
    }
}

/// The child gets `sig` when this process dies, also by SIGKILL, which
/// runs no handler and no destructor (validation D6). Every orderly exit of
/// the app ends the child itself (the run view's stop, src/tui.rs), so this
/// is the case of an app killed with SIGKILL only.
///
/// A monitored child gets SIGKILL: deepsec's process and revalidate only
/// mark their run record `error` on SIGTERM (flushActiveRuns, cli.mjs
/// 48130-48152) and, with the Pi agent loaded, go on with their remaining
/// batches to the end (they exit only when no other listener for the signal
/// is installed, 48146; real run 2026-11-25), unseen, while the provider
/// charges for what they do. SIGKILL leaves the record saying `running`
/// with a dead pid, which Past runs shows as killed and the next `process`
/// takes back; the batch running then is lost, deepsec records no cost for
/// it, and the provider may still charge for the part it did.
///
/// A hand-over child (init, setup) gets SIGTERM: it owns the terminal, so
/// it stays in view, and SIGTERM lets it clean up (its setup lock). Its
/// process phase has the same handler, though (the setup workflow calls the
/// same process function, cli.mjs 76864 and 77319), so there it goes on too.
///
/// Linux only: `prctl(PR_SET_PDEATHSIG)`. The signal is sent when the
/// *thread* that spawned the child ends, not only the process: the app
/// spawns from its main thread (the event loop), which lives as long as the
/// process. A test that spawns from its own thread sees the child signalled
/// when that thread ends, which is the cleanup it wants anyway.
///
/// The signal goes to the child itself, by the kernel, not to a group id,
/// so no reused id can be hit on this path. It reaches the child only: a
/// member of its group (a helper deepsec started) is not ended by it and
/// may go on after the app was killed with SIGKILL. Linux has no way to
/// tie a whole group to a parent's death short of a watcher process, which
/// deepsec-tui does not start.
///
/// macOS has no parent-death signal: kqueue's EVFILT_PROC NOTE_EXIT tells
/// a process about another's exit, but the child execs deepsec and cannot
/// watch for us, and the only other way is an extra watcher process. So on
/// macOS an app killed with SIGKILL still leaves the child running; every
/// other exit (quit, SIGTERM, SIGHUP, panic, a lost terminal) ends it.
#[cfg(target_os = "linux")]
fn end_with_parent(cmd: &mut Command, sig: libc::c_int) {
    let parent = std::process::id();
    // SAFETY: the closure runs in the forked child before exec and only
    // calls prctl and getppid, which are async-signal-safe; it allocates
    // nothing (from_raw_os_error builds the error without allocating).
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, sig) != 0 {
                return Err(io::Error::last_os_error());
            }
            // The race check: when the parent died between fork and prctl,
            // the child was already re-parented and no signal will come.
            // Do not start deepsec then.
            if u32::try_from(libc::getppid()).ok() != Some(parent) {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

/// See the Linux version: no parent-death signal outside Linux.
#[cfg(not(target_os = "linux"))]
fn end_with_parent(_cmd: &mut Command, _sig: libc::c_int) {}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Converts a std exit status; a signal death keeps its signal number.
fn outcome(status: ExitStatus) -> ExitOutcome {
    ExitOutcome {
        code: status.code(),
        signal: status.signal(),
    }
}

enum Internal {
    Line(Vec<u8>),
    Eof,
    Exited(ExitOutcome),
    /// The copier ended: None when every byte was copied.
    Copied(Option<CopyEnd>),
}

/// Chunks (of one read, at most 8 KiB each) between the pipe reader and the
/// stdout copier: up to 512 KiB. When the queue is full the reader stops
/// reading the child's stdout (back-pressure: the child blocks on its next
/// stdout write once the pipe is full) and goes on reading stderr.
const COPY_QUEUE_CHUNKS: usize = 64;

/// After the child exited and its output ended, how long the copier may
/// still take to write what is queued before the run is reported as ended
/// with the copy unfinished.
const COPY_AFTER_EXIT: Duration = Duration::from_secs(10);

/// Writes the queued stdout chunks to the copy, in order, until the queue
/// closes (the reader is done) or a write fails. Reports how it ended.
fn copy_stdout(copy: &StdoutCopy, queue: &Receiver<Vec<u8>>, tx: &Sender<Internal>) {
    let mut end = None;
    for chunk in queue {
        if let Err(e) = (&*copy.0).write_all(&chunk) {
            end = Some(if e.kind() == io::ErrorKind::BrokenPipe {
                CopyEnd::ReaderClosed
            } else {
                CopyEnd::Failed(e.to_string())
            });
            break;
        }
    }
    // Returning drops the queue: the reader then stops queueing.
    let _ = tx.send(Internal::Copied(end));
}

/// One pipe of the child: its partial line and whether it is still open.
struct Pipe {
    reader: io::PipeReader,
    line: Vec<u8>,
    /// stdout only: the queue to the copier, while it copies.
    queue: Option<SyncSender<Vec<u8>>>,
    /// A chunk the full queue did not take yet; the pipe is not read until
    /// it is queued.
    held: Option<Vec<u8>>,
    open: bool,
}

impl Pipe {
    fn new(reader: io::PipeReader, queue: Option<SyncSender<Vec<u8>>>) -> Self {
        Pipe {
            reader,
            line: Vec::new(),
            queue,
            held: None,
            open: true,
        }
    }

    /// Offers `chunk` to the copier's queue; a full queue holds it back.
    fn queue_chunk(&mut self, chunk: Vec<u8>) {
        let Some(q) = &self.queue else { return };
        match q.try_send(chunk) {
            Ok(()) => {}
            Err(TrySendError::Full(c)) => self.held = Some(c),
            // The copier stopped (its reader left or a write failed).
            Err(TrySendError::Disconnected(_)) => self.queue = None,
        }
    }

    /// Retries the held chunk; true when the pipe may be read again.
    fn release(&mut self) -> bool {
        if let Some(c) = self.held.take() {
            self.queue_chunk(c);
        }
        self.held.is_none()
    }

    /// One read: queues the bytes unchanged for the copier when there is
    /// one, then sends every complete line. At end of input (or a read
    /// error) sends the partial line and closes.
    fn read_once(&mut self, buf: &mut [u8], tx: &Sender<Internal>) {
        let n = match self.reader.read(buf) {
            Ok(0) | Err(_) => 0,
            Ok(n) => n,
        };
        if n == 0 {
            if !self.line.is_empty() {
                let _ = tx.send(Internal::Line(std::mem::take(&mut self.line)));
            }
            self.open = false;
            return;
        }
        self.queue_chunk(buf[..n].to_vec());
        for &b in &buf[..n] {
            if b == b'\n' {
                let _ = tx.send(Internal::Line(std::mem::take(&mut self.line)));
            } else {
                self.line.push(b);
                if self.line.len() >= MAX_LINE_BYTES {
                    let _ = tx.send(Internal::Line(std::mem::take(&mut self.line)));
                }
            }
        }
    }
}

/// Reads the child's stdout and stderr on one thread and splits them into
/// lines, in the order poll reports the pipes readable; when both are
/// readable at once, stdout goes first. Two pipes cannot tell which of two
/// writes came first when both happened between two polls, so that order
/// is as close to the child's as two pipes allow. Keeps reading after the
/// consumer is gone so the child never blocks on a full pipe, except on
/// stdout while the copier's queue is full (review F5: back-pressure on
/// stdout only; stderr keeps draining).
fn read_pipes(
    stdout: io::PipeReader,
    stderr: io::PipeReader,
    queue: Option<SyncSender<Vec<u8>>>,
    tx: &Sender<Internal>,
) {
    use std::os::fd::AsRawFd;
    let mut pipes = [Pipe::new(stdout, queue), Pipe::new(stderr, None)];
    let mut buf = [0u8; 8192];
    loop {
        if pipes.iter().all(|p| !p.open) {
            break;
        }
        let ready: Vec<bool> = pipes.iter_mut().map(|p| p.open && p.release()).collect();
        // A held chunk is retried every 20 ms; otherwise wait for input.
        let timeout = if pipes.iter().any(|p| p.held.is_some()) {
            20
        } else {
            -1
        };
        let mut fds: Vec<libc::pollfd> = pipes
            .iter()
            .zip(&ready)
            .map(|(p, &r)| libc::pollfd {
                // A negative fd is ignored by poll.
                fd: if r { p.reader.as_raw_fd() } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        // SAFETY: fds points to fds.len() initialised pollfd structs that
        // live for the whole call.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if rc < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            // poll itself failed: no way to read on; end both lines.
            for p in &mut pipes {
                if p.open && !p.line.is_empty() {
                    let _ = tx.send(Internal::Line(std::mem::take(&mut p.line)));
                }
            }
            break;
        }
        for ((p, fd), &r) in pipes.iter_mut().zip(&fds).zip(&ready) {
            if r && fd.revents != 0 {
                p.read_once(&mut buf, tx);
            }
        }
    }
    let _ = tx.send(Internal::Eof);
    // The last held chunk still goes to the copier (it blocks only this
    // thread, whose pipes are done); dropping the queue then ends the copy.
    let [mut out, _] = pipes;
    if let (Some(q), Some(c)) = (out.queue.take(), out.held.take()) {
        let _ = q.send(c);
    }
}

/// Turns internal messages into public events: lines (and their parsed
/// progress) first, a stopped copy, the exit event last. The exit event
/// waits for the end of the output (up to DRAIN_AFTER_EXIT after the exit)
/// and for the copier (up to COPY_AFTER_EXIT after the exit); a copier
/// still going then is reported as an unfinished copy.
fn forward(rx: &Receiver<Internal>, tx: &Sender<RunEvent>, copying: bool) {
    let mut eof = false;
    let mut copying = copying;
    let mut exit: Option<(ExitOutcome, Instant)> = None;
    loop {
        let msg = match exit {
            None => match rx.recv() {
                Ok(m) => m,
                Err(_) => break,
            },
            Some((_, at)) => {
                let limit = if eof {
                    COPY_AFTER_EXIT
                } else {
                    DRAIN_AFTER_EXIT
                };
                let left = limit.saturating_sub(at.elapsed());
                match rx.recv_timeout(left) {
                    Ok(m) => m,
                    Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
                }
            }
        };
        match msg {
            Internal::Line(bytes) => {
                let raw = String::from_utf8_lossy(&bytes).into_owned();
                let text = strip_ansi(&raw);
                let progress = parse_line(&text);
                // A dropped receiver is fine: keep draining.
                let _ = tx.send(RunEvent::Line(OutputLine { raw, text }));
                if let Some(p) = progress {
                    let _ = tx.send(RunEvent::Progress(p));
                }
            }
            Internal::Eof => eof = true,
            Internal::Exited(out) => exit = Some((out, Instant::now())),
            Internal::Copied(end) => {
                copying = false;
                if let Some(end) = end {
                    let _ = tx.send(RunEvent::CopyEnded(end));
                }
            }
        }
        if eof && !copying && exit.is_some() {
            break;
        }
    }
    if let Some((out, _)) = exit {
        if copying {
            let _ = tx.send(RunEvent::CopyEnded(CopyEnd::Unfinished));
        }
        let _ = tx.send(RunEvent::Exit(out));
    }
}

/// Replaces the SIGINT and SIGQUIT handlers with a no-op while a handoff
/// child runs, and restores the previous ones when the last guard drops.
/// A handler (unlike SIG_IGN) is reset to the default in the child by exec.
/// Guards are counted process-wide, so overlapping handoffs (threads) do not
/// restore the default while another child still runs.
struct TerminalSignalGuard;

struct SavedActions {
    active: usize,
    saved: Vec<(libc::c_int, libc::sigaction)>,
}

static SAVED_ACTIONS: Mutex<SavedActions> = Mutex::new(SavedActions {
    active: 0,
    saved: Vec::new(),
});

extern "C" fn ignore_signal(_: libc::c_int) {}

impl TerminalSignalGuard {
    fn install() -> Self {
        let mut state = lock(&SAVED_ACTIONS);
        state.active += 1;
        if state.active == 1 {
            for sig in [libc::SIGINT, libc::SIGQUIT] {
                // SAFETY: sigaction with zero-initialised, fully set structs;
                // the handler is async-signal-safe (it does nothing).
                unsafe {
                    let mut new: libc::sigaction = std::mem::zeroed();
                    new.sa_sigaction =
                        ignore_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
                    new.sa_flags = libc::SA_RESTART;
                    libc::sigemptyset(&mut new.sa_mask);
                    let mut old: libc::sigaction = std::mem::zeroed();
                    if libc::sigaction(sig, &new, &mut old) == 0 {
                        state.saved.push((sig, old));
                    }
                }
            }
        }
        TerminalSignalGuard
    }
}

impl Drop for TerminalSignalGuard {
    fn drop(&mut self) {
        let mut state = lock(&SAVED_ACTIONS);
        state.active -= 1;
        if state.active == 0 {
            for (sig, old) in std::mem::take(&mut state.saved) {
                // SAFETY: restores the action saved by install().
                unsafe {
                    libc::sigaction(sig, &old, std::ptr::null_mut());
                }
            }
        }
    }
}

mod group;
mod handoff;
#[cfg(test)]
mod tests;
