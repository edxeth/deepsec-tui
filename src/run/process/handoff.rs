//! The process tree of a hand-over child (review F10): its own process
//! group, made the terminal's foreground group while it runs, signalled as a
//! whole, and the terminal taken back afterwards.
//!
//! POSIX only (setpgid, tcsetpgrp, killpg, waitpid): the same on Linux and
//! macOS.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus};
use std::sync::Mutex;

use super::{lock, outcome};
use crate::run::event::ExitOutcome;

/// The controlling terminal, when this process has one and its process
/// group is the terminal's foreground group (the interface runs there).
/// A process in the background does not hand the terminal over: the child
/// then leads its own group in the background, as the app itself would be.
pub(super) fn controlling_tty() -> Option<OwnedFd> {
    use std::os::unix::fs::OpenOptionsExt;
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open("/dev/tty")
        .ok()?;
    let fd = OwnedFd::from(tty);
    // SAFETY: tcgetpgrp and getpgrp only read process state; fd is open.
    let foreground = unsafe { libc::tcgetpgrp(fd.as_raw_fd()) == libc::getpgrp() };
    foreground.then_some(fd)
}

/// Makes the child lead its own process group and, with `tty`, the
/// terminal's foreground group, before it execs. The parent does both as
/// well (Tree::new), so whichever runs first wins the race and deepsec
/// never reads the terminal from the background.
pub(super) fn lead_foreground_group(cmd: &mut Command, tty: Option<RawFd>) {
    // The disposition of SIGTTOU the child must exec with: the one this
    // process has now (normally the default).
    // SAFETY: a query only; old is a valid, writable sigaction.
    let ttou = unsafe {
        let mut old: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGTTOU, std::ptr::null(), &mut old);
        old
    };
    // SAFETY: the closure runs in the forked child before exec and only calls
    // setpgid, getpid, sigaction and tcsetpgrp, which are async-signal-safe;
    // it allocates nothing (last_os_error builds the error without
    // allocating) and takes no lock.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setpgid(0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if let Some(fd) = tty {
                // tcsetpgrp from a background group sends SIGTTOU unless it
                // is ignored; ignore it for the call, then put back the
                // disposition the child execs with. A failure is left to
                // the parent's own call.
                let mut ign: libc::sigaction = std::mem::zeroed();
                ign.sa_sigaction = libc::SIG_IGN;
                libc::sigemptyset(&mut ign.sa_mask);
                libc::sigaction(libc::SIGTTOU, &ign, std::ptr::null_mut());
                libc::tcsetpgrp(fd, libc::getpid());
                libc::sigaction(libc::SIGTTOU, &ttou, std::ptr::null_mut());
            }
            Ok(())
        });
    }
}

/// Serialises the parent's SIGTTOU switches (they change a process-wide
/// disposition).
static TTOU: Mutex<()> = Mutex::new(());

/// Sets the terminal's foreground group with SIGTTOU ignored around the
/// call, so that a group that is not (or no longer) in the foreground may
/// do it without being stopped.
fn set_foreground(fd: RawFd, pgrp: libc::pid_t) -> bool {
    let _serial = lock(&TTOU);
    // SAFETY: sigaction with a zero-initialised, fully set struct, and the
    // saved one put back; tcsetpgrp only changes terminal state.
    unsafe {
        let mut ign: libc::sigaction = std::mem::zeroed();
        ign.sa_sigaction = libc::SIG_IGN;
        libc::sigemptyset(&mut ign.sa_mask);
        let mut old: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGTTOU, &ign, &mut old);
        let ok = libc::tcsetpgrp(fd, pgrp) == 0;
        libc::sigaction(libc::SIGTTOU, &old, std::ptr::null_mut());
        ok
    }
}

/// A started hand-over child, the leader of its own process group, until
/// it is reaped. While it lives the terminal is the group's; dropping the
/// Tree gives the terminal back to the group that had it before.
pub(super) struct Tree {
    pid: libc::pid_t,
    /// The terminal and the group to give it back to, once it was handed
    /// over.
    tty: Option<(RawFd, libc::pid_t)>,
    name: String,
}

impl Tree {
    pub(super) fn new(pid: libc::pid_t, tty: Option<RawFd>, name: String) -> Tree {
        // SAFETY: setpgid on our own unreaped child; it fails harmlessly
        // (EACCES) when the child already exec'd, by which time the child
        // did it itself.
        unsafe {
            libc::setpgid(pid, pid);
        }
        let tty = tty.and_then(|fd| {
            // SAFETY: getpgrp only reads process state.
            let ours = unsafe { libc::getpgrp() };
            set_foreground(fd, pid).then_some((fd, ours))
        });
        Tree { pid, tty, name }
    }

    fn wait_error(&self, e: io::Error) -> io::Error {
        io::Error::new(e.kind(), format!("failed to wait for {}: {e}", self.name))
    }

    /// The outcome once the child ended (and was reaped). A child stopped
    /// from the keyboard (Ctrl-Z, it owns the terminal) stops this process
    /// too, as a shell's job; when this process continues, the child gets
    /// the terminal back and continues as well.
    pub(super) fn try_reap(&mut self) -> io::Result<Option<ExitOutcome>> {
        let mut status: libc::c_int = 0;
        // SAFETY: waitpid on our own child; status is a valid int.
        let rc = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG | libc::WUNTRACED) };
        if rc == 0 {
            return Ok(None);
        }
        if rc < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                return Ok(None);
            }
            return Err(self.wait_error(e));
        }
        if libc::WIFSTOPPED(status) {
            if let Some((fd, ours)) = self.tty {
                set_foreground(fd, ours);
                // SAFETY: kill(0) signals our own process group; SIGTSTP
                // stops it until the shell continues it (an orphaned group
                // discards it, and then the child continues at once).
                unsafe {
                    libc::kill(0, libc::SIGTSTP);
                }
                set_foreground(fd, self.pid);
                self.signal(libc::SIGCONT);
            }
            return Ok(None);
        }
        self.reaped();
        Ok(Some(outcome(ExitStatus::from_raw(status))))
    }

    /// Blocks until the child ended and reaps it.
    pub(super) fn reap(&mut self) -> io::Result<ExitOutcome> {
        loop {
            let mut status: libc::c_int = 0;
            // SAFETY: waitpid on our own child; status is a valid int.
            let rc = unsafe { libc::waitpid(self.pid, &mut status, 0) };
            if rc == self.pid {
                self.reaped();
                return Ok(outcome(ExitStatus::from_raw(status)));
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(self.wait_error(e));
            }
        }
    }

    /// The child is gone: the terminal goes back now, before the caller
    /// looks at the outcome.
    fn reaped(&mut self) {
        if let Some((fd, ours)) = self.tty.take() {
            set_foreground(fd, ours);
        }
    }

    /// Sends `sig` to the child's whole process group. Errors (ESRCH: the
    /// group is empty) are ignored. The group id is the child's pid, which
    /// is not reused while the child is unreaped or any member of its group
    /// lives.
    pub(super) fn signal(&self, sig: libc::c_int) {
        // SAFETY: killpg only sends a signal, to the group the child leads.
        unsafe {
            libc::killpg(self.pid, sig);
        }
    }

    pub(super) fn pid(&self) -> libc::pid_t {
        self.pid
    }

    /// Whether the child ended, without reaping it (WNOWAIT): while it is
    /// unreaped, its pid and the group id stay its own.
    pub(super) fn exited_unreaped(&self) -> io::Result<bool> {
        let id = libc::id_t::try_from(self.pid).map_err(|_| io::Error::other("negative pid"))?;
        loop {
            // SAFETY: siginfo_t is plain data for which all-zero is valid;
            // waitid writes only into it, and leaves si_pid zero when the
            // child has not ended.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // SAFETY: as above; the pid is our own unreaped child.
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    id,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if rc == 0 {
                // SAFETY: filled by a successful waitid.
                return Ok(unsafe { info.si_pid() } != 0);
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(self.wait_error(e));
            }
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.reaped();
    }
}
