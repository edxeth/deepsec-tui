//! Live run view (DESIGN.md §8.7, §8.11, §9 "Run end states").
//!
//! The line-printing commands run here in RunMode::Monitored: the child has
//! its own process group, its stdout and stderr lines arrive as RunEvents
//! through a background job (stdout is also copied to a redirected app
//! stdout, see tui::child_stdout_copy), and a second job reads the run's records from disk for
//! the counts the output cannot give (findings by severity, cost). The
//! screen owns the child: leaving the app ends it (Drop), so no run is left
//! behind.

mod draw;
mod model;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime};

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use self::model::{End, Facts, Log, LogLine, StopReq};
use crate::app::ctx::Ctx;
use crate::app::keys::{KeyId, Nav, is_ctrl_c, nav};
use crate::app::launch::{Launch, LaunchPlan};
use crate::app::screen::{Action, Msg, Screen};
use crate::app::screens::findings::FindingsScreen;
use crate::app::screens::review::ReviewScreen;
use crate::app::screens::runs::{Offer, Previous, Rerunner, stopped_offer};
use crate::deepsec::{CommandId, Values};
use crate::run::disk::{DiskEvent, DiskWatchConfig, DiskWatcher};
use crate::run::{ExitOutcome, Progress, RunControl, RunEvent, RunMode, STOP_GRACE, Started};
use crate::ui::clean::clean_line;
use crate::ui::widgets::context_parts;
use crate::workspace::{RunKind, RunScope};

/// How often the disk records are read.
const DISK_INTERVAL: Duration = Duration::from_millis(500);
/// Polls of the disk records after the child ended (its last writes).
const DISK_FINAL_POLLS: u32 = 2;

/// Messages of the background jobs.
enum RunMsg {
    Run(RunEvent),
    Disk(DiskEvent),
    /// The stop's SIGKILL was sent (deepsec did not end on the SIGINT).
    Killed,
    /// What the stop could not end (run::Leftover::words).
    Left(String),
}

/// What on_enter starts.
struct Pending {
    plan: crate::run::RunPlan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StopDialog {
    /// Opened with q: the second button stops the run and quits.
    quit: bool,
    /// 0 = Keep running (safe, focused first), 1 = Stop.
    focus: u8,
}

/// Where the log is scrolled to: the top row as (line seq, rows of that
/// line above the box). anchor None = following the newest line.
#[derive(Clone, Copy, Debug, Default)]
struct LogView {
    anchor: Option<(u64, usize)>,
    /// Rows and cells of the log text in the last frame.
    height: usize,
    width: usize,
}

pub struct RunViewScreen {
    command: CommandId,
    draft: crate::app::draft::Draft,
    project: Option<String>,
    model: Option<String>,
    level: String,
    pending: Option<Pending>,
    /// The whole launch plan, kept alive until the child's exit was
    /// observed (or nothing was started): a value the plan owns (a guard
    /// such as a lock) must outlive the child. Dropped then.
    launch: Option<LaunchPlan>,
    control: Option<RunControl>,
    /// Keeps the child on the list that every exit of the app ends, also
    /// the watchdog's forced exit, which runs no destructor (src/tui.rs).
    /// Dropped once the child ended.
    watch: Option<crate::tui::ChildWatch>,
    started: Instant,
    started_wall: SystemTime,
    last_output: Instant,
    facts: Facts,
    log: Log,
    exit: Option<ExitOutcome>,
    stop: StopReq,
    quit_after: bool,
    dialog: Option<StopDialog>,
    view: LogView,
    cancel: Arc<AtomicBool>,
    /// Set by ctrl+c while stopping: SIGKILL now, without the rest of the grace.
    kill_now: Arc<AtomicBool>,
    kill_after: Duration,
    ascii: bool,
    /// Opens the new run r offers after a stop (shared with Past runs).
    rerun: Rerunner,
}

/// Phase of the run, derived from the state.
enum Phase {
    Running,
    Stopping,
    Ended(End),
}

impl RunViewScreen {
    /// Shown by launch() below once it returns Launch::Screen; the app then
    /// makes the stack [Home, this screen]. The child starts in on_enter.
    pub fn new(plan: LaunchPlan, ctx: &Ctx) -> Self {
        let ascii = ctx.theme.ascii;
        let draft = plan.draft.clone();
        let command = draft.command;
        // The same project text as the review recap: 'all projects' for
        // metrics and export without a project.
        let project = crate::app::launch::project_of(&draft, ctx);
        let model = draft
            .model_slug()
            .map(|m| clean_line(&m, ascii).into_string());
        let level = draft.thinking.map_or_else(
            || "deepsec default (xhigh)".to_string(),
            |t| t.as_str().to_string(),
        );
        let mut run = plan.run.clone();
        run.mode = RunMode::Monitored;
        let mut log = Log::new(model::LOG_LINES);
        log.push(LogLine::command(&plan.command_line, ascii));
        let now = Instant::now();
        RunViewScreen {
            command,
            draft,
            project,
            model,
            level,
            pending: Some(Pending { plan: run }),
            launch: Some(plan),
            control: None,
            watch: None,
            started: now,
            started_wall: SystemTime::now(),
            last_output: now,
            facts: Facts::new(now),
            log,
            exit: None,
            stop: StopReq::None,
            quit_after: false,
            dialog: None,
            view: LogView::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            kill_now: Arc::new(AtomicBool::new(false)),
            kill_after: STOP_GRACE,
            ascii,
            rerun: Rerunner::default(),
        }
    }

    /// Tests: whether the launch plan is still kept.
    #[cfg(test)]
    fn holds_launch_plan(&self) -> bool {
        self.launch.is_some()
    }

    /// Tests: a shorter wait before SIGKILL.
    #[cfg(test)]
    fn with_kill_after(mut self, d: Duration) -> Self {
        self.kill_after = d;
        self
    }

    /// process and revalidate print batch lines; the rest show no bar.
    fn batched(&self) -> bool {
        matches!(self.command, CommandId::Process | CommandId::Revalidate)
    }

    fn costs_money(&self) -> bool {
        self.command.spec().costs_money
    }

    /// What Past runs offers for a run of this kind that did not finish
    /// (runs::stopped_offer). The run view's own draft says what deepsec
    /// records: the command, and for process the file source. A run that
    /// ends here unfinished counts as failed (a scan is run again then).
    fn offer(&self) -> Offer {
        let (kind, scope, triage) = match self.command {
            CommandId::Process => (RunKind::Process, process_scope(&self.draft.values), false),
            CommandId::Revalidate => (RunKind::Revalidate, RunScope::Findings, false),
            // deepsec records a triage run as revalidate (cli.mjs 72428-72433).
            CommandId::Triage => (RunKind::Revalidate, RunScope::Findings, true),
            CommandId::Scan => (RunKind::Scan, RunScope::Full, false),
            _ => return Offer::Other,
        };
        stopped_offer(Some(&kind), &scope, triage, true)
    }

    /// What r opens after this run, for the words.
    fn again(&self) -> model::Again {
        match self.offer() {
            // A forced re-check checks findings with a verdict again
            // (cli.mjs 73127), and its re-run keeps --force.
            Offer::Rerun(_)
                if self.command == CommandId::Revalidate
                    && self.draft.values.contains_key("force") =>
            {
                model::Again::All
            }
            // A new-pass run keeps its pass (runs::rerun_process): a
            // number continues the pass, none reads every file again
            // (cli.mjs 72737-72748).
            Offer::Rerun(_) if self.command == CommandId::Process => {
                match self.draft.values.get("reinvestigate").map(|v| v.trim()) {
                    None => model::Again::Rest,
                    Some("") => model::Again::Every,
                    Some(n) => n.parse().map_or(model::Again::Rest, model::Again::Pass),
                }
            }
            Offer::Rerun(_) => model::Again::Rest,
            Offer::Check(r) => model::Again::Check(model::CheckAgain::of(&r)),
            _ => model::Again::Same,
        }
    }

    /// The end state of a run that was to write a pull-request comment
    /// (`--comment-out`): where it is, or that none was written. deepsec
    /// writes it only when the run found something and no batch failed
    /// (cli.mjs 79336-79364); the file counts only when it changed after
    /// the start (a name the app makes is new for each run, and a path the
    /// user chose may hold an older comment).
    fn comment_words(&self) -> Option<String> {
        let path = self
            .draft
            .values
            .get("comment-out")
            .filter(|v| !v.is_empty())?;
        let written = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t >= self.started_wall - Duration::from_secs(1));
        Some(if written {
            // One run reads at most 50 files of a check (review round 2
            // F18): its comment covers those.
            if self.draft.recipe_lists_files() {
                format!(
                    "Pull-request comment: {path}. It covers the files of this run only; a later run of the same check writes a new comment."
                )
            } else {
                format!("Pull-request comment: {path}")
            }
        } else {
            "No pull-request comment was written: deepsec writes one only when the run found something and no batch failed.".to_string()
        })
    }

    fn phase(&self) -> Phase {
        match self.exit {
            Some(exit) => Phase::Ended(model::classify(self.command, exit, self.stop, &self.facts)),
            None if self.stop == StopReq::None => Phase::Running,
            None => Phase::Stopping,
        }
    }

    fn sentences(&self) -> model::SentenceCtx<'_> {
        model::SentenceCtx {
            command: self.command,
            batched: self.batched(),
            costs_money: self.costs_money(),
            again: self.again(),
            facts: &self.facts,
        }
    }

    /// The exit code of deepsec-tui when the user quits after the run:
    /// deepsec's own status (128 + signal for a signal death).
    fn quit_code(&self) -> i32 {
        match self.exit {
            Some(e) => model::quit_code_after(e.status_code(), self.facts.copy.as_ref()),
            None => crate::app::QUIT_CODE,
        }
    }

    fn start(&mut self, ctx: &Ctx) -> Action {
        let Some(p) = self.pending.take() else {
            return Action::None;
        };
        self.started = Instant::now();
        self.started_wall = SystemTime::now();
        self.last_output = self.started;
        self.facts = Facts::new(self.started);
        let mut plan = p.plan;
        if let Some(copy) = crate::tui::child_stdout_copy() {
            plan = plan.with_stdout_copy(copy);
        }
        let handle = match plan.start() {
            Ok(Started::Running(h)) => h,
            Ok(Started::Finished(exit)) => {
                self.exit = Some(exit);
                self.launch = None;
                return Action::None;
            }
            Err(e) => {
                // Nothing runs: the plan has nothing left to guard.
                self.launch = None;
                // DESIGN.md §8.11 Launch failure: nothing ran. The run view
                // sits on top of the wizard while it starts, so popping it
                // leaves the user on the Review they came from (command line
                // on top) with the reason on the context line.
                let reason = clean_line(&e.to_string(), self.ascii).into_string();
                let reason = reason.trim_end_matches('.');
                return Action::Batch(vec![
                    Action::Pop,
                    Action::err(format!("Could not start deepsec: {reason}.")),
                ]);
            }
        };
        let mut handle = handle;
        let (_tx, dummy) = mpsc::channel();
        let events: Receiver<RunEvent> = std::mem::replace(&mut handle.events, dummy);
        let control = handle.control();
        self.watch = Some(crate::tui::watch_child(control.clone()));
        self.control = Some(control.clone());
        let mut actions = vec![Action::spawn(move |rep| {
            while let Ok(ev) = events.recv() {
                if !rep.send(RunMsg::Run(ev)) {
                    break;
                }
            }
        })];
        if let Some(cfg) = self.disk_config(ctx, control.pid()) {
            let cancel = Arc::clone(&self.cancel);
            actions.push(Action::spawn(move |rep| {
                watch_disk(cfg, &control, &cancel, &rep);
            }));
        }
        Action::Batch(actions)
    }

    /// The disk watcher for batch commands with a known project. For a
    /// resume (a run id typed in the settings) its counts and cost are
    /// those of this resume (see DiskWatchConfig::resume_run_id).
    fn disk_config(&self, ctx: &Ctx, pid: u32) -> Option<DiskWatchConfig> {
        if !self.batched() {
            return None;
        }
        let ws = ctx.workspace.as_ref()?;
        let project = self.project.as_ref()?;
        ws.project_data_dir(project).ok()?;
        Some(DiskWatchConfig {
            data_root: ws.data_root.clone(),
            project_id: project.clone(),
            pid,
            not_before: self.started_wall,
            interval: DISK_INTERVAL,
            // A resume is watched from its run id (deepsec
            // keeps the old record and pid); a fresh run by the pid (review F20).
            resume_run_id: self
                .draft
                .values
                .get("run-id")
                .map(|id| id.trim().to_string())
                .filter(|id| !id.is_empty()),
        })
    }

    fn on_run_event(&mut self, ev: RunEvent) -> Action {
        let now = Instant::now();
        self.facts.apply(&ev, now, self.ascii);
        match ev {
            RunEvent::Line(l) => {
                self.last_output = now;
                let line = LogLine::from_output(&l.text, self.ascii);
                if line.gutter == model::Gutter::Err {
                    self.facts.last_error = Some(line.text.clone());
                }
                self.log.push(line);
            }
            RunEvent::Progress(p) => {
                let gutter = match p {
                    Progress::BatchFailed { .. }
                    | Progress::AgentError { .. }
                    | Progress::Fatal { .. }
                    | Progress::QuotaExhausted { .. }
                    | Progress::BatchesErrored { .. } => Some(model::Gutter::Err),
                    Progress::BatchFinished { .. } | Progress::AgentFinished { .. } => {
                        Some(model::Gutter::Ok)
                    }
                    Progress::Retry { .. } => Some(model::Gutter::Warn),
                    _ => None,
                };
                // The Progress event follows the Line event of the same line.
                if let (Some(g), Some(last)) = (gutter, self.log.last_mut()) {
                    last.gutter = g;
                    if g == model::Gutter::Err && !matches!(p, Progress::BatchesErrored { .. }) {
                        self.facts.last_error = Some(last.text.clone());
                    }
                }
            }
            RunEvent::CopyEnded(end) => {
                let line = model::copy_line(&end, self.ascii);
                if line.gutter == model::Gutter::Err {
                    self.facts.last_error = Some(line.text.clone());
                }
                self.log.push(line);
            }
            RunEvent::Exit(exit) => {
                self.exit = Some(exit);
                self.watch = None;
                // The child was reaped before Exit was sent.
                self.launch = None;
                self.dialog = None;
                if self.quit_after {
                    return Action::Quit(self.quit_code());
                }
            }
        }
        Action::None
    }

    /// The stop (DESIGN.md §5 "Stopping a run"): SIGINT to the group, so
    /// deepsec marks its run record as ended (`error`), then SIGKILL after
    /// kill_after when the group is still there. deepsec does not stop on
    /// the SIGINT (see STOP_GRACE), so waiting longer would only run more
    /// batches. A second request (ctrl+c while stopping) sends SIGKILL now.
    fn begin_stop(&mut self, quit: bool) -> Action {
        self.dialog = None;
        self.quit_after |= quit;
        let Some(c) = self.control.clone() else {
            return Action::None;
        };
        if self.stop == StopReq::Requested {
            self.kill_now.store(true, Ordering::SeqCst);
            return Action::None;
        }
        if let Err(e) = c.interrupt() {
            return Action::err(format!("Could not stop deepsec: {e}"));
        }
        self.stop = StopReq::Requested;
        let wait = self.kill_after;
        let cancel = Arc::clone(&self.cancel);
        let now = Arc::clone(&self.kill_now);
        Action::spawn(move |rep| {
            // The whole group, not only deepsec: see run::end_groups.
            let hurry = || now.load(Ordering::SeqCst) || cancel.load(Ordering::SeqCst);
            let (killed, left) =
                crate::run::end_groups(std::slice::from_ref(&c), wait, true, &hurry);
            if killed {
                rep.send(RunMsg::Killed);
            }
            for w in left.iter().filter_map(crate::run::Leftover::words) {
                rep.send(RunMsg::Left(w));
            }
        })
    }

    /// Moves the top of the log by visual rows (validation D2: a wrapped
    /// line is passed one row at a time). Leaves 'following newest' as soon
    /// as the view moves; scrolling down to the end follows again.
    fn scroll(&mut self, ev: &KeyEvent) {
        let Some(n) = nav(ev) else { return };
        let (h, w) = (self.view.height.max(1), self.view.width);
        let first = self.log.first_seq();
        let end = self.log.end_seq();
        if end == first {
            return;
        }
        // Where the top is now, as drawn.
        let now = draw::window(&self.log, self.view.anchor, h, w);
        let (mut seq, mut skip) = (now.top, now.top_skip);
        let rows_of = |seq: u64| draw::row_count(&self.log, seq, w).max(1);
        let up = |seq: &mut u64, skip: &mut usize, by: usize| {
            for _ in 0..by {
                if *skip > 0 {
                    *skip -= 1;
                } else if *seq > first {
                    *seq -= 1;
                    *skip = rows_of(*seq) - 1;
                } else {
                    break;
                }
            }
        };
        let down = |seq: &mut u64, skip: &mut usize, by: usize| {
            for _ in 0..by {
                if *skip + 1 < rows_of(*seq) {
                    *skip += 1;
                } else if *seq + 1 < end {
                    *seq += 1;
                    *skip = 0;
                } else {
                    break;
                }
            }
        };
        match n {
            Nav::Last => {
                self.view.anchor = None;
                return;
            }
            Nav::First => (seq, skip) = (first, 0),
            Nav::Up => up(&mut seq, &mut skip, 1),
            Nav::PageUp => up(&mut seq, &mut skip, h),
            Nav::Down => down(&mut seq, &mut skip, 1),
            Nav::PageDown => down(&mut seq, &mut skip, h),
        }
        let anchor = (seq, skip);
        let win = draw::window(&self.log, Some(anchor), h, w);
        if win.newer == 0 && matches!(n, Nav::Down | Nav::PageDown) {
            // Scrolled back to the end: follow again.
            self.view.anchor = None;
        } else if self.view.anchor.is_some() || win.newer > 0 {
            self.view.anchor = Some(anchor);
        }
    }

    fn ended_keys(&self, end: &End) -> Vec<KeyId> {
        let mut keys = Vec::new();
        match end {
            End::Findings(_) => keys.push(KeyId::Findings),
            End::Done | End::Nothing(_) => {}
            _ => keys.push(KeyId::Run),
        }
        keys.extend([KeyId::Back, KeyId::Scroll, KeyId::Newest, KeyId::Quit]);
        keys
    }

    /// r after the run: for a run that did not finish, what Past runs
    /// offers for its kind (a new run through the re-run recipe, or the
    /// matching change check); else the same settings on the review screen.
    /// Never adds a run id.
    fn run_again(&mut self, end: &End, ctx: &Ctx) -> Action {
        let unfinished = !matches!(end, End::Done | End::Nothing(_) | End::Findings(_));
        let project = self
            .draft
            .values
            .get("project-id")
            .cloned()
            .or_else(|| ctx.project.clone());
        let offer = self.offer();
        match (unfinished, project, &offer) {
            (true, Some(project), Offer::Rerun(_) | Offer::Check(_)) => {
                let prev = Previous {
                    raw_model: self.draft.model_slug(),
                    model: self.model.clone(),
                    thinking: self.draft.thinking.map(|t| t.as_str().to_string()),
                    settings: Some(self.draft.values.clone()),
                    pass: Default::default(),
                };
                self.rerun.open(offer, &project, &prev, ctx)
            }
            _ => Action::Push(Box::new(ReviewScreen::new(self.draft.clone(), ctx))),
        }
    }
}

/// What deepsec records as the files of a process run: a full run, or a
/// direct run with the label resolveFiles gives its source (cli.mjs
/// 78852-78869; one source only, checked in that order). A toggle is on
/// when its key is present (deepsec::argv).
fn process_scope(values: &Values) -> RunScope {
    let label = if let Some(r) = values.get("diff") {
        format!("git-diff:{r}")
    } else if values.contains_key("diff-staged") {
        "git-diff:staged".to_string()
    } else if values.contains_key("diff-working") {
        "git-diff:working".to_string()
    } else if values.contains_key("files") {
        "files:cli".to_string()
    } else if let Some(f) = values.get("files-from") {
        format!("files-from:{f}")
    } else {
        return RunScope::Full;
    };
    RunScope::Direct {
        source: Some(label),
    }
}

/// Read the run's records until the child has exited (or the screen left),
/// then a few more times for the last writes. The child's exit ends the
/// watch, not the record's phase: deepsec marks the record `error` on a
/// SIGINT and may go on and write `done` later (run::disk).
fn watch_disk(
    cfg: DiskWatchConfig,
    control: &RunControl,
    cancel: &AtomicBool,
    rep: &crate::app::screen::Reporter,
) {
    let interval = cfg.interval;
    let mut watcher = DiskWatcher::new(cfg);
    let mut after_exit = 0;
    loop {
        for e in watcher.poll() {
            if !rep.send(RunMsg::Disk(e)) {
                return;
            }
        }
        if control.try_wait().is_some() {
            after_exit += 1;
            if after_exit > DISK_FINAL_POLLS {
                return;
            }
        }
        let until = Instant::now() + interval;
        while Instant::now() < until {
            if cancel.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for RunViewScreen {
    /// Leaving the app (quit, SIGTERM, SIGHUP, panic) never leaves the
    /// child running: the stop's signals, SIGINT to its group, SIGKILL
    /// after kill_after.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(c) = &self.control {
            end_child(c, self.kill_after);
        }
        // Only now, with the child ended, the plan (and what it guards) goes.
        self.launch = None;
    }
}

/// The stop's sequence for the whole group (run::end_groups); what it
/// could not end is said on stderr after the terminal is restored.
fn end_child(c: &RunControl, grace: Duration) {
    if c.ended() {
        return;
    }
    let (_, left) = crate::run::end_groups(std::slice::from_ref(c), grace, false, &|| false);
    for w in left.iter().filter_map(crate::run::Leftover::words) {
        crate::tui::keep_leftover(w);
    }
}

impl Screen for RunViewScreen {
    fn title(&self) -> String {
        "Run".into()
    }

    fn crumbs(&self) -> Vec<String> {
        vec![self.command.name().to_string(), self.title()]
    }

    fn keys(&self) -> Vec<KeyId> {
        if self.dialog.is_some() {
            return vec![KeyId::Buttons, KeyId::Press, KeyId::Back];
        }
        match self.phase() {
            Phase::Running => vec![KeyId::Stop, KeyId::Scroll, KeyId::Newest, KeyId::Quit],
            Phase::Stopping => vec![KeyId::Force, KeyId::Scroll, KeyId::Newest],
            Phase::Ended(end) => self.ended_keys(&end),
        }
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        if let Some(d) = self.dialog {
            return match key {
                KeyId::Buttons => {
                    self.dialog = Some(StopDialog {
                        focus: 1 - d.focus,
                        ..d
                    });
                    Action::None
                }
                KeyId::Press if d.focus == 1 => self.begin_stop(d.quit),
                KeyId::Press | KeyId::Back => {
                    self.dialog = None;
                    Action::None
                }
                _ => Action::None,
            };
        }
        match (self.phase(), key) {
            (_, KeyId::Scroll | KeyId::Newest) => {
                if key == KeyId::Newest {
                    self.view.anchor = None;
                } else {
                    self.scroll(ev);
                }
                Action::None
            }
            (Phase::Running, KeyId::Stop | KeyId::Back) => {
                self.dialog = Some(StopDialog {
                    quit: false,
                    focus: 0,
                });
                Action::None
            }
            (Phase::Stopping, KeyId::Force) => self.begin_stop(false),
            (Phase::Stopping, KeyId::Back) => {
                Action::note("deepsec is stopping. ctrl+c ends it now.")
            }
            (Phase::Ended(_), KeyId::Findings) => Action::Push(Box::new(FindingsScreen::new(ctx))),
            (Phase::Ended(end), KeyId::Run) => self.run_again(&end, ctx),
            (Phase::Ended(_), KeyId::Back) => Action::Pop,
            _ => Action::None,
        }
    }

    fn on_quit(&mut self, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        let ctrl_c = is_ctrl_c(ev);
        if self.dialog.is_some() {
            // DESIGN.md §5: a second ctrl+c while the dialog is open stops.
            return if ctrl_c {
                let quit = self.dialog.is_some_and(|d| d.quit);
                self.begin_stop(quit)
            } else {
                Action::None
            };
        }
        match self.phase() {
            Phase::Running => {
                self.dialog = Some(StopDialog {
                    quit: !ctrl_c,
                    focus: 0,
                });
                Action::None
            }
            Phase::Stopping if ctrl_c => self.begin_stop(false),
            Phase::Stopping => {
                self.quit_after = true;
                Action::note("deepsec-tui quits when the run has stopped. ctrl+c ends it now.")
            }
            Phase::Ended(_) => Action::Quit(self.quit_code()),
        }
    }

    fn on_enter(&mut self, ctx: &Ctx) -> Action {
        self.start(ctx)
    }

    /// esc says what a stop keeps when the run works in batches, and r
    /// what running it again from here does: a stopped run is run again as
    /// a new run (DESIGN.md §8.7).
    fn key_help(&self, key: KeyId) -> Option<&'static str> {
        match key {
            KeyId::Stop if self.batched() => Some(
                "Stop the run, after asking. ctrl+c does the same. deepsec is ended when you confirm: a batch still running then is lost; deepsec records no cost for it, and the provider may still charge for the part it did. Finished batches are kept; a new run continues with what is left. A change check makes its list again without the files already reviewed; only a check against a git ref (--diff) reads all its files again. To keep a running batch, let the run finish.",
            ),
            KeyId::Run => Some(
                "Go to the review screen; nothing runs before you confirm there. After a process, re-check or triage run that did not finish: a new run that takes what is left, as Past runs offers. After a change check: the matching check, with its files listed again. Otherwise: the same settings again.",
            ),
            _ => None,
        }
    }

    /// DESIGN.md §5: the stop dialog has no help ('?' does nothing).
    fn help_available(&self) -> bool {
        self.dialog.is_none()
    }

    /// DESIGN.md §4: too small while the run is going (or stopping) says
    /// so, and q and ctrl+c do nothing there.
    fn run_going(&self) -> bool {
        !matches!(self.phase(), Phase::Ended(_))
    }

    fn on_message(&mut self, msg: Msg, ctx: &Ctx) -> Action {
        let msg = match self.rerun.on_message(msg, ctx) {
            Ok(a) => return a,
            Err(m) => m,
        };
        let Ok(msg) = msg.downcast::<RunMsg>() else {
            return Action::None;
        };
        match *msg {
            RunMsg::Run(ev) => self.on_run_event(ev),
            RunMsg::Disk(ev) => {
                self.facts.apply_disk(ev);
                Action::None
            }
            RunMsg::Killed => {
                self.log.push(model::LogLine {
                    gutter: model::Gutter::Warn,
                    text: clean_line(
                        "deepsec-tui ended deepsec (SIGKILL): deepsec does not stop by itself after an interrupt.",
                        self.ascii,
                    ),
                    dim: false,
                });
                Action::None
            }
            RunMsg::Left(words) => {
                self.log.push(model::LogLine {
                    gutter: model::Gutter::Warn,
                    text: clean_line(&words, self.ascii),
                    dim: false,
                });
                Action::warn(words)
            }
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        draw::draw(self, f, area, ctx);
    }

    fn context(&self, ctx: &Ctx) -> Line<'static> {
        let theme = &ctx.theme;
        match self.phase() {
            Phase::Ended(end) => {
                // Whole parts in priority order (DESIGN.md §4, §6): the last
                // error of a failed run, then the run id. The app wraps them
                // to 3 rows; a first part longer than that ends with the
                // ellipsis, and the whole line is in the log.
                let failed = matches!(
                    end,
                    End::Failed { .. } | End::Signal(_) | End::NeedsInput | End::Limit
                );
                let mut parts = Vec::new();
                if let (true, Some(err)) = (failed, &self.facts.last_error) {
                    parts.push(vec![
                        Span::styled(theme.g.err.to_string(), theme.err()),
                        Span::raw(format!(" Last error: {}", err.trim())),
                    ]);
                }
                if let Some(id) = self.facts.run_id() {
                    parts.push(vec![Span::raw(format!(
                        "Run {}",
                        clean_line(id, theme.ascii)
                    ))]);
                }
                if let Some(words) = self.comment_words() {
                    parts.push(vec![Span::raw(
                        clean_line(&words, theme.ascii).into_string(),
                    )]);
                }
                context_parts(parts, theme, ctx.size.0)
            }
            _ if self.batched() => Line::raw(
                "The run keeps going while you scroll. Cost is read from the run records.",
            ),
            _ => Line::raw("The run keeps going while you scroll."),
        }
    }

    fn help_extra(&self, ctx: &Ctx) -> Vec<(String, Vec<(String, String)>)> {
        use crate::workspace::Severity;
        let t = &ctx.theme;
        let sev = [
            Severity::Critical,
            Severity::High,
            Severity::Medium,
            Severity::HighBug,
            Severity::Bug,
            Severity::Low,
        ]
        .iter()
        .map(|s| {
            let l = t.severity(s);
            (format!("{} {}", l.marker, l.word), l.name)
        })
        .collect();
        let g = t.g;
        vec![
            ("Severity".to_string(), sev),
            (
                "Run and log".to_string(),
                vec![
                    (g.running.to_string(), "The run is going.".to_string()),
                    (
                        g.stopped.to_string(),
                        "The run is stopping or was stopped.".to_string(),
                    ),
                    (
                        "$".to_string(),
                        "The command line deepsec runs with.".to_string(),
                    ),
                    (
                        g.ok.to_string(),
                        "A batch or step that completed.".to_string(),
                    ),
                    (
                        g.err.to_string(),
                        "A failed batch or an error line.".to_string(),
                    ),
                    (
                        g.warn.to_string(),
                        "A retry or a warning; the run goes on.".to_string(),
                    ),
                ],
            ),
        ]
    }
}

/// How the app runs a prepared plan (DESIGN.md §5, §8.7): init and setup
/// hand the whole terminal to deepsec; every other command runs inside the
/// live run view in RunMode::Monitored.
pub fn launch(plan: LaunchPlan, ctx: &Ctx) -> Launch {
    if plan.draft.command.spec().takes_over_terminal {
        return Launch::Handoff(Box::new(plan));
    }
    let mut plan = plan;
    plan.run.mode = RunMode::Monitored;
    Launch::Screen(Box::new(RunViewScreen::new(plan, ctx)))
}

/// The 'Runs' row of Home's about box for commands that do not take over
/// the terminal. Change it together with launch().
pub const RUNS_TEXT: &str =
    "In the live run view: progress, findings, cost and the log. esc stops it after asking.";
