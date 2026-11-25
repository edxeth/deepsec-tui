//! The one way this module starts git: an absolute program, a fixed
//! environment, configuration overrides through `GIT_CONFIG_COUNT`, stdin
//! closed, stdout capped, and a deadline after which the whole process group
//! is killed. See the module documentation in `mod.rs` for why each setting
//! is there.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The oldest git on which every protection this module relies on exists:
/// the `--no-lazy-fetch` switch (and `GIT_NO_LAZY_FETCH`) arrived in git
/// 2.45 (RelNotes/2.45.0: "git --no-lazy-fetch cmd ... disabling lazy
/// fetching of objects from the promisor remote"); before it, a partial
/// clone fetches missing objects on access. Everything else is older:
/// `GIT_CONFIG_COUNT` 2.31, the repository-ownership check 2.35.2. Hooks
/// defined in the configuration (`hook.<name>.command`) arrived in 2.54;
/// older git has none to switch off. Older git would ignore the variables
/// silently, so it is refused instead of run unprotected; and every
/// command passes `--no-lazy-fetch`, which an older git rejects.
pub const MIN_VERSION: (u32, u32) = (2, 45);

/// stderr beyond this many bytes is read and dropped (git's own messages are
/// short; the reason shown for a failure is cut to this).
const STDERR_KEEP: usize = 16 * 1024;

/// Configuration every command gets, in command-line scope (above system,
/// global, local, worktree and included files). Each line says what it stops.
const FIXED_CONFIG: &[(&str, &str)] = &[
    // An fsmonitor hook or daemon named by the repository runs on every
    // command that reads the index (measured on 2.56.1: diff-index --cached,
    // diff-files, ls-files). Empty means off both before 2.36 (a hook path)
    // and after (a boolean or a hook path).
    ("core.fsmonitor", ""),
    // No read command used here fires a hook event; this also points file
    // hooks away from .git/hooks in case one does.
    ("core.hooksPath", "/dev/null"),
    // An untracked cache written into the index by someone else could hide
    // untracked files; read the directories instead.
    ("core.untrackedCache", "false"),
    // Belt and braces only: measured, a repository's protocol.ext.allow=always
    // beats this. GIT_ALLOW_PROTOCOL in the environment is the protection.
    ("protocol.allow", "never"),
    // An empty value resets the list of credential helpers.
    ("credential.helper", ""),
    ("submodule.recurse", "false"),
    ("log.showSignature", "false"),
    ("gc.auto", "0"),
    ("maintenance.auto", "false"),
];

/// How a command failed. Every variant names the command (the arguments after
/// `git`, lossy UTF-8, not cleaned).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitError {
    /// The program could not be started or waited for.
    Spawn { args: String, detail: String },
    /// No result before the deadline; the process group was killed.
    TimedOut { args: String, after: Duration },
    /// stdout passed the cap; the process group was killed.
    OutputTooLarge { args: String, limit: usize },
    /// git ended, but something it started kept its output open past the
    /// deadline (it left the process group, so the kill missed it).
    PipeHeldOpen { args: String },
    /// git ended with a status the caller does not expect. `stderr` is git's
    /// message, raw (lossy UTF-8, not cleaned).
    Exit {
        args: String,
        code: Option<i32>,
        stderr: String,
    },
    /// git succeeded but printed something that cannot be parsed.
    Unexpected { args: String, output: String },
    /// The reading's [Cancel] signal was given: the command was not
    /// started, or its process group was killed while it ran.
    Cancelled { args: String },
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::Spawn { args, detail } => write!(f, "could not run git {args}: {detail}"),
            GitError::TimedOut { args, after } => {
                write!(
                    f,
                    "git {args} gave no result within {} ms",
                    after.as_millis()
                )
            }
            GitError::OutputTooLarge { args, limit } => {
                write!(f, "git {args} printed more than {limit} bytes")
            }
            GitError::PipeHeldOpen { args } => write!(
                f,
                "git {args} ended but a process it started kept its output open"
            ),
            GitError::Exit { args, code, stderr } => {
                let code = code.map_or_else(|| "a signal".to_string(), |c| format!("status {c}"));
                let msg = stderr.trim_end();
                if msg.is_empty() {
                    write!(f, "git {args} ended with {code}")
                } else {
                    write!(f, "git {args} ended with {code}: {msg}")
                }
            }
            GitError::Unexpected { args, output } => {
                write!(f, "git {args} printed something unexpected: {output}")
            }
            GitError::Cancelled { args } => write!(f, "git {args} was stopped"),
        }
    }
}

impl std::error::Error for GitError {}

/// Why no git can be used.
#[derive(Debug)]
pub enum LocateError {
    /// No executable `git` in an absolute PATH entry. Relative and empty
    /// entries are skipped on purpose: they point into whatever folder the
    /// command runs in, which here is the repository being read.
    NotFound,
    /// `git version` failed or printed something else.
    Version(GitError),
    /// The git found is older than [MIN_VERSION]; `found` is its version line.
    TooOld { program: PathBuf, found: String },
}

impl std::fmt::Display for LocateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LocateError::NotFound => write!(f, "git was not found in an absolute PATH entry"),
            LocateError::Version(e) => write!(f, "cannot tell the git version: {e}"),
            LocateError::TooOld { program, found } => write!(
                f,
                "git hints need git {}.{} or newer (found {} at {})",
                MIN_VERSION.0,
                MIN_VERSION.1,
                found.strip_prefix("git version ").unwrap_or(found),
                program.display()
            ),
        }
    }
}

impl std::error::Error for LocateError {}

/// The signal that stops a reading: given by the caller (trust withdrawn,
/// the project changed, the screen that asked is gone) or found by a check
/// that runs before each command. A command that is running when it is
/// given is ended (its whole process group is killed within a few
/// milliseconds), and no command starts after it. Clones share the signal.
#[derive(Clone, Default)]
pub struct Cancel {
    inner: Arc<CancelState>,
}

#[derive(Default)]
struct CancelState {
    set: AtomicBool,
    why: Mutex<Option<String>>,
    /// Superseded once this counter holds another value than the number.
    latest: Option<(Arc<AtomicU64>, u64)>,
    /// Asked before each command; an Err gives the signal with its words.
    check: Option<Check>,
}

/// The check of [Cancel::with]: Err(words) stops the reading.
pub type Check = Box<dyn Fn() -> Result<(), String> + Send + Sync>;

impl std::fmt::Debug for Cancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cancel")
            .field("cancelled", &self.is_cancelled())
            .finish_non_exhaustive()
    }
}

impl Cancel {
    /// A signal given only by [Cancel::cancel].
    pub fn new() -> Cancel {
        Cancel::default()
    }

    /// A signal that is also given when `latest` no longer holds
    /// `generation` (a newer request superseded this one), and when
    /// `check` answers an Err before a command.
    pub fn with(latest: Option<(Arc<AtomicU64>, u64)>, check: Option<Check>) -> Cancel {
        Cancel {
            inner: Arc::new(CancelState {
                set: AtomicBool::new(false),
                why: Mutex::new(None),
                latest,
                check,
            }),
        }
    }

    /// Give the signal; the first reason is kept.
    pub fn cancel(&self, why: impl Into<String>) {
        let mut w = self.inner.why.lock().unwrap_or_else(|e| e.into_inner());
        if w.is_none() {
            *w = Some(why.into());
        }
        self.inner.set.store(true, Ordering::SeqCst);
    }

    /// Whether the signal was given or the request superseded. Cheap: the
    /// runner asks it while a command runs.
    pub fn is_cancelled(&self) -> bool {
        if self.inner.set.load(Ordering::SeqCst) {
            return true;
        }
        match &self.inner.latest {
            Some((latest, generation)) => latest.load(Ordering::SeqCst) != *generation,
            None => false,
        }
    }

    /// [Cancel::is_cancelled], after the check (when there is one): asked
    /// before each command.
    pub fn check_now(&self) -> bool {
        if self.is_cancelled() {
            return true;
        }
        if let Some(check) = &self.inner.check
            && let Err(why) = check()
        {
            self.cancel(why);
            return true;
        }
        false
    }

    /// Why the signal was given.
    pub fn why(&self) -> String {
        let w = self.inner.why.lock().unwrap_or_else(|e| e.into_inner());
        match (&*w, self.inner.set.load(Ordering::SeqCst)) {
            (Some(w), _) => w.clone(),
            _ => "a newer reading replaced it".to_string(),
        }
    }
}

/// What a finished command gave: its exit code (None: ended by a signal),
/// stdout in full and the first [STDERR_KEEP] bytes of stderr.
#[derive(Debug)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// A located git with its fixed environment and limits.
#[derive(Clone, Debug)]
pub struct Git {
    program: PathBuf,
    /// The variables every child gets, before the per-run config overrides.
    env: Vec<(OsString, OsString)>,
    command_timeout: Duration,
    max_output: usize,
    /// Whether commands get `--no-lazy-fetch` (false only for the version
    /// probe, so an old git answers its version instead of an error).
    no_lazy_switch: bool,
}

/// The first executable `git` in the absolute entries of path_env.
pub fn find_git(path_env: Option<&OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path_env?)
        .filter(|d| d.is_absolute())
        .map(|d| d.join("git"))
        .find(|p| {
            std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// The environment of every git child, built from the caller's variables
/// (`inherited`): only HOME and XDG_CONFIG_HOME (the user's own git config and
/// ignore file, which the user trusts and which define what "untracked"
/// means), PATH without its relative and empty entries, and fixed settings.
/// Everything else is dropped, among it every GIT_* variable that redirects
/// the repository, work tree, index, object store or configuration (GIT_DIR,
/// GIT_WORK_TREE, GIT_INDEX_FILE, GIT_OBJECT_DIRECTORY, GIT_COMMON_DIR,
/// GIT_CONFIG_*, GIT_CONFIG_PARAMETERS, GIT_NAMESPACE, ...), every program
/// git could start from a variable (GIT_EXTERNAL_DIFF, GIT_PAGER, PAGER,
/// GIT_ASKPASS, SSH_ASKPASS, GIT_SSH*, GIT_EXEC_PATH) and the trace
/// destinations (GIT_TRACE*).
pub fn child_env<I>(inherited: I) -> Vec<(OsString, OsString)>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    let mut env = Vec::new();
    for (k, v) in inherited {
        match k.as_bytes() {
            b"HOME" | b"XDG_CONFIG_HOME" => env.push((k, v)),
            b"PATH" => {
                let abs: Vec<PathBuf> = std::env::split_paths(&v)
                    .filter(|d| d.is_absolute())
                    .collect();
                if let Ok(joined) = std::env::join_paths(abs) {
                    env.push((k, joined));
                }
            }
            _ => {}
        }
    }
    for (k, v) in [
        // Fixed messages: the reasons returned are git's English text.
        ("LC_ALL", "C"),
        // Never ask on a terminal.
        ("GIT_TERMINAL_PROMPT", "0"),
        // Same as --no-optional-locks: never write the index opportunistically.
        ("GIT_OPTIONAL_LOCKS", "0"),
        // A partial clone fetches missing objects from its promisor remote on
        // access, through whatever transport the repository names. Measured
        // on 2.56.1: GIT_NO_LAZY_FETCH stops the fetch (git 2.45 and later),
        // and an empty GIT_ALLOW_PROTOCOL refuses every transport (all
        // versions), also when the repository sets protocol.<name>.allow.
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_ALLOW_PROTOCOL", ""),
        ("GIT_PROTOCOL_FROM_USER", "0"),
        // refs/replace can swap commits and trees for others.
        ("GIT_NO_REPLACE_OBJECTS", "1"),
    ] {
        env.push((k.into(), v.into()));
    }
    env
}

/// Parse "git version 2.56.1" (also "git version 2.39.3 (Apple Git-146)").
pub fn parse_version(line: &str) -> Option<(u32, u32)> {
    let rest = line.trim().strip_prefix("git version ")?;
    let mut parts = rest.split(|c: char| !c.is_ascii_digit());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

impl Git {
    /// Find git in the absolute entries of path_env, check its version and
    /// fix the child environment from `inherited` (see `child_env`).
    pub fn locate<I>(
        path_env: Option<&OsStr>,
        inherited: I,
        command_timeout: Duration,
        max_output: usize,
    ) -> Result<Git, LocateError>
    where
        I: IntoIterator<Item = (OsString, OsString)>,
    {
        let program = find_git(path_env).ok_or(LocateError::NotFound)?;
        let mut git = Git {
            program,
            env: child_env(inherited),
            command_timeout,
            max_output,
            no_lazy_switch: false,
        };
        let deadline = Instant::now() + command_timeout;
        let out = git
            .run(
                &std::env::temp_dir(),
                &[],
                &[OsStr::new("version")],
                deadline,
            )
            .map_err(LocateError::Version)?;
        let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.code != Some(0) {
            return Err(LocateError::Version(GitError::Exit {
                args: "version".into(),
                code: out.code,
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }));
        }
        match parse_version(&line) {
            Some(v) if v >= MIN_VERSION => {
                // The switch must work on this very git, not only by number.
                git.no_lazy_switch = true;
                let deadline = Instant::now() + command_timeout;
                let out = git
                    .run(
                        &std::env::temp_dir(),
                        &[],
                        &[OsStr::new("version")],
                        deadline,
                    )
                    .map_err(LocateError::Version)?;
                if out.code != Some(0) {
                    return Err(LocateError::Version(GitError::Exit {
                        args: "--no-lazy-fetch version".into(),
                        code: out.code,
                        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                    }));
                }
                Ok(git)
            }
            Some(_) => Err(LocateError::TooOld {
                program: git.program,
                found: line,
            }),
            None => Err(LocateError::Version(GitError::Unexpected {
                args: "version".into(),
                output: line,
            })),
        }
    }

    /// The absolute path of the git program.
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Run `git --no-pager --no-optional-locks --no-replace-objects
    /// --no-lazy-fetch <args>`
    /// in dir with the fixed configuration plus extra_config (key, value),
    /// and wait until it ends, the per-command timeout passes or deadline
    /// passes, whichever is first. A non-zero exit is not an error here:
    /// callers decide what exit 1 means.
    pub fn run(
        &self,
        dir: &Path,
        extra_config: &[(OsString, OsString)],
        args: &[&OsStr],
        deadline: Instant,
    ) -> Result<Output, GitError> {
        self.run_until(dir, extra_config, args, deadline, None)
    }

    /// [Git::run], ended early when `cancel` is given: not started when
    /// it was given before, its process group killed when it is given
    /// while the command runs.
    pub fn run_until(
        &self,
        dir: &Path,
        extra_config: &[(OsString, OsString)],
        args: &[&OsStr],
        deadline: Instant,
        cancel: Option<&Cancel>,
    ) -> Result<Output, GitError> {
        let shown = args
            .iter()
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        let now = Instant::now();
        let deadline = deadline.min(now + self.command_timeout);
        let budget = deadline.saturating_duration_since(now);
        if budget.is_zero() {
            return Err(GitError::TimedOut {
                args: shown,
                after: Duration::ZERO,
            });
        }
        let mut cmd = Command::new(&self.program);
        cmd.current_dir(dir)
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            // --no-pager: never start core.pager, pager.<cmd> or PAGER
            // (stdout is a pipe anyway, which also suppresses paging).
            .args(["--no-pager", "--no-optional-locks", "--no-replace-objects"])
            .args(self.no_lazy_switch.then_some("--no-lazy-fetch"))
            .args(args);
        let config: Vec<(OsString, OsString)> = FIXED_CONFIG
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .chain(extra_config.iter().cloned())
            .collect();
        cmd.env("GIT_CONFIG_COUNT", config.len().to_string());
        for (i, (k, v)) in config.iter().enumerate() {
            cmd.env(format!("GIT_CONFIG_KEY_{i}"), k);
            cmd.env(format!("GIT_CONFIG_VALUE_{i}"), v);
        }
        run_bounded_until(cmd, shown, deadline, budget, self.max_output, cancel)
    }
}

/// Run cmd with stdin closed, stdout capped at max_output and stderr kept
/// to its first bytes, in its own process group, until it ends or deadline
/// passes; then kill whatever is left of the group. The bounded part of
/// [Git::run], without any of the reader's settings: the enrich checks
/// (`crate::app::git_scope`) use it with git's real configuration and
/// environment. shown names the command in errors; budget is the time
/// reported on a timeout.
pub fn run_bounded(
    cmd: Command,
    shown: String,
    deadline: Instant,
    budget: Duration,
    max_output: usize,
) -> Result<Output, GitError> {
    run_bounded_until(cmd, shown, deadline, budget, max_output, None)
}

/// [run_bounded], ended early when `cancel` is given (see [Cancel]).
pub fn run_bounded_until(
    mut cmd: Command,
    shown: String,
    deadline: Instant,
    budget: Duration,
    max_output: usize,
    cancel: Option<&Cancel>,
) -> Result<Output, GitError> {
    if cancel.is_some_and(Cancel::is_cancelled) {
        return Err(GitError::Cancelled { args: shown });
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its own process group, so a timeout kills git and everything it
        // started.
        .process_group(0);
    let mut child = cmd.spawn().map_err(|e| GitError::Spawn {
        args: shown.clone(),
        detail: e.to_string(),
    })?;
    let Ok(pid) = libc::pid_t::try_from(child.id()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(GitError::Spawn {
            args: shown,
            detail: "process id out of range".into(),
        });
    };
    let overflow = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<(bool, Vec<u8>)>();
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    {
        let tx = tx.clone();
        let overflow = Arc::clone(&overflow);
        let cap = max_output;
        std::thread::spawn(move || {
            let buf = read_capped(stdout, cap, Some(&overflow));
            let _ = tx.send((true, buf));
        });
    }
    std::thread::spawn(move || {
        let buf = read_capped(stderr, STDERR_KEEP, None);
        let _ = tx.send((false, buf));
    });

    // Wait for the leader to end without reaping it, so its process group
    // id stays reserved until the group has been killed below.
    enum End {
        Exited,
        TimedOut,
        Overflow,
        Cancelled,
        WaitFailed(io::Error),
    }
    let mut pause = Duration::from_micros(200);
    let end = loop {
        match exited_unreaped(pid) {
            Ok(true) => break End::Exited,
            Ok(false) => {}
            Err(e) => break End::WaitFailed(e),
        }
        if overflow.load(Ordering::SeqCst) {
            break End::Overflow;
        }
        if cancel.is_some_and(Cancel::is_cancelled) {
            break End::Cancelled;
        }
        if Instant::now() >= deadline {
            break End::TimedOut;
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(10));
    };
    // Kill whatever is left of the group: git itself on timeout or
    // overflow, and anything it started that is still there.
    // SAFETY: killpg only sends a signal. The group is the child's own
    // (process_group(0)) and its leader has not been reaped yet, so the
    // id cannot name another group.
    unsafe {
        libc::killpg(pid, libc::SIGKILL);
    }
    let status = child.wait();
    match end {
        End::Exited => {}
        End::TimedOut => {
            return Err(GitError::TimedOut {
                args: shown,
                after: budget,
            });
        }
        End::Overflow => {
            return Err(GitError::OutputTooLarge {
                args: shown,
                limit: max_output,
            });
        }
        End::Cancelled => return Err(GitError::Cancelled { args: shown }),
        End::WaitFailed(e) => {
            return Err(GitError::Spawn {
                args: shown,
                detail: format!("wait: {e}"),
            });
        }
    }
    let status = status.map_err(|e| GitError::Spawn {
        args: shown.clone(),
        detail: format!("wait: {e}"),
    })?;
    // The readers end at end of file. A descendant that left the group
    // (setsid) could still hold a pipe; wait for it no longer than a
    // short grace after the deadline.
    let mut out = None;
    let mut err = None;
    let collect_until = deadline.max(Instant::now()) + Duration::from_millis(200);
    while out.is_none() || err.is_none() {
        let left = collect_until.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((true, b)) => out = Some(b),
            Ok((false, b)) => err = Some(b),
            Err(_) => return Err(GitError::PipeHeldOpen { args: shown }),
        }
    }
    if overflow.load(Ordering::SeqCst) {
        return Err(GitError::OutputTooLarge {
            args: shown,
            limit: max_output,
        });
    }
    Ok(Output {
        code: status.code(),
        stdout: out.unwrap_or_default(),
        stderr: err.unwrap_or_default(),
    })
}

/// Read r to its end. With overflow: stop and set the flag once more than
/// cap bytes arrived (dropping the pipe). Without: keep the first cap bytes
/// and drain the rest, so the writer never blocks.
fn read_capped(mut r: impl Read, cap: usize, overflow: Option<&AtomicBool>) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        match r.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let room = cap.saturating_sub(buf.len());
                if n > room {
                    buf.extend_from_slice(&chunk[..room]);
                    if let Some(flag) = overflow {
                        flag.store(true, Ordering::SeqCst);
                        break;
                    }
                } else {
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    buf
}

/// Whether the child pid has ended, without reaping it (WNOWAIT).
fn exited_unreaped(pid: libc::pid_t) -> io::Result<bool> {
    let id = libc::id_t::try_from(pid).map_err(|_| io::Error::other("negative pid"))?;
    loop {
        // SAFETY: siginfo_t is plain data for which all-zero is a valid value;
        // waitid fills it, and leaves si_pid zero when nothing has ended.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: waitid writes only into info, which outlives the call; pid is
        // our own child, not yet reaped. WNOWAIT leaves it waitable.
        let r = unsafe {
            libc::waitid(
                libc::P_PID,
                id,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if r == 0 {
            // SAFETY: after a successful waitid the pid field is initialised
            // (zero when no state change was reported).
            return Ok(unsafe { info.si_pid() } != 0);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}
