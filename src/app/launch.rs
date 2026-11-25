//! From a finished draft to a child process plan: argv, working folder,
//! environment. The decision how to run it (hand over the terminal or show
//! the live run view) is screens::run_view::launch.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use super::ctx::{Ctx, ProgramLookup};
use super::draft::Draft;
use super::screen::Screen;
use crate::deepsec::{self, CommandId, FieldError, Kind};
use crate::run::{RunMode, RunPlan};
use crate::ui::clean::clean_line;
use crate::ui::text::width;
use crate::workspace::{self, RunPhase};

pub mod list;
pub use list::{ListFile, fit_names, sweep_lists, with_recipe_list};

/// Everything needed to start one deepsec command.
#[derive(Debug, Clone)]
pub struct LaunchPlan {
    pub draft: Draft,
    /// Arguments after the program name, with relative paths resolved.
    pub argv: Vec<OsString>,
    /// Folder the child runs in.
    pub cwd: PathBuf,
    /// The child process (Handoff mode; a run view switches to Monitored).
    pub run: RunPlan,
    /// deepsec plus the shell-quoted arguments, for display.
    pub command_line: String,
    /// The list file of a file-set recipe (`--files-from`): removed when
    /// the last copy of the plan drops, which the run view and the
    /// hand-over do once the child has exited or did not start.
    pub list: Option<std::sync::Arc<ListFile>>,
}

/// How the app should run a plan.
pub enum Launch {
    /// Restore the terminal and let deepsec have it until it ends.
    Handoff(Box<LaunchPlan>),
    /// Show this screen (the live run view); the stack becomes [Home, it].
    Screen(Box<dyn Screen>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchError {
    Invalid(Vec<FieldError>),
    NoWorkspace,
    ProgramMissing {
        command_line: String,
    },
    /// deepsec is reachable only through a relative or empty PATH entry
    /// (audit finding 1); problem names the entries and the fix.
    ProgramUnusable {
        problem: String,
        command_line: String,
    },
    /// The run id of a resume is live, foreign or unknown (review F7); the
    /// text says which and what to do, already cleaned.
    RunBlocked(String),
    /// enrich: the git facts differ from those the user confirmed, or were
    /// not confirmed (review F3); cleaned text.
    GitChanged(String),
    /// A file-set recipe: the set differs from the one the Review showed.
    /// files is the set now (raw names, relative to the project root), for
    /// the Review to show.
    FilesChanged {
        added: usize,
        gone: usize,
        files: Vec<Vec<u8>>,
    },
    /// A file-set recipe cannot pass its list (empty, incomplete, not
    /// listable, not writable); cleaned text.
    ListRefused(String),
    /// The export recipe's folder holds files deepsec would delete, or
    /// cannot be made; cleaned text.
    FolderRefused(String),
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LaunchError::Invalid(errs) => {
                let msgs: Vec<_> = errs.iter().map(|e| e.message.as_str()).collect();
                write!(f, "Fix these first: {}", msgs.join(" "))
            }
            LaunchError::NoWorkspace => {
                write!(
                    f,
                    "This command needs a deepsec workspace, and none was found from the start folder."
                )
            }
            LaunchError::ProgramMissing { command_line } => write!(
                f,
                "deepsec is not on your PATH, so nothing was started. Command: {command_line}"
            ),
            LaunchError::ProgramUnusable {
                problem,
                command_line,
            } => write!(f, "{problem} Command: {command_line}"),
            LaunchError::RunBlocked(why)
            | LaunchError::GitChanged(why)
            | LaunchError::ListRefused(why)
            | LaunchError::FolderRefused(why) => f.write_str(why),
            LaunchError::FilesChanged { added, gone, files } => {
                let (fit, left_out) = fit_names(files.iter().map(Vec::as_slice));
                let n = |k: usize, one: &str, many: &str| {
                    format!("{k} {}", if k == 1 { one } else { many })
                };
                let mut s = format!(
                    "The files changed since the review: {} added, {} gone. Nothing was started. The review now shows the new list: {} to read",
                    n(*added, "file", "files"),
                    n(*gone, "file", "files"),
                    n(fit.len(), "file", "files"),
                );
                if left_out > 0 {
                    s.push_str(&format!(", {left_out} left out"));
                }
                s.push('.');
                f.write_str(&s)
            }
        }
    }
}

/// The folder the child runs in: the workspace folder for every command
/// that needs a workspace (review F8), else the start folder.
pub fn child_cwd(draft: &Draft, ctx: &Ctx) -> Result<PathBuf, LaunchError> {
    if draft.command.spec().needs_workspace {
        ctx.workspace
            .as_ref()
            .map(|w| w.dir.clone())
            .ok_or(LaunchError::NoWorkspace)
    } else {
        Ok(ctx.start_dir.clone())
    }
}

/// The draft with every relative path field made absolute against the start
/// folder, when the child runs somewhere else (review F8: relative --out).
pub fn resolve_paths(draft: &Draft, start_dir: &Path, cwd: &Path) -> Draft {
    let mut out = draft.clone();
    if start_dir == cwd {
        return out;
    }
    for field in draft.command.spec().fields {
        if field.kind != Kind::Path {
            continue;
        }
        if let Some(v) = out.values.get_mut(field.id)
            && !v.is_empty()
            && v != "-"
            && Path::new(v.as_str()).is_relative()
        {
            *v = start_dir.join(v.as_str()).display().to_string();
        }
    }
    out
}

/// Whether the command's project-id field takes the current project when
/// the user left it empty: a single-project field, not metrics (its
/// default is all projects) and not export (a list; empty means all).
pub fn fills_project(command: crate::deepsec::CommandId) -> bool {
    command != crate::deepsec::CommandId::Metrics
        && command
            .spec()
            .field("project-id")
            .is_some_and(|f| f.kind == Kind::Text(crate::deepsec::TextRule::ProjectId))
}

/// The draft as it is launched: with more than one project in the
/// workspace, a command whose project-id names one project gets the
/// current project unless the user set another value; with one project
/// nothing is added. Resolved at launch time, so a project chosen (or
/// loaded) after the form opened counts. Script mode adds nothing.
pub fn with_current_project(draft: &Draft, ctx: &Ctx) -> Draft {
    let mut out = draft.clone();
    if ctx.script.is_none()
        && ctx.projects.len() > 1
        && let Some(p) = &ctx.project
        && fills_project(draft.command)
        && !out.values.contains_key("project-id")
    {
        out.values.insert("project-id".into(), p.clone());
    }
    out
}

/// The project a draft runs on, as recap text: its project-id value, else
/// 'all projects' for commands whose empty field means all (metrics,
/// export), else the current project.
pub fn project_of(draft: &Draft, ctx: &Ctx) -> Option<String> {
    let d = with_current_project(draft, ctx);
    if let Some(v) = d.values.get("project-id") {
        return Some(v.clone());
    }
    if draft.command.spec().field("project-id").is_some() && !fills_project(draft.command) {
        return Some("all projects".into());
    }
    ctx.project.clone()
}

/// argv and folder exactly as the child will get them; the review screen
/// shows this. Script mode (--for) needs no workspace: the argv is the one
/// the selection prints (review F12), with paths as typed, and the folder
/// is the start folder.
pub fn resolve(draft: &Draft, ctx: &Ctx) -> Result<(Vec<OsString>, PathBuf), LaunchError> {
    if ctx.script.is_some() {
        let argv = draft.argv().map_err(LaunchError::Invalid)?;
        return Ok((argv, ctx.start_dir.clone()));
    }
    let draft = &with_current_project(draft, ctx);
    let cwd = child_cwd(draft, ctx)?;
    let resolved = resolve_paths(draft, &ctx.start_dir, &cwd);
    let argv = resolved.argv().map_err(LaunchError::Invalid)?;
    Ok((argv, cwd))
}

/// The command line as shown and copied: `deepsec` and every argument,
/// each one exactly (validation D1). See [shown_arg]; ascii is the theme's
/// ASCII mode.
pub fn command_line(argv: &[OsString], ascii: bool) -> String {
    command_tokens(argv, ascii).join(" ")
}

/// `deepsec` and each argument as [shown_arg] writes it; one token per
/// argument, so a display can break lines between arguments.
pub fn command_tokens(argv: &[OsString], ascii: bool) -> Vec<String> {
    std::iter::once("deepsec".to_string())
        .chain(argv.iter().map(|a| shown_arg(&a.to_string_lossy(), ascii)))
        .collect()
}

/// A character a terminal does not show as itself: C0, DEL, C1 and the
/// invisible format characters (bidi controls, zero-width ones, tags).
fn invisible(c: char) -> bool {
    let n = c as u32;
    n < 0x20
        || (0x7F..=0x9F).contains(&n)
        || matches!(
            n,
            0xAD | 0x061C
                | 0x180E
                | 0x200B..=0x200F
                | 0x2028..=0x202E
                | 0x2060..=0x2064
                | 0x2066..=0x206F
                | 0xFEFF
                | 0xFFF9..=0xFFFB
                | 0xE0000..=0xE007F
        )
}

/// One argument for display, byte for byte: a safe word bare, else POSIX
/// single quotes (deepsec::quote); an argument holding a character a
/// terminal cannot show (a tab, a newline, ESC, a bidi control) is written
/// in the `$'...'` form of bash, zsh and POSIX.1-2024 sh with `\t`, `\n`
/// or `\xHH` escapes (an invisible non-ASCII character as its UTF-8
/// bytes; also the byte after an ESC), so nothing is hidden or collapsed and
/// the copied line passes the same bytes in any locale (review F18; never
/// `\u`, which the shell reads in its locale). Spaces are kept as they are.
/// Shells without `$'...'` (dash, older sh) cannot read this form; the
/// Review says so where it shows or copies one ([needs_bash]).
///
/// In ASCII mode (DESIGN.md §3) an argument holding any non-ASCII
/// character takes the `$'...'` form too, and every non-ASCII character is
/// written as its UTF-8 bytes, `\xHH` each: the line stays exact and
/// ASCII, and a shell reads the bytes back whatever its locale (a `\u`
/// escape depends on the locale, a byte escape does not).
pub fn shown_arg(s: &str, ascii: bool) -> String {
    if !s.chars().any(invisible) && !(ascii && !s.is_ascii()) {
        return deepsec::quote(s).into_owned();
    }
    let mut out = String::from("$'");
    let mut after_esc = false;
    for c in s.chars() {
        // The byte after an ESC is written as \xHH too, so an escape
        // sequence shows as \x1B\x5B31m, never as a parameter text like
        // [31m that a cleaned string could leave (DESIGN.md §6).
        let esc_intro = after_esc && matches!(c, '[' | ']' | 'P' | 'X' | '^' | '_');
        after_esc = c == '\u{1b}';
        if esc_intro {
            out.push_str(&format!("\\x{:02X}", c as u32));
            continue;
        }
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x80 && invisible(c) => {
                out.push_str(&format!("\\x{:02X}", c as u32));
            }
            // Byte escapes only (review F18): a \u escape is read by the
            // shell in its locale, and under LC_ALL=C bash keeps it as text.
            c if (ascii && !c.is_ascii()) || invisible(c) => {
                for b in c.encode_utf8(&mut [0u8; 4]).bytes() {
                    out.push_str(&format!("\\x{b:02X}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// Whether the shown command line holds an argument in the `$'...'` form
/// ([shown_arg]), which bash and zsh read but dash and older sh do not
/// (review F18).
pub fn needs_bash(argv: &[OsString], ascii: bool) -> bool {
    command_tokens(argv, ascii)
        .iter()
        .any(|t| t.starts_with("$'"))
}

/// What the context line adds where a `$'...'` form is on screen or copied.
pub const NEEDS_BASH: &str = "The $'...' form in the command line needs bash or zsh.";

/// The command line in rows of at most cells: arguments joined by one
/// space, a line break only between two arguments; an argument longer than
/// a row is broken with broken (`↩`) at the end of each piece. Rows after
/// the first start with indent spaces. White space inside an argument is
/// never changed (validation D1). ascii as in [shown_arg].
pub fn command_rows(
    argv: &[OsString],
    cells: usize,
    indent: usize,
    broken: &str,
    ascii: bool,
) -> Vec<String> {
    let bw = width(broken);
    let cells = cells.max(indent + bw + 1);
    let mut rows: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut used = 0usize;
    let limit = |rows: &Vec<String>| {
        if rows.is_empty() {
            cells
        } else {
            cells - indent
        }
    };
    let flush = |rows: &mut Vec<String>, line: &mut String| {
        let lead = if rows.is_empty() { 0 } else { indent };
        rows.push(format!("{}{}", " ".repeat(lead), std::mem::take(line)));
    };
    for token in command_tokens(argv, ascii) {
        let tw = width(&token);
        let sep = usize::from(used > 0);
        if used + sep + tw <= limit(&rows) {
            if sep == 1 {
                line.push(' ');
            }
            line.push_str(&token);
            used += sep + tw;
            continue;
        }
        if used > 0 {
            flush(&mut rows, &mut line);
        }
        // Too long for a row: pieces that fill a row up to the glyph.
        let cw = |c: char| width(c.encode_utf8(&mut [0u8; 4]));
        let mut rest: &str = &token;
        while width(rest) > limit(&rows) {
            let room = limit(&rows) - bw;
            let mut end = 0;
            let mut w = 0;
            for (i, c) in rest.char_indices() {
                if w + cw(c) > room {
                    break;
                }
                w += cw(c);
                end = i + c.len_utf8();
            }
            if end == 0 {
                end = rest.chars().next().map_or(rest.len(), char::len_utf8);
            }
            line.push_str(&rest[..end]);
            line.push_str(broken);
            flush(&mut rows, &mut line);
            rest = &rest[end..];
        }
        line.push_str(rest);
        used = width(rest);
    }
    if used > 0 || rows.is_empty() {
        flush(&mut rows, &mut line);
    }
    rows
}

/// Whether config text may set an AI route: true unless it is shown free
/// of one ([crate::app::config_route], review F4).
pub fn sets_ai_route(text: &str) -> bool {
    !crate::app::config_route::shown_free(text)
}

/// The config file deepsec loads for the workspace: the one discovery
/// found, else the first deepsec.config.{ts,mjs,js,cjs} from the workspace
/// folder upwards (cli.mjs findConfigFile).
fn workspace_config_file(ctx: &Ctx) -> Option<PathBuf> {
    let ws = ctx.workspace.as_ref()?;
    if let Some(f) = &ws.config_file {
        return Some(f.clone());
    }
    ws.dir.ancestors().find_map(|d| {
        [
            "deepsec.config.ts",
            "deepsec.config.mjs",
            "deepsec.config.js",
            "deepsec.config.cjs",
        ]
        .iter()
        .map(|n| d.join(n))
        .find(|p| p.exists())
    })
}

/// The workspace config file when it may set an AI route (review F4): it
/// sets one, or deepsec-tui cannot show that it does not (an `ai` key in
/// any layout, a spread, an imported config, a file that cannot be read).
/// Then the route is decided by the workspace config: no provider pin, and
/// the Review names this file.
pub fn config_route_file(ctx: &Ctx) -> Option<PathBuf> {
    workspace_config_file(ctx).filter(|f| crate::app::config_route::file_may_set_route(f))
}

/// Whether deepsec-tui must leave the provider pin off: the value callers
/// pass to Draft::sync_provider_pin (the name is kept for them). True in
/// script mode (--for; review F17: the pin is for the interactive app only,
/// so a script prints what it printed before the pin existed), and when the
/// workspace config may set an AI route (review F4, [config_route_file]), which
/// deepsec applies to process and revalidate when neither --ai-api-key-env
/// nor --ai-base-url is given (applyConfiguredModelRoute, cli.mjs
/// 75472-75485).
pub fn config_sets_ai_route(ctx: &Ctx) -> bool {
    ctx.script.is_some() || config_route_file(ctx).is_some()
}

/// Whether the process that wrote a 'running' run record still runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunLife {
    /// The pid is alive and is a deepsec process (or /proc is missing and
    /// the pid is alive).
    Alive,
    /// No such process, or the pid now belongs to another program.
    Dead,
    /// Recorded on another host (raw name); this machine cannot check it.
    Elsewhere(String),
}

fn local_hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most buf.len() bytes into buf.
    let r = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if r != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..end].to_vec()).ok()
}

/// Whether the deepsec process that wrote a 'running' record still runs.
/// Shared by Past runs and the launch guard.
///
/// As deepsec's own lock check (cli.mjs isPidAlive): another host cannot be
/// checked; kill(pid, 0) failing with ESRCH means gone, any other result
/// means the pid exists. Where /proc exists (Linux) the pid must also be a
/// deepsec process, so a reused pid does not keep a dead run 'running'.
/// Without /proc (macOS) a live pid counts as alive.
pub fn run_life(pid: Option<u64>, hostname: Option<&str>) -> RunLife {
    if let Some(h) = hostname
        && let Some(local) = local_hostname()
        && h != local
    {
        return RunLife::Elsewhere(h.to_string());
    }
    let Some(pid) = pid else { return RunLife::Dead };
    // pid 0 or a value that is not a pid would signal a process group.
    let Ok(p) = libc::pid_t::try_from(pid) else {
        return RunLife::Dead;
    };
    if p <= 0 {
        return RunLife::Dead;
    }
    // SAFETY: signal 0 only checks that the process exists.
    let r = unsafe { libc::kill(p, 0) };
    if r != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
        return RunLife::Dead;
    }
    match std::fs::read(format!("/proc/{p}/cmdline")) {
        Ok(cmd) if cmd.windows(7).any(|w| w == b"deepsec") => RunLife::Alive,
        Ok(_) => RunLife::Dead,
        Err(_) if Path::new("/proc/self").exists() => RunLife::Dead,
        Err(_) => RunLife::Alive,
    }
}

/// Whether the run id of this command resumes work (review F15): process
/// and revalidate continue the run with that id. report's run id only
/// filters the results (Only this run), so it needs no run record, no
/// dead process and no ownership.
pub fn resumes_run(command: CommandId) -> bool {
    matches!(command, CommandId::Process | CommandId::Revalidate)
}

/// Exclusive ownership of one resumed run on this machine (review F7): an
/// advisory lock (`flock`) on a lock file under deepsec-tui's own config
/// folder (`<config>/locks/`, never inside the workspace), named after a
/// hash of the run folder's path and the run id. It is taken before the run
/// record is checked, so two launches cannot both pass the check, and it is
/// held until the child has exited: the app keeps it with the run view (or
/// the hand-over) and drops it once the child has ended
/// (App::release_holds). Every copy of deepsec-tui of this user uses the
/// same file, so a second launch of the same run is refused. The lock file
/// is never removed (removing it would let a new file get a second lock).
///
/// What it cannot cover: a deepsec started outside deepsec-tui (it does
/// not take this lock; a 'running' record with a live pid still refuses),
/// another user or machine, and a child that outlives deepsec-tui (the lock
/// ends with the process that holds it).
#[derive(Debug)]
pub struct RunLock {
    _file: std::fs::File,
    pub path: PathBuf,
}

/// Why a [RunLock] was not taken.
#[derive(Debug)]
pub enum LockError {
    /// Another launch holds it.
    Held,
    /// The lock file could not be opened or locked.
    Io(std::io::Error),
}

/// FNV-1a, 64 bits: a hash that is the same in every build and copy of the
/// tool (std's hasher may change between Rust versions).
fn fnv64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The lock file name for run in the run folder runs (its path as given;
/// canonical when it exists): `<hash of the path>-<run id>.lock`, the run
/// id as it is when it is a short plain word, else `h<hash>`.
pub fn lock_name(runs: &Path, run: &str) -> String {
    let real = std::fs::canonicalize(runs).unwrap_or_else(|_| runs.to_path_buf());
    let ws = fnv64(real.as_os_str().as_encoded_bytes());
    let plain = !run.is_empty()
        && run.len() <= 96
        && !run.starts_with('.')
        && run
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c));
    if plain {
        format!("{ws:016x}-{run}.lock")
    } else {
        format!("{ws:016x}-h{:016x}.lock", fnv64(run.as_bytes()))
    }
}

impl RunLock {
    /// Take the lock for run in the run folder runs, without waiting.
    pub fn take(config_dir: &Path, runs: &Path, run: &str) -> Result<RunLock, LockError> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        use std::os::unix::io::AsRawFd;
        let dir = config_dir.join("locks");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(LockError::Io)?;
        let path = dir.join(lock_name(runs, run));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .map_err(LockError::Io)?;
        loop {
            // SAFETY: flock on a descriptor this function owns.
            let r = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if r == 0 {
                return Ok(RunLock { _file: file, path });
            }
            let e = std::io::Error::last_os_error();
            match e.raw_os_error() {
                Some(libc::EINTR) => continue,
                Some(libc::EWOULDBLOCK) => return Err(LockError::Held),
                _ => return Err(LockError::Io(e)),
            }
        }
    }
}

/// The live-run guard at the launch boundary (review F7, F15): a process
/// or revalidate draft that carries a run id (typed, from a preset, or from
/// Past runs) starts only when this launch owns the run ([RunLock]), the
/// run is a run of the project on the command line, of the same command,
/// and is not going. draft is the draft as launched (with_current_project
/// applied). Returns the lock to hold until the child has exited; None when
/// the draft resumes nothing.
pub fn check_resume(draft: &Draft, ctx: &Ctx) -> Result<Option<RunLock>, LaunchError> {
    let Some(run) = draft.values.get("run-id") else {
        return Ok(None);
    };
    if !resumes_run(draft.command) {
        return Ok(None);
    }
    let a = ctx.theme.ascii;
    let r = clean_line(run, a);
    let blocked = |s: String| Err(LaunchError::RunBlocked(s));
    let ws = ctx.workspace.as_ref().ok_or(LaunchError::NoWorkspace)?;
    let project = match draft.values.get("project-id") {
        Some(p) => p.clone(),
        None if ctx.projects.len() == 1 => ctx.projects[0].id.clone(),
        None => {
            return blocked(format!(
                "Run {r} was not started: set the project it belongs to first."
            ));
        }
    };
    let pr = clean_line(&project, a);
    // deepsec's assertSafeSegment: the id is a file name in runs/.
    let unsafe_segment =
        |s: &str| s.is_empty() || s == "." || s == ".." || s.contains(['/', '\\', '\0']);
    if unsafe_segment(run) {
        return blocked(format!(
            "Run {r} was not started: deepsec cannot take this run id."
        ));
    }
    if unsafe_segment(&project) {
        return blocked(format!(
            "Run {r} was not started: deepsec cannot take the project id {pr}."
        ));
    }
    // Ownership first, then the record: two launches cannot both pass.
    let runs = ws.data_root.join(&project).join("runs");
    let config_dir = ctx.presets_dir().map_err(|e| {
        LaunchError::RunBlocked(format!(
            "Run {r} was not started: deepsec-tui has no config folder for its run lock ({}).",
            clean_line(&e.to_string(), a)
        ))
    })?;
    let lock = match RunLock::take(&config_dir, &runs, run) {
        Ok(l) => l,
        Err(LockError::Held) => {
            return blocked(format!(
                "Run {r} is already running from deepsec-tui (here or in another terminal), so nothing was started. Resume it once that run has ended."
            ));
        }
        Err(LockError::Io(e)) => {
            return blocked(format!(
                "Run {r} was not started: deepsec-tui could not take its run lock in {} ({}).",
                clean_line(&config_dir.join("locks").display().to_string(), a),
                clean_line(&e.to_string(), a)
            ));
        }
    };
    let list = match workspace::list_runs(ws, &project) {
        Ok(l) => l,
        Err(e) => {
            return blocked(format!(
                "Run {r} was not started: the runs of project {pr} cannot be read ({}).",
                clean_line(&e.to_string(), a)
            ));
        }
    };
    let Some(rec) = list.runs.iter().find(|x| &x.run_id == run) else {
        return blocked(format!(
            "Run {r} is not a run of project {pr}, so nothing was started. Pick the run in Past runs, or clear the run id."
        ));
    };
    if let Some(p) = &rec.project_id
        && p != &project
    {
        return blocked(format!(
            "Run {r} belongs to project {}, not {pr}, so nothing was started.",
            clean_line(p, a)
        ));
    }
    let name = draft.command.name();
    match rec.kind.as_ref().map(|k| k.as_str()) {
        Some(k) if k == name => {}
        Some(k) => {
            return blocked(format!(
                "Run {r} is a {} run, not a {name} run, so {name} cannot resume it and nothing was started.",
                clean_line(k, a)
            ));
        }
        None => {
            return blocked(format!(
                "Run {r} does not say which command made it, so {name} cannot resume it and nothing was started."
            ));
        }
    }
    if rec.phase == Some(RunPhase::Running) {
        match run_life(rec.pid, rec.hostname.as_deref()) {
            RunLife::Alive => {
                return blocked(format!(
                    "Run {r} is still going in another terminal, so nothing was started. Resume it once it stops."
                ));
            }
            RunLife::Elsewhere(h) => {
                return blocked(format!(
                    "Run {r} is recorded as running on {}; deepsec-tui cannot check that machine, so nothing was started. Resume it there.",
                    clean_line(&h, a)
                ));
            }
            RunLife::Dead => {}
        }
    }
    Ok(Some(lock))
}

/// enrich commits and pushes the data folder when it ends: the git facts
/// the user confirmed on the Review (draft.git) are read again now, and the
/// launch is refused when any differs (review F3). After this moment
/// nothing is guaranteed: deepsec pushes minutes later, when enrich has
/// finished, and the repository can change meanwhile (see
/// [crate::app::git_scope]).
fn check_git(draft: &Draft, ctx: &Ctx) -> Result<(), LaunchError> {
    if draft.command != CommandId::Enrich || ctx.script.is_some() {
        return Ok(());
    }
    let a = ctx.theme.ascii;
    let ws = ctx.workspace.as_ref().ok_or(LaunchError::NoWorkspace)?;
    let Some(confirmed) = &draft.git else {
        return Err(LaunchError::GitChanged(
            "enrich starts only from its review, after you typed push there. Nothing was started."
                .into(),
        ));
    };
    crate::app::git_scope::recheck(confirmed, &ws.data_root, &ws.dir, a)
        .map_err(|e| LaunchError::GitChanged(clean_line(&e, a).into_string()))
}

/// Whether a file name is one `export --format md-dir` writes for this
/// project: `<project>-<slug>-<10 hex>.md`, project and slug with every
/// character other than A-Z, a-z, 0-9 and '-' made '-' (findingFilename,
/// deepsec 2.3.16 cli.mjs 74296-74302).
pub fn export_file_name(name: &str, project: &str) -> bool {
    let safe: String = project
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let Some(rest) = name
        .strip_prefix(&format!("{safe}-"))
        .and_then(|r| r.strip_suffix(".md"))
    else {
        return false;
    };
    let Some((slug, hash)) = rest.rsplit_once('-') else {
        return false;
    };
    !slug.is_empty()
        && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && hash.len() == 10
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The export recipe's folder (DESIGN.md §8.6): created when missing;
/// refused when it holds anything but severity folders of markdown files
/// this export of this project wrote. `export --format md-dir` deletes
/// every `.md` file in `<out>/<SEVERITY>/` that the export does not write
/// (writeMdDir, cli.mjs 74316-74340, severities CRITICAL, HIGH, HIGH_BUG,
/// MEDIUM, BUG, LOW at 74148-74155), including another project's files.
/// A severity deepsec does not know gets its own folder (74343-74346), so
/// any folder named in capitals and '_' is taken as a severity folder.
fn check_export_folder(draft: &Draft, ctx: &Ctx, cwd: &Path) -> Result<(), LaunchError> {
    use crate::deepsec::recipe_ids;
    if ctx.script.is_some()
        || draft.recipe.as_ref().map(|r| r.id.as_str()) != Some(recipe_ids::EXPORT_MARKDOWN)
    {
        return Ok(());
    }
    let a = ctx.theme.ascii;
    let resolved = resolve_paths(draft, &ctx.start_dir, cwd);
    let Some(out) = resolved.values.get("out").filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    let dir = cwd.join(out);
    let shown = clean_line(&dir.display().to_string(), a);
    let refuse = |why: String| {
        Err(LaunchError::FolderRefused(
            clean_line(&why, a).into_string(),
        ))
    };
    let project = draft.values.get("project-id").cloned().unwrap_or_default();
    match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return std::fs::create_dir_all(&dir).or_else(|e| {
                refuse(format!(
                    "The folder {shown} could not be made ({e}). Nothing was started."
                ))
            });
        }
        Err(e) => {
            return refuse(format!(
                "The folder {shown} cannot be read ({e}). Nothing was started."
            ));
        }
        Ok(m) if !m.is_dir() => {
            return refuse(format!("{shown} is not a folder. Nothing was started."));
        }
        Ok(_) => {}
    }
    let foreign = |what: &str| {
        refuse(format!(
            "The folder {shown} holds {what}. The export deletes markdown files there that it does not write, so it runs only in a folder of its own. Choose an empty or new folder. Nothing was started."
        ))
    };
    let entries =
        |d: &Path| -> std::io::Result<Vec<std::fs::DirEntry>> { std::fs::read_dir(d)?.collect() };
    let top = match entries(&dir) {
        Ok(e) => e,
        Err(e) => {
            return refuse(format!(
                "The folder {shown} cannot be read ({e}). Nothing was started."
            ));
        }
    };
    for e in top {
        let name = e.file_name().to_string_lossy().into_owned();
        let sev = !name.is_empty() && name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
        if !sev || !e.file_type().is_ok_and(|t| t.is_dir()) {
            return foreign(&format!(
                "{} that the export did not write",
                clean_line(&name, a)
            ));
        }
        let inner = match entries(&e.path()) {
            Ok(i) => i,
            Err(err) => {
                return refuse(format!(
                    "The folder {shown} cannot be read ({err}). Nothing was started."
                ));
            }
        };
        for f in inner {
            let n = f.file_name().to_string_lossy().into_owned();
            if !f.file_type().is_ok_and(|t| t.is_file()) || !export_file_name(&n, &project) {
                return foreign(&format!(
                    "{}/{} that the export of project {} did not write",
                    clean_line(&name, a),
                    clean_line(&n, a),
                    clean_line(&project, a)
                ));
            }
        }
    }
    Ok(())
}

/// Build the plan. Fails when the form is invalid, the workspace is
/// missing, deepsec is not in an absolute PATH entry (looked up again
/// before every launch; the plan runs that absolute path), or the run id
/// of a resume is live, foreign, of another command, unknown or owned by
/// another launch. The second value is the run's lock ([RunLock]) for a
/// resume: the caller holds it until the child has exited.
pub fn prepare(draft: &Draft, ctx: &Ctx) -> Result<(LaunchPlan, Option<RunLock>), LaunchError> {
    let draft = &with_recipe_list(draft, ctx);
    let (argv, cwd) = resolve(draft, ctx)?;
    let line = command_line(&argv, ctx.theme.ascii);
    let program = match ctx.program_lookup() {
        ProgramLookup::Found(p) => p,
        ProgramLookup::Missing => {
            return Err(LaunchError::ProgramMissing { command_line: line });
        }
        other => {
            return Err(LaunchError::ProgramUnusable {
                problem: other.problem().unwrap_or_default(),
                command_line: line,
            });
        }
    };
    let launched = with_current_project(draft, ctx);
    check_git(&launched, ctx)?;
    let lock = check_resume(&launched, ctx)?;
    check_export_folder(&launched, ctx, &cwd)?;
    // Last: it writes the list file, which the plan then owns (a later
    // refusal drops it, and the file goes).
    let list = list::prepare_list(&launched, ctx)?.map(std::sync::Arc::new);
    list::clear_old_comment(&launched, ctx)?;
    let run = RunPlan::new(argv.clone(), cwd.clone(), RunMode::Handoff)
        .with_program(program.into_os_string())
        .with_agent_dir(&ctx.agent_dir);
    Ok((
        LaunchPlan {
            draft: launched,
            argv,
            cwd,
            run,
            command_line: line,
            list,
        },
        lock,
    ))
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use crate::deepsec::CommandId;
    use std::os::unix::fs::PermissionsExt;

    // Two spaces, a tab and a trailing space survive in
    // the shown command line, and the shell reads it back to the same argv (validation D1).
    #[test]
    fn command_line_keeps_every_byte_of_an_argument() {
        let v = "a  b\tc ";
        let argv: Vec<OsString> = vec!["process".into(), "--filter".into(), v.into()];
        let line = command_line(&argv, false);
        assert_eq!(line, "deepsec process --filter $'a  b\\tc '");
        let out = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!("printf '%s\\0' {}", &line["deepsec ".len()..]))
            .output()
            .unwrap();
        assert_eq!(out.stdout, b"process\0--filter\0a  b\tc \0");
        // Rows break only between arguments; the spaces inside stay.
        let rows = command_rows(&argv, 24, 2, "↩", false);
        assert_eq!(rows, ["deepsec process --filter", "  $'a  b\\tc '"]);
        // A long argument is broken with the glyph; joining the pieces gives it back.
        let long = format!("x{}y  z", "-".repeat(40));
        let rows = command_rows(&[long.clone().into()], 20, 2, "↩", false);
        assert!(rows.iter().all(|r| width(r) <= 20), "{rows:?}");
        let joined: String = rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let r = if i == 0 { &r[..] } else { &r[2..] };
                r.strip_suffix('↩').unwrap_or(r).to_string()
            })
            .collect();
        assert_eq!(joined, format!("deepsec '{long}'").replacen(' ', "", 1));
    }

    // An escape sequence shows as escaped bytes, not as a parameter text.
    #[test]
    fn escape_sequences_show_as_escaped_bytes() {
        assert_eq!(shown_arg("a\u{1b}[31mb", false), "$'a\\x1B\\x5B31mb'");
        assert_eq!(shown_arg("x\u{202e}y", false), "$'x\\xE2\\x80\\xAEy'");
        assert_eq!(shown_arg("it's", false), "'it'\\''s'");
    }

    // In every theme an invisible non-ASCII character is written
    // as its UTF-8 bytes (\xHH), never \u, so bash reads the line back to
    // the same bytes in the C locale as in C.UTF-8. Visible non-ASCII text
    // stays as it is in Unicode mode (review F18).
    #[test]
    fn shown_command_reads_back_in_every_locale() {
        let arg = "x\u{202e}y \u{200b}z\u{e0041}\u{1b}[1m na\u{ef}ve";
        for ascii in [false, true] {
            let shown = shown_arg(arg, ascii);
            assert!(!shown.contains("\\u") && !shown.contains("\\U"), "{shown}");
            assert!(shown.contains("\\xE2\\x80\\xAE"), "{shown}");
            assert_eq!(shown.contains("na\u{ef}ve"), !ascii, "{shown}");
            for locale in ["C", "C.UTF-8"] {
                let out = std::process::Command::new("bash")
                    .env("LC_ALL", locale)
                    .arg("-c")
                    .arg(format!("printf '%s' {shown}"))
                    .output()
                    .unwrap();
                assert_eq!(out.stdout, arg.as_bytes(), "{locale} {ascii}: {shown}");
            }
        }
    }

    // DESIGN.md §3 ASCII mode: an argument with non-ASCII characters is shown
    // as `$'...'` with one \xHH escape per UTF-8 byte, so the line is ASCII,
    // and bash reads it back to the same bytes, also in the C locale.
    #[test]
    fn ascii_mode_shows_non_ascii_as_byte_escapes() {
        let model = "north-na\u{ef}ve-\u{65e5}\u{672c}/m\u{301}'s \u{202e}x\t\u{1F600}";
        let shown = shown_arg(model, true);
        assert!(shown.is_ascii(), "{shown}");
        assert_eq!(
            shown,
            "$'north-na\\xC3\\xAFve-\\xE6\\x97\\xA5\\xE6\\x9C\\xAC/m\\xCC\\x81\\'s \\xE2\\x80\\xAEx\\t\\xF0\\x9F\\x98\\x80'"
        );
        // Plain ASCII keeps the POSIX form; Unicode mode keeps the characters.
        assert_eq!(shown_arg("src/a b", true), "'src/a b'");
        assert_eq!(shown_arg("na\u{ef}ve", false), "'na\u{ef}ve'");
        let argv: Vec<OsString> = vec!["process".into(), "--model".into(), model.into()];
        let line = command_line(&argv, true);
        assert!(line.is_ascii(), "{line}");
        for locale in ["C", "C.UTF-8"] {
            let out = std::process::Command::new("bash")
                .env("LC_ALL", locale)
                .arg("-c")
                .arg(format!("printf '%s\\0' {}", &line["deepsec ".len()..]))
                .output()
                .unwrap();
            let mut want = b"process\0--model\0".to_vec();
            want.extend_from_slice(model.as_bytes());
            want.push(0);
            assert_eq!(out.stdout, want, "{locale}");
        }
        let rows = command_rows(&argv, 30, 2, "\\", true);
        assert!(
            rows.iter().all(|r| r.is_ascii() && width(r) <= 30),
            "{rows:?}"
        );
    }

    fn exe(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A workspace with project web-store and one process run record.
    fn ctx_with_run(
        run: &str,
        phase: &str,
        pid: u32,
        project_in_record: &str,
    ) -> (tempfile::TempDir, Ctx) {
        ctx_with_kind(run, phase, pid, project_in_record, "process")
    }

    /// A workspace with project web-store and one run record of kind.
    fn ctx_with_kind(
        run: &str,
        phase: &str,
        pid: u32,
        project_in_record: &str,
        kind: &str,
    ) -> (tempfile::TempDir, Ctx) {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let ws = root.join(".deepsec");
        std::fs::create_dir_all(ws.join("data/web-store/runs")).unwrap();
        std::fs::write(ws.join("deepsec.config.ts"), "export default {};").unwrap();
        std::fs::write(
            ws.join(format!("data/web-store/runs/{run}.json")),
            format!(
                r#"{{"runId":"{run}","projectId":"{project_in_record}","type":"{kind}","phase":"{phase}","createdAt":"2026-01-01T00:00:00.000Z","pid":{pid},"stats":{{}}}}"#
            ),
        )
        .unwrap();
        exe(&root.join("bin/deepsec"));
        let mut ctx = Ctx::for_tests();
        ctx.start_dir = root.clone();
        ctx.workspace = workspace::discover_with_data_root(&root, None).ok();
        ctx.path_env = Some(root.join("bin").into_os_string());
        (tmp, ctx)
    }

    fn resume(run: &str, project: &str) -> Draft {
        let mut d = Draft::new(CommandId::Process);
        d.values.insert("run-id".into(), run.into());
        d.values.insert("project-id".into(), project.into());
        d
    }

    // The plan starts the absolute path found in an
    // absolute PATH entry, never the bare name (audit finding 1).
    #[test]
    fn plan_runs_the_resolved_absolute_program() {
        let (tmp, ctx) = ctx_with_run("r1", "done", 1, "web-store");
        let (plan, _) = prepare(&Draft::new(CommandId::Scan), &ctx).unwrap();
        let want = std::fs::canonicalize(tmp.path())
            .unwrap()
            .join("bin/deepsec");
        assert_eq!(PathBuf::from(&plan.run.program), want);
        let mut rel = ctx;
        rel.path_env = Some(".".into());
        exe(&rel.workspace.as_ref().unwrap().dir.join("deepsec"));
        match prepare(&Draft::new(CommandId::Scan), &rel) {
            Err(LaunchError::ProgramUnusable { problem, .. }) => {
                assert!(problem.contains("relative entry ."), "{problem}")
            }
            other => panic!("{other:?}"),
        }
    }

    // A typed, preset or stale run id of a live, foreign or
    // unknown run blocks the launch; a dead one may resume (review F7).
    #[test]
    fn launch_guard_blocks_live_foreign_and_unknown_runs() {
        // The test binary's own pid is alive and its name holds "deepsec".
        let me = std::process::id();
        let (_t, ctx) = ctx_with_run("live1", "running", me, "web-store");
        let e = prepare(&resume("live1", "web-store"), &ctx).unwrap_err();
        assert!(e.to_string().contains("still going"), "{e}");
        let e = prepare(&resume("other", "web-store"), &ctx).unwrap_err();
        assert!(
            e.to_string().contains("not a run of project web-store"),
            "{e}"
        );
        let (_t, ctx) = ctx_with_run("f1", "error", 1, "api");
        let e = prepare(&resume("f1", "web-store"), &ctx).unwrap_err();
        assert!(e.to_string().contains("belongs to project api"), "{e}");
        let (_t, ctx) = ctx_with_run("dead1", "running", 0, "web-store");
        assert!(prepare(&resume("dead1", "web-store"), &ctx).is_ok());
    }

    // Report's run id only filters (Only this run); a missing,
    // live or foreign run record does not block it, and it takes no lock (review F15).
    #[test]
    fn report_run_id_is_not_a_resume() {
        let me = std::process::id();
        let (_t, ctx) = ctx_with_run("live1", "running", me, "web-store");
        for run in ["live1", "missing"] {
            let mut d = Draft::new(CommandId::Report);
            d.values.insert("run-id".into(), run.into());
            d.values.insert("project-id".into(), "web-store".into());
            let (_, lock) = prepare(&d, &ctx).unwrap_or_else(|e| panic!("{run}: {e}"));
            assert!(lock.is_none());
        }
    }

    // A resume checks the run's kind against the command (review F7).
    #[test]
    fn resume_needs_a_run_of_the_same_command() {
        let (_t, ctx) = ctx_with_kind("r1", "error", 1, "web-store", "revalidate");
        let e = prepare(&resume("r1", "web-store"), &ctx).unwrap_err();
        assert!(e.to_string().contains("not a process run"), "{e}");
        let mut d = resume("r1", "web-store");
        d.command = CommandId::Revalidate;
        assert!(eventually_ok(&d, &ctx).1.is_some());
        let (_t, ctx) = ctx_with_kind("s1", "error", 1, "web-store", "scan");
        let e = prepare(&resume("s1", "web-store"), &ctx).unwrap_err();
        assert!(e.to_string().contains("a scan run"), "{e}");
    }

    // A resume owns its run for as long as the lock is held. A
    // failed run (phase error, whose record deepsec does not update when it
    // resumes) cannot be resumed a second time meanwhile, from this or any
    // other copy of the tool (a separate open of the same lock file, as
    // another process makes); once the lock is gone it can (review F7).
    #[test]
    fn a_resumed_run_is_owned_until_the_lock_is_dropped() {
        let (_t, ctx) = ctx_with_run("f1", "error", 1, "web-store");
        let (_, lock) = prepare(&resume("f1", "web-store"), &ctx).unwrap();
        let lock = lock.expect("a resume takes the run lock");
        // The lock file is in deepsec-tui's config folder, not the workspace.
        assert!(
            lock.path
                .starts_with(ctx.presets_dir().unwrap().join("locks"))
        );
        let ws = &ctx.workspace.as_ref().unwrap().dir;
        assert!(!lock.path.starts_with(ws));
        let e = prepare(&resume("f1", "web-store"), &ctx).unwrap_err();
        assert!(
            e.to_string().contains("already running from deepsec-tui"),
            "{e}"
        );
        // Another process: flock on the same file from a shell.
        let busy = std::process::Command::new("flock")
            .args(["-n", "-E", "7"])
            .arg(&lock.path)
            .arg("true")
            .status();
        if let Ok(s) = busy {
            assert_eq!(s.code(), Some(7), "another process got the run lock");
        }
        drop(lock);
        assert!(eventually_ok(&resume("f1", "web-store"), &ctx).1.is_some());
    }

    /// prepare once a dropped lock is free. A child that another test
    /// thread forks shares the lock's open file until its exec closes it
    /// (O_CLOEXEC), so the lock can outlive the drop by that moment.
    pub(crate) fn eventually_ok(d: &Draft, ctx: &Ctx) -> (LaunchPlan, Option<RunLock>) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match prepare(d, ctx) {
                Ok(p) => return p,
                Err(e) if std::time::Instant::now() > end => panic!("{e}"),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
    }

    // Lock names: the same run folder and id give the same name; another
    // id or folder another; an id that is not a plain word is hashed.
    #[test]
    fn lock_names_are_stable_and_safe() {
        let a = lock_name(Path::new("/nonexistent/data/p/runs"), "2026-01-01_x");
        assert_eq!(
            a,
            lock_name(Path::new("/nonexistent/data/p/runs"), "2026-01-01_x")
        );
        assert!(a.ends_with("-2026-01-01_x.lock"), "{a}");
        assert_ne!(
            a,
            lock_name(Path::new("/nonexistent/data/q/runs"), "2026-01-01_x")
        );
        let odd = lock_name(Path::new("/x"), "a b/../c");
        assert!(!odd.contains(['/', ' ']), "{odd}");
        assert_ne!(odd, lock_name(Path::new("/x"), "a b/../d"));
    }

    // Script mode resolves without a workspace, to the argv
    // the selection prints (review F12).
    #[test]
    fn script_mode_resolves_without_a_workspace() {
        let mut ctx = Ctx::for_tests();
        ctx.script = Some(crate::cli::Format::Deepsec);
        let mut d = Draft::new(CommandId::Export);
        d.values.insert("out".into(), "rel/out.json".into());
        let (argv, _) = resolve(&d, &ctx).unwrap();
        assert_eq!(argv, d.argv().unwrap());
    }
}
