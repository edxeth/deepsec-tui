//! Terminal lifecycle in one place: raw mode and the alternate screen are
//! restored on every exit path (drop, error, panic, SIGTERM, SIGHUP,
//! SIGINT). The interface is drawn on stderr so stdout stays free.

use std::io::{self, Stderr, stderr};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, DisableFocusChange, EnableFocusChange};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::app::draft::Draft;
use crate::app::{App, Outcome};
use crate::run::{ExitOutcome, RunControl, STOP_GRACE, StdoutCopy};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static PENDING_SIGNAL: AtomicI32 = AtomicI32::new(0);
/// Set while a hand-over child owns the terminal; the watchdog leaves the
/// signal to the hand-over code then.
static HANDING_OVER: AtomicBool = AtomicBool::new(false);

/// Best-effort restore, safe to call more than once.
pub fn restore() {
    if ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = execute!(stderr(), DisableFocusChange, LeaveAlternateScreen, Show);
        let _ = disable_raw_mode();
    }
}

/// Owns the terminal setup; every step done is undone on drop, even when a
/// later step failed.
///
/// The Terminal is never dropped by ratatui at exit: its drop shows the
/// cursor and, when that write fails (the terminal went away), reports it
/// with eprintln, which panics on the same failed write. restore() shows
/// the cursor instead.
pub struct Tui {
    terminal: ManuallyDrop<Terminal<CrosstermBackend<Stderr>>>,
}

impl Tui {
    pub fn enter() -> io::Result<Tui> {
        install_panic_hook();
        install_signal_handlers();
        start_watchdog();
        enable_raw_mode()?;
        ACTIVE.store(true, Ordering::SeqCst);
        // Focus reports: Home reads its facts again when the terminal
        // regains focus (terminals that do not report it ignore this).
        if let Err(e) = execute!(stderr(), EnterAlternateScreen, Hide, EnableFocusChange) {
            restore();
            return Err(e);
        }
        match Terminal::new(CrosstermBackend::new(stderr())) {
            Ok(terminal) => Ok(Tui {
                terminal: ManuallyDrop::new(terminal),
            }),
            Err(e) => {
                restore();
                Err(e)
            }
        }
    }

    /// Give the terminal to a child.
    pub fn suspend(&mut self) {
        restore();
    }

    pub fn resume(&mut self) -> io::Result<()> {
        enable_raw_mode()?;
        ACTIVE.store(true, Ordering::SeqCst);
        execute!(
            stderr(),
            EnterAlternateScreen,
            Hide,
            EnableFocusChange,
            crossterm::terminal::Clear(crossterm::terminal::ClearType::All)
        )?;
        // A fresh Terminal redraws every cell. Terminal::clear asks for the
        // cursor position, and crossterm writes that query to stdout, which
        // can be a file or pipe (deepsec-tui > out): no answer, and the
        // resume failed after a hand-over (found by tests/pty.rs).
        let fresh = Terminal::new(CrosstermBackend::new(stderr()))?;
        let old = std::mem::replace(&mut self.terminal, ManuallyDrop::new(fresh));
        // The terminal is there again, so the old one can drop normally.
        drop(ManuallyDrop::into_inner(old));
        Ok(())
    }
}

impl Drop for Tui {
    fn drop(&mut self) {
        restore();
    }
}

fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            prev(info);
        }));
    });
}

extern "C" fn on_signal(sig: libc::c_int) {
    PENDING_SIGNAL.store(sig, Ordering::SeqCst);
}

fn install_signal_handlers() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        for sig in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            // SAFETY: the handler only stores into an atomic, which is
            // async-signal-safe; sa is fully initialised before use.
            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = on_signal as *const () as usize;
                sa.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut sa.sa_mask);
                libc::sigaction(sig, &sa, std::ptr::null_mut());
            }
        }
    });
}

/// Set while the event loop runs (the interface owns the terminal).
static LOOP_RUNNING: AtomicBool = AtomicBool::new(false);

/// Where a monitored child's stdout is copied besides the log
/// (stdout belongs to deepsec). Only while the event loop runs, and only
/// when the app's stdout is not a terminal (`deepsec-tui > out.json`): the
/// interface is drawn on stderr, and nothing may be written to a terminal
/// stdout while it is up, so there the bytes are only shown in the log.
pub fn child_stdout_copy() -> Option<StdoutCopy> {
    if !LOOP_RUNNING.load(Ordering::SeqCst) {
        return None;
    }
    // SAFETY: isatty only inspects the fd.
    if unsafe { libc::isatty(libc::STDOUT_FILENO) } == 1 {
        return None;
    }
    // A closed stdout leaves nowhere to copy to; the log still has it all.
    StdoutCopy::app_stdout().ok()
}

/// The fd the key events come from, for the watchdog (-1 before the
/// event loop starts).
static INPUT_FD: AtomicI32 = AtomicI32::new(-1);
/// Set once the event loop has begun an orderly exit.
static EXITING: AtomicBool = AtomicBool::new(false);

/// The last line of defence. crossterm reads a terminal that went away in
/// a loop that never returns (read gives 0 bytes forever), and a hang-up
/// can come between the event loop's own check and crossterm's read. When
/// a SIGTERM, SIGHUP or SIGINT stays pending, or the terminal stays gone,
/// for 1 s while no hand-over is going and the loop has not begun to exit,
/// the loop is stuck: end the monitored children, restore the terminal and
/// exit 128 + signal (SIGHUP for a terminal that went away) from here.
fn start_watchdog() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(|| {
            let mut since: Option<(i32, Instant)> = None;
            loop {
                std::thread::sleep(Duration::from_millis(100));
                let fd = INPUT_FD.load(Ordering::SeqCst);
                let sig = match PENDING_SIGNAL.load(Ordering::SeqCst) {
                    0 if fd >= 0 && !input_alive(fd, Duration::ZERO).unwrap_or(false) => {
                        libc::SIGHUP
                    }
                    s => s,
                };
                if sig == 0 || HANDING_OVER.load(Ordering::SeqCst) || EXITING.load(Ordering::SeqCst)
                {
                    since = None;
                    continue;
                }
                match since {
                    Some((s, at)) if s == sig => {
                        if at.elapsed() >= Duration::from_secs(1) {
                            end_watched_children();
                            restore();
                            report_leftovers();
                            std::process::exit(128 + sig);
                        }
                    }
                    _ => since = Some((sig, Instant::now())),
                }
            }
        });
    });
}

/// The terminal the key events come from: stdin when it is a terminal,
/// else /dev/tty (the same choice crossterm makes).
struct Input {
    fd: libc::c_int,
    _tty: Option<std::fs::File>,
}

impl Input {
    fn open() -> io::Result<Input> {
        use std::os::fd::AsRawFd;
        // SAFETY: isatty only inspects the fd.
        let input = if unsafe { libc::isatty(libc::STDIN_FILENO) } == 1 {
            Input {
                fd: libc::STDIN_FILENO,
                _tty: None,
            }
        } else {
            let tty = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty")?;
            Input {
                fd: tty.as_raw_fd(),
                _tty: Some(tty),
            }
        };
        INPUT_FD.store(input.fd, Ordering::SeqCst);
        Ok(input)
    }

    fn alive(&self, timeout: Duration) -> io::Result<bool> {
        input_alive(self.fd, timeout)
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        INPUT_FD.store(-1, Ordering::SeqCst);
    }
}

/// Wait up to timeout for input on fd. false when the terminal is gone: a
/// hang-up, an error, or end of input (readable with nothing to read).
/// crossterm is only asked for events once this said yes.
fn input_alive(fd: libc::c_int, timeout: Duration) -> io::Result<bool> {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let ms = libc::c_int::try_from(timeout.as_millis()).unwrap_or(libc::c_int::MAX);
    // SAFETY: one valid pollfd for the duration of the call.
    let n = unsafe { libc::poll(&mut pfd, 1, ms) };
    if n < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::Interrupted {
            Ok(true)
        } else {
            Err(e)
        };
    }
    if pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
        return Ok(false);
    }
    if pfd.revents & libc::POLLIN != 0 {
        let mut avail: libc::c_int = 0;
        // SAFETY: FIONREAD writes one int.
        let rc = unsafe { libc::ioctl(fd, libc::FIONREAD, &mut avail) };
        if rc == 0 && avail == 0 {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Copy text to the clipboard with OSC 52 (DESIGN.md §8.6 'c'). Written to
/// the terminal only while the interface owns it; some terminals ignore it.
pub fn copy_to_clipboard(text: &str) {
    if !ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    use std::io::Write;
    let mut err = stderr();
    let _ = write!(err, "\u{1b}]52;c;{}\u{07}", base64(text.as_bytes()));
    let _ = err.flush();
}

/// Standard base64 with padding.
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Monitored children that the app's own end (SIGTERM, SIGHUP, a lost
/// terminal, a terminal error) must end too.
static WATCHED: Mutex<Vec<(u64, RunControl)>> = Mutex::new(Vec::new());
static NEXT_WATCH: AtomicU64 = AtomicU64::new(1);

/// Keeps a monitored child on the list of children that end with the app.
/// Dropping it takes the child off the list (do that once the child has
/// ended).
#[derive(Debug)]
pub struct ChildWatch {
    id: u64,
}

impl Drop for ChildWatch {
    fn drop(&mut self) {
        let mut list = WATCHED.lock().unwrap_or_else(|p| p.into_inner());
        list.retain(|(id, _)| *id != self.id);
    }
}

/// The hook for the live run view (docs/SCREENS.md): call it with
/// `handle.control()` right after a monitored child started, and keep the
/// guard as long as the child runs. When the app gets SIGTERM or SIGHUP,
/// the event loop ends the child as the run view's stop does (see
/// [`end_watched_children`]), restores the terminal and exits with 128 +
/// the signal.
pub fn watch_child(control: RunControl) -> ChildWatch {
    let id = NEXT_WATCH.fetch_add(1, Ordering::SeqCst);
    WATCHED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push((id, control));
    ChildWatch { id }
}

/// What the app's end could not stop, said on stderr once the terminal
/// is restored ([report_leftovers]).
static LEFTOVERS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Ends every watched monitored child with the stop's sequence (DESIGN.md
/// §5 "Stopping a run", run::end_groups): SIGINT to its process group, so
/// deepsec writes its `error` mark, up to STOP_GRACE for the whole group
/// to end, then SIGKILL to what is left of it and a check that no member
/// runs. Not the app's own signal: deepsec answers SIGTERM as it answers
/// SIGINT and then, with the Pi agent, goes on with every remaining batch,
/// so a longer wait would only run (and pay for) more batches. What could
/// not be stopped is kept for [report_leftovers].
pub fn end_watched_children() {
    let list: Vec<RunControl> = WATCHED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .map(|(_, c)| c.clone())
        .collect();
    let (_, left) = crate::run::end_groups(&list, STOP_GRACE, false, &|| false);
    LEFTOVERS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .extend(left.iter().filter_map(crate::run::Leftover::words));
}

/// Keeps a sentence about what a stop could not end, for [report_leftovers]
/// (the run view's end when the app quits).
pub fn keep_leftover(words: String) {
    LEFTOVERS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(words);
}

/// Writes on stderr what [end_watched_children] could not stop. Call it
/// after the terminal was restored.
pub fn report_leftovers() {
    let words = std::mem::take(&mut *LEFTOVERS.lock().unwrap_or_else(|p| p.into_inner()));
    for w in words {
        eprintln!("deepsec-tui: {w}");
    }
}

/// How long a hand-over child may take to end after the app passed it a
/// SIGTERM or SIGHUP, before it gets SIGKILL (as the run view's forced
/// stop, DESIGN.md §5).
const HANDOFF_GRACE: Duration = Duration::from_secs(5);

/// The line echoed on stderr when a child takes the terminal. The command
/// line can hold text from the Pi config or a preset, and the terminal is
/// in cooked mode here, so it is cleaned like every text on screen.
fn handoff_echo(glyph: &str, command_line: &str, ascii: bool) -> String {
    format!(
        "{glyph} {}",
        crate::ui::clean::clean_line(command_line, ascii)
    )
}

/// The hidden triggers of the pseudo-terminal tests (tests/pty.rs): true
/// when DEEPSEC_TUI_TEST_<name> is "1". Debug builds only.
#[cfg(debug_assertions)]
fn test_hook(name: &str) -> bool {
    std::env::var_os(format!("DEEPSEC_TUI_TEST_{name}")).is_some_and(|v| v == "1")
}

/// In a release build every test hook is the constant false: no variable is
/// read (the DEEPSEC_TUI_TEST_ prefix is not even in the binary), and the
/// code behind a hook is dead. The const assertion below fails the release
/// build if this ever reads the environment (a const fn cannot) or says
/// true.
#[cfg(not(debug_assertions))]
const fn test_hook(_name: &str) -> bool {
    false
}

#[cfg(not(debug_assertions))]
const _: () = assert!(!test_hook("STALL") && !test_hook("PANIC"));

/// A hidden trigger for the pseudo-terminal tests of the watchdog: with
/// the STALL hook the event loop stops for good where it would begin an
/// orderly exit after a signal or a hang-up, as when crossterm spins in
/// its read and never comes back. Only the watchdog can end the app then.
fn test_stall() {
    if test_hook("STALL") {
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
}

/// How the interactive session ended.
pub enum Exit {
    Code(i32),
    Print(Box<Draft>),
    Signal(i32),
}

/// The event loop: draw, read keys (polled, so a handoff never races a
/// reader thread for stdin), deliver background results, tick. When the
/// terminal goes away (hang-up, end of input) the loop ends as after a
/// SIGHUP; on a terminal error it ends the monitored children first.
pub fn run(app: App) -> io::Result<Exit> {
    LOOP_RUNNING.store(true, Ordering::SeqCst);
    let result = event_loop(app);
    LOOP_RUNNING.store(false, Ordering::SeqCst);
    EXITING.store(true, Ordering::SeqCst);
    if result.is_err() {
        end_watched_children();
    }
    report_leftovers();
    result
}

fn event_loop(mut app: App) -> io::Result<Exit> {
    let mut tui = Tui::enter()?;
    let input = Input::open()?;
    let size = tui.terminal.size()?;
    app.ctx.size = (size.width, size.height);
    let mut last_tick = Instant::now();
    loop {
        // The test stall keeps the signal pending, as crossterm's read did.
        if PENDING_SIGNAL.load(Ordering::SeqCst) != 0 {
            test_stall();
        }
        let sig = PENDING_SIGNAL.swap(0, Ordering::SeqCst);
        if sig != 0 {
            // End a monitored child as the stop does, then restore (Tui
            // drop) and exit.
            EXITING.store(true, Ordering::SeqCst);
            end_watched_children();
            return Ok(Exit::Signal(sig));
        }
        let hang_up = || {
            test_stall();
            EXITING.store(true, Ordering::SeqCst);
            end_watched_children();
            Ok(Exit::Signal(libc::SIGHUP))
        };
        if !input.alive(Duration::ZERO)? {
            return hang_up();
        }
        if let Err(e) = tui.terminal.draw(|f| app.draw(f)) {
            // A terminal that went away between the check and the draw.
            return if input.alive(Duration::ZERO).unwrap_or(false) {
                Err(e)
            } else {
                hang_up()
            };
        }
        // A hidden trigger for the pseudo-terminal test of the panic
        // restore (tests/pty.rs). Debug builds only (see test_hook).
        if test_hook("PANIC") {
            panic!("test panic (test hook PANIC)");
        }
        // Wait here rather than in crossterm (see Input::alive); crossterm
        // then only takes what is already there, resize events included.
        // A waiting enter (App::tick_held) shortens the wait.
        let wait = app
            .held_wait(Instant::now())
            .map_or(Duration::from_millis(50), |d| {
                d.min(Duration::from_millis(50))
            });
        if !input.alive(wait)? {
            continue;
        }
        // A terminal that went away between the check and crossterm's read
        // gives an error there (EIO on a pty whose other side closed): that
        // is a hang-up too, not a terminal error.
        let event = match event::poll(Duration::ZERO).and_then(|ready| {
            if ready {
                event::read().map(Some)
            } else {
                Ok(None)
            }
        }) {
            Ok(e) => e,
            Err(e) if input.alive(Duration::ZERO).unwrap_or(false) => return Err(e),
            Err(_) => return hang_up(),
        };
        let mut outcome = match event {
            Some(ev) => app.handle_event(ev),
            None => match app.tick_held(Instant::now()) {
                Outcome::Continue => app.poll_jobs(),
                other => other,
            },
        };
        if matches!(outcome, Outcome::Continue) && last_tick.elapsed() >= Duration::from_millis(250)
        {
            last_tick = Instant::now();
            outcome = app.tick();
        }
        match outcome {
            Outcome::Continue => {}
            Outcome::Quit(code) => return Ok(Exit::Code(code)),
            Outcome::Print(d) => return Ok(Exit::Print(d)),
            Outcome::Handoff(plan) => {
                if PENDING_SIGNAL.load(Ordering::SeqCst) != 0 {
                    // A signal came while the key was handled: end the app
                    // at the top of the loop instead of starting deepsec.
                    continue;
                }
                tui.suspend();
                // stderr only: stdout belongs to deepsec. A
                // failed write (the terminal went away) is no reason to
                // panic, as eprintln would.
                {
                    use std::io::Write;
                    let line =
                        handoff_echo(app.ctx.theme.g.sel, &plan.command_line, app.ctx.theme.ascii);
                    let _ = writeln!(stderr(), "{line}");
                }
                HANDING_OVER.store(true, Ordering::SeqCst);
                // A SIGTERM or SIGHUP to the app goes on to the child's whole
                // process group (the child leads its own group, the
                // terminal's foreground group while it runs);
                // what is left of the group after HANDOFF_GRACE gets SIGKILL,
                // and the child is reaped.
                let stop = || match PENDING_SIGNAL.load(Ordering::SeqCst) {
                    s @ (libc::SIGTERM | libc::SIGHUP) => Some(s),
                    _ => None,
                };
                // A hand-over always gives the child the terminal, whatever
                // the plan's mode says. The whole launch plan (and any guard
                // it owns) lives in this arm until run_handoff_until has
                // returned, which is after the child was reaped; it drops
                // when the arm ends.
                let result: io::Result<ExitOutcome> =
                    plan.run.run_handoff_until(stop, HANDOFF_GRACE);
                // A SIGTERM or SIGHUP during the hand-over ends the app too,
                // without taking the terminal back.
                let sig = PENDING_SIGNAL.load(Ordering::SeqCst);
                HANDING_OVER.store(false, Ordering::SeqCst);
                if sig == libc::SIGTERM || sig == libc::SIGHUP {
                    PENDING_SIGNAL.store(0, Ordering::SeqCst);
                    return Ok(Exit::Signal(sig));
                }
                match app.after_handoff(&plan, result) {
                    Outcome::Quit(code) => return Ok(Exit::Code(code)),
                    _ => tui.resume()?,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The hand-over echo, printed while the terminal is
    // in cooked mode, carries no control characters from the command line
    // (OSC title and clipboard writes, CSI, C1, bidi overrides).
    #[test]
    fn handoff_echo_is_clean() {
        let hostile = "deepsec init --model 'evil\u{1b}]0;title\u{07}/m\u{1b}]52;c;QUJD\u{07}' \u{1b}[2J\u{9b}31m x\u{202E}y";
        let line = handoff_echo("›", hostile, false);
        assert!(
            !line
                .chars()
                .any(|c| c.is_control() || ('\u{202A}'..='\u{202E}').contains(&c)),
            "{line:?}"
        );
        assert!(line.starts_with("› deepsec init --model 'evil"), "{line:?}");
    }

    // DESIGN.md §8.6: c copies the command line with OSC 52 (base64 payload).
    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"deepsec scan"), "ZGVlcHNlYyBzY2Fu");
    }
}
