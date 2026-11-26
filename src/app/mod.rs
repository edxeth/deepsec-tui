//! The application shell: a stack of screens, one navigation model, one
//! key table, background work reported through a channel. No terminal
//! code here (see src/tui.rs), so the whole flow runs under tests.

pub mod config_route;
pub mod ctx;
pub mod draft;
pub mod enter_pause;
pub mod git_scope;
pub mod guidance;
pub mod input;
pub mod keys;
pub mod launch;
#[cfg(test)]
mod recipe_tests;
pub mod screen;
pub mod screens;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod whole_tests;

use std::any::Any;
use std::sync::mpsc::{Receiver, Sender, channel};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind};
use ratatui::Frame;
use ratatui::text::{Line, Span};

use self::ctx::Ctx;
use self::draft::Draft;
use self::keys::{KeyId, Nav, apply_nav, is_ctrl_c, nav};
use self::launch::LaunchPlan;
use self::screen::{Action, Envelope, Note, NoteKind, Reporter, Screen, ScreenId};
use crate::run::{ExitMeaning, ExitOutcome};
use crate::ui::clean::{CleanText, clean_line};
use crate::ui::help;
use crate::ui::text::{Fit, fit, width, wrap};
use crate::ui::widgets::{
    self, MAX_CONTEXT_ROWS, context_rows, draw_context_lines, draw_header, draw_hints_with,
    header_right_clean, split_with_context, tilde, too_small,
};

/// Exit code when the user quits without running anything.
pub const QUIT_CODE: i32 = 1;

/// What the event loop must do after an event.
#[derive(Debug)]
pub enum Outcome {
    Continue,
    Quit(i32),
    /// Restore the terminal, hand it to the child, then call
    /// App::after_handoff.
    Handoff(Box<LaunchPlan>),
    /// Script mode: restore the terminal and print this selection.
    Print(Box<Draft>),
}

struct Entry {
    id: ScreenId,
    screen: Box<dyn Screen>,
}

pub struct App {
    pub ctx: Ctx,
    stack: Vec<Entry>,
    next_id: ScreenId,
    help: Option<usize>,
    note: Option<Note>,
    /// The note pages (DESIGN.md §4): the page shown now, when it pages.
    note_page: Option<usize>,
    tx: Sender<Envelope>,
    rx: Receiver<Envelope>,
    running_jobs: usize,
    /// The screens a launch took off the stack (the wizard above Home),
    /// with the id of the screen that replaced them: a StartFailed from
    /// that screen puts them back.
    parked: Option<(ScreenId, Vec<Entry>)>,
    /// The project list of the workspace is in ctx (Home's load arrived,
    /// or the app read it itself, see App::ensure_projects).
    projects_known: bool,
    /// Run locks of resumed runs, each held for the screen
    /// that runs its child, until that screen leaves the stack or says its
    /// run is no longer going (the child has exited): see release_holds.
    holds: Vec<(ScreenId, launch::RunLock)>,
    /// The run lock of a hand-over, held until after_handoff (the child
    /// has exited).
    handoff_hold: Option<launch::RunLock>,
    /// Enter waits for a new view (enter_pause::EnterPause).
    pause: enter_pause::EnterPause,
}

impl App {
    pub fn new(ctx: Ctx, root: Box<dyn Screen>) -> App {
        let (tx, rx) = channel();
        let mut app = App {
            ctx,
            stack: Vec::new(),
            next_id: 1,
            help: None,
            note: None,
            note_page: None,
            tx,
            rx,
            running_jobs: 0,
            parked: None,
            projects_known: false,
            holds: Vec::new(),
            handoff_hold: None,
            pause: enter_pause::EnterPause::default(),
        };
        app.push(root);
        app.see_view(std::time::Instant::now());
        app
    }

    /// Put a screen on top; used at start for the error screens.
    pub fn push(&mut self, screen: Box<dyn Screen>) {
        let id = self.next_id;
        self.next_id += 1;
        self.stack.push(Entry { id, screen });
        let action = self.with_top(|s, ctx| s.on_enter(ctx));
        let _ = self.apply(id, action);
    }

    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    /// Titles of the screens on the stack, bottom first.
    pub fn titles(&self) -> Vec<String> {
        self.stack.iter().map(|e| e.screen.title()).collect()
    }

    pub fn note(&self) -> Option<&Note> {
        self.note.as_ref()
    }

    pub fn help_open(&self) -> bool {
        self.help.is_some()
    }

    fn top_id(&self) -> ScreenId {
        self.stack.last().map_or(0, |e| e.id)
    }

    fn with_top(&mut self, f: impl FnOnce(&mut dyn Screen, &Ctx) -> Action) -> Action {
        let ctx = &self.ctx;
        match self.stack.last_mut() {
            Some(e) => f(e.screen.as_mut(), ctx),
            None => Action::None,
        }
    }

    /// An event from the terminal, now. An enter right after a new view
    /// is ignored (enter_pause, DESIGN.md §5).
    pub fn handle_event(&mut self, ev: Event) -> Outcome {
        self.handle_event_at(ev, std::time::Instant::now())
    }

    /// [App::handle_event] for an event that came at `now`.
    pub fn handle_event_at(&mut self, ev: Event, now: std::time::Instant) -> Outcome {
        // A view that background work put up counts from now at the latest.
        self.see_view(now);
        let ignored = matches!(&ev, Event::Key(k) if k.code == KeyCode::Enter
            && k.kind != KeyEventKind::Release
            && !self.pause.enter_acts(now));
        if ignored {
            return Outcome::Continue;
        }
        let o = self.dispatch(ev);
        self.see_view(now);
        o
    }

    /// What the user looks at now: the screen on top and whether a dialog,
    /// an option list or a panel is open on it (Screen::dialog_open).
    fn see_view(&mut self, now: std::time::Instant) {
        let view = (
            self.top_id(),
            self.stack.last().is_some_and(|e| e.screen.dialog_open()),
        );
        self.pause.see(view, now);
    }

    fn dispatch(&mut self, ev: Event) -> Outcome {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.handle_key(k),
            Event::Resize(w, h) => {
                self.ctx.size = (w, h);
                Outcome::Continue
            }
            Event::FocusGained => {
                let id = self.top_id();
                let a = self.with_top(|s, ctx| s.on_focus(ctx));
                self.apply(id, a)
            }
            _ => Outcome::Continue,
        }
    }

    /// The rows of the context line now (1 to 3), as drawn.
    pub fn context_text(&self) -> Vec<String> {
        let (w, _) = self.ctx.size;
        let lines = match (&self.note, self.stack.last()) {
            (Some(n), _) => self.note_rows(n, w),
            (None, Some(top)) => fit_rows(
                &self.ctx.theme,
                context_rows(&top.screen.context(&self.ctx), w),
                w,
            ),
            (None, None) => Vec::new(),
        };
        lines.iter().map(|l| l.to_string()).collect()
    }

    /// A note pages when it was asked to, and (final gate D3) whenever it
    /// does not fit the 3 rows of the context line, so a reason never ends
    /// in a cut word: page 0 until a key shows the next.
    fn note_rows(&self, n: &Note, cols: u16) -> Vec<Line<'static>> {
        let theme = &self.ctx.theme;
        let cells = cols.saturating_sub(2).max(1) as usize;
        let rows = context_rows(&note_line(theme, n), cols);
        if self.note_page.is_none() && rows.len() <= MAX_CONTEXT_ROWS {
            return rows;
        }
        let pages = note_pages(theme, n, cells);
        let i = self
            .note_page
            .unwrap_or(0)
            .min(pages.len().saturating_sub(1));
        pages.into_iter().nth(i).unwrap_or_default()
    }

    pub fn handle_key(&mut self, ev: KeyEvent) -> Outcome {
        let (w, h) = self.ctx.size;
        // DESIGN.md §4: a paged message (also one that does not fit, see
        // note_rows) shows its next rows instead of acting.
        if let Some(n) = &self.note {
            let cells = w.saturating_sub(2).max(1) as usize;
            let page = self.note_page.unwrap_or(0);
            if page + 1 < note_pages(&self.ctx.theme, n, cells).len() {
                self.note_page = Some(page + 1);
                return Outcome::Continue;
            }
        }
        self.note = None;
        self.note_page = None;
        if too_small(w, h) {
            // DESIGN.md §4: only q, ctrl+c and resize act here; while a run
            // is going they do nothing either (stopping needs the dialog).
            let going = self.stack.last().is_some_and(|e| e.screen.run_going());
            if !going && (ev.code == KeyCode::Char('q') || is_ctrl_c(&ev)) {
                return Outcome::Quit(QUIT_CODE);
            }
            return Outcome::Continue;
        }
        let id = self.top_id();
        if let Some(scroll) = self.help {
            if ev.code == KeyCode::Esc || KeyId::Help.matches(&ev) {
                self.help = None;
            } else if is_ctrl_c(&ev) {
                let a = self.with_top(|s, ctx| s.on_quit(&ev, ctx));
                return self.apply(id, a);
            } else if let Some(n) = nav(&ev) {
                let page = h.saturating_sub(6) as usize;
                self.help = Some(match n {
                    Nav::Up => scroll.saturating_sub(1),
                    Nav::Down => scroll + 1,
                    Nav::PageUp => scroll.saturating_sub(page),
                    Nav::PageDown => scroll + page,
                    Nav::First => 0,
                    Nav::Last => apply_nav(scroll, usize::MAX / 2, page, Nav::Last),
                });
            }
            return Outcome::Continue;
        }
        let typing = self.stack.last().is_some_and(|e| e.screen.typing());
        let help_ok = self.stack.last().is_some_and(|e| e.screen.help_available());
        let action = if typing {
            if ev.code == KeyCode::F(1) {
                if help_ok {
                    self.help = Some(0);
                }
                return Outcome::Continue;
            }
            if is_ctrl_c(&ev) {
                // DESIGN.md §5: ctrl+c in type mode cancels typing like esc
                // and never quits.
                let esc = KeyEvent::new(KeyCode::Esc, crossterm::event::KeyModifiers::NONE);
                self.with_top(|s, ctx| s.on_text(&esc, ctx))
            } else {
                self.with_top(|s, ctx| s.on_text(&ev, ctx))
            }
        } else {
            if KeyId::Help.matches(&ev) {
                if help_ok {
                    self.help = Some(0);
                }
                return Outcome::Continue;
            }
            let keys = self
                .stack
                .last()
                .map(|e| {
                    let mut k = e.screen.keys();
                    k.extend(e.screen.quiet_keys());
                    k
                })
                .unwrap_or_default();
            let hit = keys
                .into_iter()
                .find(|k| *k != KeyId::Quit && k.matches(&ev));
            match hit {
                Some(k) => self.with_top(|s, ctx| s.on_key(k, &ev, ctx)),
                None if KeyId::Back.matches(&ev) => {
                    self.with_top(|s, ctx| s.on_key(KeyId::Back, &ev, ctx))
                }
                None if KeyId::Quit.matches(&ev) => self.with_top(|s, ctx| s.on_quit(&ev, ctx)),
                None => Action::None,
            }
        };
        self.apply(id, action)
    }

    /// Deliver finished background messages without blocking.
    pub fn poll_jobs(&mut self) -> Outcome {
        while let Ok(env) = self.rx.try_recv() {
            if let o @ (Outcome::Quit(_) | Outcome::Handoff(_) | Outcome::Print(_)) =
                self.deliver(env)
            {
                return o;
            }
        }
        self.see_view(std::time::Instant::now());
        Outcome::Continue
    }

    /// Tests: block until every background job has finished and its
    /// messages are delivered.
    pub fn wait_jobs(&mut self) -> Outcome {
        while self.running_jobs > 0 {
            let Ok(env) = self.rx.recv() else { break };
            if let o @ (Outcome::Quit(_) | Outcome::Handoff(_) | Outcome::Print(_)) =
                self.deliver(env)
            {
                return o;
            }
        }
        self.poll_jobs()
    }

    fn deliver(&mut self, env: Envelope) -> Outcome {
        match env {
            Envelope::Done => {
                self.running_jobs = self.running_jobs.saturating_sub(1);
                Outcome::Continue
            }
            Envelope::AppNote(n) => {
                self.show_app_note(n);
                Outcome::Continue
            }
            Envelope::Msg(id, msg) => {
                let ctx = &self.ctx;
                let Some(e) = self.stack.iter_mut().find(|e| e.id == id) else {
                    return Outcome::Continue;
                };
                let a = e.screen.on_message(msg, ctx);
                self.apply(id, a)
            }
        }
    }

    /// Drop the run lock of every launched screen that has left the stack
    /// or whose child has exited (Screen::run_going is false once the run
    /// view has the child's exit).
    fn release_holds(&mut self) {
        let stack = &self.stack;
        self.holds.retain(|(id, _)| {
            stack
                .iter()
                .find(|e| e.id == *id)
                .is_some_and(|e| e.screen.run_going())
        });
    }

    /// Tests: how many run locks the app holds.
    #[cfg(test)]
    pub fn holds(&self) -> usize {
        self.holds.len() + usize::from(self.handoff_hold.is_some())
    }

    /// deepsec was not found at start, so ctx.program is the bare
    /// name. Once the same lookup (absolute PATH entries only,
    /// Ctx::program_lookup) finds it, the app uses that absolute path from
    /// then on and reloads the Pi catalog from the Pi copy bundled with that
    /// program (startup::baseline_of), as a start with deepsec present
    /// would have. Script mode keeps what it printed with.
    pub fn adopt_program(&mut self) {
        if self.ctx.script.is_some() || self.ctx.program.as_encoded_bytes().contains(&b'/') {
            return;
        }
        if let ctx::ProgramLookup::Found(p) = self.ctx.program_lookup() {
            let baseline = crate::startup::baseline_of(&p);
            let dir = self.ctx.agent_dir.clone();
            self.ctx.pi = ctx::PiState::from_load(&dir, crate::config::load(&dir, &baseline));
            self.ctx.baseline = baseline;
            self.ctx.program = p.into_os_string();
        }
    }

    pub fn tick(&mut self) -> Outcome {
        self.release_holds();
        self.adopt_program();
        let id = self.top_id();
        let a = self.with_top(|s, ctx| s.on_tick(ctx));
        let o = self.apply(id, a);
        self.see_view(std::time::Instant::now());
        o
    }

    /// Apply an action that the screen with this id returned.
    fn apply(&mut self, from: ScreenId, action: Action) -> Outcome {
        let is_top = from == self.top_id();
        match action {
            Action::None => Outcome::Continue,
            Action::Batch(list) => {
                for a in list {
                    match self.apply(from, a) {
                        Outcome::Continue => {}
                        other => return other,
                    }
                }
                Outcome::Continue
            }
            Action::Note(n) => {
                self.note = Some(n);
                self.note_page = None;
                Outcome::Continue
            }
            Action::NotePaged(n) => {
                self.note = Some(n);
                self.note_page = Some(0);
                Outcome::Continue
            }
            Action::Push(s) if is_top => {
                self.ensure_projects();
                self.push(s);
                Outcome::Continue
            }
            Action::Replace(s) if is_top => {
                self.ensure_projects();
                if self.parked.as_ref().is_some_and(|(id, _)| *id == from) {
                    self.parked = None;
                }
                self.stack.pop();
                self.push(s);
                Outcome::Continue
            }
            Action::Pop if is_top => self.pop_with(None),
            Action::PopWith(v) if is_top => self.pop_with(Some(v)),
            Action::Push(_) | Action::Replace(_) | Action::Pop | Action::PopWith(_) => {
                Outcome::Continue
            }
            Action::Quit(code) => Outcome::Quit(code),
            Action::Spawn(job) => {
                self.running_jobs += 1;
                let reporter = Reporter {
                    id: from,
                    tx: self.tx.clone(),
                };
                std::thread::spawn(move || job(reporter));
                Outcome::Continue
            }
            Action::SetProject(p) => {
                self.ctx.project = Some(p);
                Outcome::Continue
            }
            Action::SetProjects(list) => {
                self.ctx.projects = list;
                self.projects_known = true;
                Outcome::Continue
            }
            Action::SetPi(pi) => {
                self.ctx.pi = pi;
                Outcome::Continue
            }
            Action::Launch(draft) => self.launch(*draft),
            Action::StartFailed(reason) => {
                self.start_failed(from, &reason);
                Outcome::Continue
            }
        }
    }

    /// DESIGN.md §8.11 Launch failure: back to the Review with the reason.
    fn start_failed(&mut self, from: ScreenId, reason: &str) {
        let reason = clean_line(reason.trim().trim_end_matches('.'), self.ctx.theme.ascii);
        if from == self.top_id() && self.stack.len() > 1 {
            // The run screen leaves; under it is the wizard, either still on
            // the stack (a failure in on_enter) or parked (a later one).
            self.stack.pop();
            if let Some((_, wizard)) = self.parked.take_if(|(id, _)| *id == from) {
                self.stack.extend(wizard);
            }
        }
        self.help = None;
        self.note_page = None;
        self.note = Some(Note {
            kind: NoteKind::Err,
            text: format!("Could not start deepsec: {reason}."),
        });
        self.refused();
    }

    /// A launch was refused or its start failed: the screen on top (the
    /// Review) puts its focus back on the safe button. The note already
    /// on the context line stays.
    fn refused(&mut self) {
        let id = self.top_id();
        let note = self.note.take();
        let a = self.with_top(|s, ctx| s.on_refused(ctx));
        let _ = self.apply(id, a);
        if let Some(n) = note {
            self.show_app_note(n);
        }
    }

    fn pop_with(&mut self, value: Option<Box<dyn Any>>) -> Outcome {
        if let Some(gone) = self.stack.pop()
            && self.parked.as_ref().is_some_and(|(id, _)| *id == gone.id)
        {
            self.parked = None;
        }
        if self.stack.is_empty() {
            return Outcome::Quit(QUIT_CODE);
        }
        if self.stack.len() == 1 {
            self.reread_workspace();
        }
        let id = self.top_id();
        let resumed = self.with_top(|s, ctx| s.on_resume(ctx));
        if let o @ (Outcome::Quit(_) | Outcome::Handoff(_) | Outcome::Print(_)) =
            self.apply(id, resumed)
        {
            return o;
        }
        let a = match value {
            Some(v) => self.with_top(|s, ctx| s.on_return(v, ctx)),
            None => Action::None,
        };
        self.apply(id, a)
    }

    /// A flow opened before Home's project load arrived
    /// still gets the current project at launch (launch::with_current_project
    /// needs the list). The app then reads the list itself (read_projects).
    fn ensure_projects(&mut self) {
        if !self.projects_known {
            self.read_projects();
        }
    }

    /// The workspace and its projects as they are on disk now, read each
    /// time Home is shown again (after a hand-over, a run or any screen
    /// above it): init and setup create the workspace, init-project adds
    /// a project. A workspace not found at start is looked for again from
    /// start_dir as at start (workspace::discover); a found one stays.
    /// Script mode has no Home and reads no workspace.
    fn reread_workspace(&mut self) {
        if self.ctx.script.is_some() {
            return;
        }
        if self.ctx.workspace.is_none() {
            self.ctx.workspace = crate::workspace::discover(&self.ctx.start_dir).ok();
        }
        self.read_projects();
    }

    /// Reads the project list, by Home's rule: the current project stays
    /// while it is in the list, else the first one becomes current. A read
    /// error leaves ctx as it is; Home shows that error.
    fn read_projects(&mut self) {
        let Some(ws) = &self.ctx.workspace else {
            return;
        };
        if let Ok(list) = crate::workspace::list_projects(ws) {
            let kept = self
                .ctx
                .project
                .take()
                .filter(|id| list.projects.iter().any(|p| &p.id == id));
            self.ctx.project = kept.or_else(|| list.projects.first().map(|p| p.id.clone()));
            self.ctx.projects = list.projects;
            self.projects_known = true;
        }
    }

    fn launch(&mut self, draft: Draft) -> Outcome {
        if self.ctx.script.is_some() {
            return Outcome::Print(Box::new(draft));
        }
        self.ensure_projects();
        // A run that ended since the last tick no longer holds its lock.
        self.release_holds();
        self.adopt_program();
        let (plan, lock) = match launch::prepare(&draft, &self.ctx) {
            Ok(p) => p,
            Err(e) => {
                let text = e.to_string();
                // The set changed since the Review: it shows the new list.
                if let launch::LaunchError::FilesChanged { files, .. } = e {
                    let id = self.top_id();
                    let a = self.with_top(|s, ctx| {
                        s.on_return(Box::new(screens::review::NewFiles(files)), ctx)
                    });
                    self.apply(id, a);
                }
                self.note = Some(Note {
                    kind: NoteKind::Err,
                    text,
                });
                self.refused();
                return Outcome::Continue;
            }
        };
        // A recipe is never saved as the last-used settings (plan
        // revision 6): its list file, code folder and comment path would
        // point at files that are gone.
        if draft.recipe.is_none() {
            self.record_last_used(&draft);
        }
        // Names the last check before the write left out (not plain files
        // in the code folder now): added to the Review's "left out" count,
        // and said once the run started.
        let late = plan.list.as_ref().map_or(0, |l| l.left_out);
        let shown = draft.recipe_files.as_ref().map_or(0, |f| f.split().1.len());
        let o = self.start_plan(plan, lock);
        if late > 0 && matches!(o, Outcome::Continue) && self.note.is_none() {
            let files = |n: usize| format!("{n} {}", if n == 1 { "file" } else { "files" });
            self.note = Some(Note {
                kind: NoteKind::Warn,
                text: format!(
                    "Left out of the list: {} ({shown} as the review showed, {late} no longer a plain file inside the code folder).",
                    files(shown + late)
                ),
            });
        }
        o
    }

    fn start_plan(&mut self, plan: LaunchPlan, lock: Option<launch::RunLock>) -> Outcome {
        match screens::run_view::launch(plan, &self.ctx) {
            launch::Launch::Handoff(plan) => {
                self.handoff_hold = lock;
                Outcome::Handoff(plan)
            }
            launch::Launch::Screen(s) => {
                let id = self.next_id;
                let o = self.launch_screen(s);
                // Held while that screen runs the child (release_holds); a
                // start that failed already took the screen off the stack.
                if let Some(lock) = lock
                    && self.stack.iter().any(|e| e.id == id)
                {
                    self.holds.push((id, lock));
                }
                o
            }
        }
    }

    /// Presets 'last used' (DESIGN.md §8.5): saved at every launch by a
    /// background job, never on the interface thread, because the presets
    /// lock can be held by another deepsec-tui for up to presets::LOCK_WAIT
    /// per write. A store error arrives later as a warning note
    /// (Envelope::AppNote) and never blocks or delays the launch.
    fn record_last_used(&mut self, draft: &Draft) {
        let ascii = self.ctx.theme.ascii;
        let warn = move |e: crate::presets::PresetError| Note {
            kind: NoteKind::Warn,
            text: format!(
                "Could not save these settings as the last used ones: {}",
                clean_line(&e.to_string(), ascii)
            ),
        };
        let dir = match self.ctx.presets_dir() {
            Ok(dir) => dir,
            Err(e) => {
                self.show_app_note(warn(e));
                return;
            }
        };
        let key = screens::presets::last_used_key(&self.ctx);
        let settings = screens::presets::settings_of(draft);
        let now = crate::presets::now_unix();
        let tx = self.tx.clone();
        self.running_jobs += 1;
        std::thread::spawn(move || {
            if let Err(e) = screens::presets::record_settings(&dir, &key, settings, now) {
                let _ = tx.send(Envelope::AppNote(warn(e)));
            }
            let _ = tx.send(Envelope::Done);
        });
    }

    /// Show a note of the app's own background work. A note already on
    /// the context line (a launch error, the hand-over result) stays, with
    /// this one added after it, so neither is lost.
    fn show_app_note(&mut self, n: Note) {
        self.note = Some(match self.note.take() {
            None => n,
            Some(old) => Note {
                kind: if old.kind == NoteKind::Err {
                    NoteKind::Err
                } else {
                    n.kind
                },
                text: format!("{} {}", old.text, n.text),
            },
        });
    }

    /// Show the screen of a launch (the live run view). It is pushed on
    /// top of the wizard first: a start that fails in its on_enter pops it,
    /// and the user is on the Review they came from, with the screens
    /// before it (§8.11 Launch failure). Once it runs, the wizard is
    /// removed and the stack becomes [Home, Run] (DESIGN.md §5); the wizard
    /// is kept aside until the run screen leaves the stack, so a
    /// StartFailed reported later still returns to the Review.
    fn launch_screen(&mut self, s: Box<dyn Screen>) -> Outcome {
        let id = self.next_id;
        self.push(s);
        if self.top_id() == id && self.stack.len() > 2 {
            let top = self.stack.pop().expect("the launched screen");
            let wizard: Vec<Entry> = self.stack.drain(1..).collect();
            self.stack.push(top);
            self.parked = Some((id, wizard));
        }
        Outcome::Continue
    }

    /// The child that had the terminal has ended (or could not start).
    /// DESIGN.md §8.1: the app returns to Home and the context line shows
    /// the true result until a key is pressed. A start failure keeps the
    /// Review (§8.11 Launch failure).
    pub fn after_handoff(
        &mut self,
        plan: &LaunchPlan,
        result: std::io::Result<ExitOutcome>,
    ) -> Outcome {
        // The child has exited (or never started): its run lock goes.
        self.handoff_hold = None;
        let exit = match result {
            Ok(e) => e,
            Err(e) => {
                self.note = Some(Note {
                    kind: NoteKind::Err,
                    text: format!(
                        "Could not start deepsec: {}.",
                        clean_line(&e.to_string(), self.ctx.theme.ascii)
                    ),
                });
                self.refused();
                return Outcome::Continue;
            }
        };
        self.stack.truncate(1);
        self.help = None;
        self.note_page = None;
        self.note = Some(handover_note(&self.ctx.theme, plan, &exit));
        self.reread_workspace();
        let id = self.top_id();
        let resumed = self.with_top(|s, ctx| s.on_resume(ctx));
        let o = self.apply(id, resumed);
        self.see_view(std::time::Instant::now());
        o
    }

    pub fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        self.ctx.size = (area.width, area.height);
        let theme = self.ctx.theme;
        if too_small(area.width, area.height) {
            let going = self.stack.last().is_some_and(|e| e.screen.run_going());
            widgets::draw_too_small_with(f, &theme, going);
            return;
        }
        let context = if self.help.is_some() {
            vec![Line::raw(format!(
                "{} scroll {} esc closes",
                theme.g.keys_ud, theme.g.dot
            ))]
        } else {
            match (&self.note, self.stack.last()) {
                (Some(n), _) => self.note_rows(n, area.width),
                (None, Some(top)) => fit_rows(
                    &theme,
                    context_rows(&top.screen.context(&self.ctx), area.width),
                    area.width,
                ),
                (None, None) => vec![Line::default()],
            }
        };
        let parts = split_with_context(area, context.len().max(1) as u16);
        let a = theme.ascii;
        // The name of the current screen; a dialog drawn over a screen
        // keeps the name of the screen under it (DESIGN.md §4).
        let heading = self
            .stack
            .iter()
            .rev()
            .find(|e| !e.screen.overlay())
            .or(self.stack.last())
            .map(|e| clean_line(&e.screen.heading(), a))
            .unwrap_or_default();
        // The path taken, for the help overlay. A start error (title
        // 'Start') never reached the screens under it: its own crumb stands
        // alone (screen review #6).
        let from = match self.stack.last() {
            Some(e) if e.screen.title() == "Start" => self.stack.len() - 1,
            _ => 0,
        };
        let path: Vec<String> = self.stack[from..]
            .iter()
            .flat_map(|e| e.screen.crumbs())
            .map(|c| clean_line(&c, a).into_string())
            .collect();
        // Error screens show no workspace and no project (DESIGN.md §4).
        let error_screen = self
            .stack
            .last()
            .is_some_and(|e| e.screen.title() == "Error" || e.screen.title() == "Start");
        let ws = self
            .ctx
            .workspace
            .as_ref()
            .map(|w| clean_line(&tilde(&w.dir), a));
        let project = self.ctx.project.as_deref().map(|p| clean_line(p, a));
        let right = if error_screen {
            CleanText::default()
        } else {
            header_right_clean(
                &theme,
                ws.as_ref(),
                project.as_ref(),
                &heading,
                area.width.saturating_sub(2) as usize,
            )
        };
        draw_header(f, parts.header, &theme, &heading, &right);
        let ctx = &self.ctx;
        let n = self.stack.len();
        if n >= 2 && self.stack[n - 1].screen.overlay() && self.help.is_none() {
            self.stack[n - 2].screen.draw(f, parts.body, ctx);
        }
        let Some(top) = self.stack.last_mut() else {
            return;
        };
        let keys = top.screen.keys();
        if let Some(scroll) = self.help {
            let (mut left, right) = help_sections(top.screen.as_ref(), &keys, ctx);
            left.insert(0, path_section(&path, theme.g.crumb));
            let rows = help::content_rows(&theme, parts.body, ctx.wide(), &left, &right);
            let max = rows.saturating_sub(parts.body.height.saturating_sub(2) as usize);
            let scroll = scroll.min(max);
            self.help = Some(scroll);
            help::draw(f, parts.body, &theme, ctx.wide(), (&left, &right), scroll);
            draw_context_lines(f, parts.context, context);
            draw_hints_with(
                f,
                parts.hints,
                &theme,
                &[KeyId::ScrollV, KeyId::Back],
                false,
            );
            return;
        }
        top.screen.draw(f, parts.body, ctx);
        draw_context_lines(f, parts.context, context);
        let with_help = !top.screen.typing() && top.screen.help_available();
        draw_hints_with(f, parts.hints, &theme, &keys, with_help);
    }
}

/// At most 3 context rows; when the text needs more, the third row ends
/// with the ellipsis (the whole text is in the place named for it).
fn fit_rows(
    theme: &crate::ui::theme::Theme,
    mut rows: Vec<Line<'static>>,
    cols: u16,
) -> Vec<Line<'static>> {
    if rows.len() <= MAX_CONTEXT_ROWS {
        return rows;
    }
    let cells = cols.saturating_sub(2).max(1) as usize;
    let rest: Vec<String> = rows[MAX_CONTEXT_ROWS - 1..]
        .iter()
        .map(|l| l.to_string())
        .collect();
    rows.truncate(MAX_CONTEXT_ROWS - 1);
    let joined = rest.join(" ");
    // Force the ellipsis: the joined rest is always wider than one row.
    let third = fit(&format!("{joined} "), cells, Fit::End, theme);
    rows.push(Line::raw(third));
    rows
}

/// The pages of a paged note (DESIGN.md §4): 3 rows each; every page but
/// the last ends its third row with '… any key shows more'.
fn note_pages(theme: &crate::ui::theme::Theme, n: &Note, cells: usize) -> Vec<Vec<Line<'static>>> {
    let more = format!("{} any key shows more", theme.g.ellipsis);
    let lead = note_glyph(theme, n);
    let text = note_text(theme, n);
    let full = match &lead {
        Some((g, _)) => format!("{g} {text}"),
        None => text,
    };
    let mut words: Vec<&str> = full.split_whitespace().collect();
    let mut pages = Vec::new();
    let count = |rows: &[String]| {
        rows.iter()
            .map(|r| r.split_whitespace().count())
            .sum::<usize>()
    };
    loop {
        let rest = words.join(" ");
        let rows = wrap(&rest, cells, 0);
        if rows.len() <= MAX_CONTEXT_ROWS || cells <= width(&more) + 4 {
            pages.push(
                rows.into_iter()
                    .take(MAX_CONTEXT_ROWS)
                    .map(Line::raw)
                    .collect(),
            );
            break;
        }
        let first: Vec<String> = rows[..MAX_CONTEXT_ROWS - 1].to_vec();
        let used = count(&first);
        let tail = words[used..].join(" ");
        let third = wrap(&tail, cells - width(&more) - 1, 0)
            .into_iter()
            .next()
            .unwrap_or_default();
        let used3 = third.split_whitespace().count().max(1);
        let mut page: Vec<Line<'static>> = first.into_iter().map(Line::raw).collect();
        page.push(Line::raw(format!("{third} {more}")));
        pages.push(page);
        words = words[(used + used3).min(words.len())..].to_vec();
        if words.is_empty() {
            break;
        }
    }
    // The marker of the first row keeps its style.
    if let (Some((g, style)), Some(first)) = (lead, pages.first_mut().and_then(|p| p.first_mut())) {
        let text = first.to_string();
        if let Some(rest) = text.strip_prefix(g) {
            *first = Line::from(vec![
                Span::styled(g.to_string(), style),
                Span::raw(rest.to_string()),
            ]);
        }
    }
    pages
}

fn note_glyph(
    theme: &crate::ui::theme::Theme,
    n: &Note,
) -> Option<(&'static str, ratatui::style::Style)> {
    match n.kind {
        NoteKind::Plain => None,
        NoteKind::Ok => Some((theme.g.ok, theme.ok())),
        NoteKind::Err => Some((theme.g.err, theme.err())),
        NoteKind::Warn => Some((theme.g.warn, theme.warn())),
    }
}

/// The name of a signal for the hand-over result.
pub fn signal_name(sig: i32) -> String {
    let name = match sig {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGUSR2 => "SIGUSR2",
        _ => return format!("signal {sig}"),
    };
    name.to_string()
}

/// DESIGN.md §8.1: one message per way a hand-over ends.
fn handover_note(theme: &crate::ui::theme::Theme, plan: &LaunchPlan, exit: &ExitOutcome) -> Note {
    let cmd = plan.draft.command.name();
    let setup = plan.draft.command.spec().takes_over_terminal;
    let cont = if setup { " Run setup to continue." } else { "" };
    let from_last = if setup {
        " Run setup to continue from the last finished step."
    } else {
        ""
    };
    let note = |kind, text: String| Note { kind, text };
    // init and setup give exits 2 and 3 their own meaning (setup_meaning).
    let meaning = if setup {
        exit.setup_meaning()
    } else {
        exit.meaning()
    };
    match (meaning, exit.signal) {
        (ExitMeaning::NeedsInput, None) => note(
            NoteKind::Warn,
            format!(
                "deepsec {cmd} stopped because it needs input it was not given, such as a model choice (exit code 2). Nothing more was started.{cont}"
            ),
        ),
        (ExitMeaning::LimitReached, None) => note(
            NoteKind::Warn,
            format!(
                "deepsec {cmd} stopped at its cost or time limit (exit code 3). Nothing more was started.{cont}"
            ),
        ),
        (ExitMeaning::Done, None) => note(NoteKind::Ok, format!("deepsec {cmd} finished.")),
        (ExitMeaning::Interrupted, _) => note(
            NoteKind::Plain,
            format!(
                "{} deepsec {cmd} was stopped with ctrl+c.{from_last}",
                theme.g.stopped
            ),
        ),
        (_, Some(sig)) => note(
            NoteKind::Err,
            format!(
                "deepsec {cmd} was ended by {} (signal {sig}).{cont}",
                signal_name(sig)
            ),
        ),
        (ExitMeaning::Terminated, None) => note(
            NoteKind::Err,
            format!(
                "deepsec {cmd} was ended by SIGTERM (signal {}).{cont}",
                libc::SIGTERM
            ),
        ),
        _ => note(
            NoteKind::Err,
            format!(
                "deepsec {cmd} stopped with exit code {}. Nothing more was started.{cont}",
                exit.status_code()
            ),
        ),
    }
}

/// The words of a note as drawn. A note can quote outside text (a value,
/// an OS error, a path), so it passes clean_line here, at the one place
/// notes are drawn (DESIGN.md §6 Clean text).
fn note_text(theme: &crate::ui::theme::Theme, n: &Note) -> String {
    clean_line(&theme.words(&n.text), theme.ascii).into_string()
}

fn note_line(theme: &crate::ui::theme::Theme, n: &Note) -> Line<'static> {
    let text = note_text(theme, n);
    let Some((glyph, style)) = note_glyph(theme, n) else {
        return Line::raw(text);
    };
    Line::from(vec![
        Span::styled(glyph.to_string(), style),
        Span::raw(format!(" {text}")),
    ])
}

/// The first help section (DESIGN.md §5): the screens on the way here,
/// oldest first, since the header names only the current one.
fn path_section(path: &[String], sep: &str) -> help::Section {
    let joined = path.join(&format!(" {sep} "));
    let text = if path.len() > 1 {
        format!("{joined}. esc goes back one screen.")
    } else {
        format!("{joined}.")
    };
    ("Where you are".to_string(), vec![(String::new(), text)])
}

/// Help content: this screen's keys (left), then the global keys, the
/// screen's legends and the symbol legend (right).
fn help_sections(
    screen: &dyn Screen,
    keys: &[KeyId],
    ctx: &Ctx,
) -> (Vec<help::Section>, Vec<help::Section>) {
    let a = ctx.theme.ascii;
    let row = |k: &KeyId| {
        let help = screen.key_help(*k).unwrap_or(k.def().help);
        (k.key_name(a).to_string(), help.to_string())
    };
    let mut seen = Vec::new();
    let mine: Vec<_> = keys
        .iter()
        .filter(|k| !KeyId::GLOBAL.contains(k))
        .filter(|k| {
            let new = !seen.contains(*k);
            seen.push(**k);
            new
        })
        .map(row)
        .collect();
    let left = vec![("On this screen".to_string(), mine)];
    let mut right = vec![(
        "Everywhere".to_string(),
        KeyId::GLOBAL.iter().map(row).collect(),
    )];
    right.extend(screen.help_extra(ctx));
    let g = ctx.theme.g;
    right.push((
        "Symbols".to_string(),
        vec![
            (g.sel.to_string(), "The selected row.".to_string()),
            (
                g.changed.to_string(),
                "A setting you changed from the deepsec default.".to_string(),
            ),
            (
                g.cost.to_string(),
                "Uses AI and costs money on your provider account. A command without this mark has no AI cost.".to_string(),
            ),
            (
                g.err.to_string(),
                "An error, or something to fix first.".to_string(),
            ),
            (
                g.ok.to_string(),
                "Done, or nothing to worry about.".to_string(),
            ),
            (
                g.warn.to_string(),
                "A warning: read before you go on.".to_string(),
            ),
            (
                format!("{} {}", g.up, g.down),
                "More rows above or below; scroll to see them.".to_string(),
            ),
        ],
    ));
    (left, right)
}
