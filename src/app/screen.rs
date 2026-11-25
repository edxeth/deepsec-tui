//! The screen trait and the actions a screen returns.
//!
//! A screen is a value behind [Screen]. It never changes app state
//! directly: every change outside its own fields is an [Action] that the
//! app applies (push, pop, replace, quit, launch, background work, project
//! change). See docs/SCREENS.md.

use std::any::Any;
use std::sync::mpsc::Sender;

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use super::ctx::{Ctx, PiState};
use super::draft::Draft;
use super::keys::KeyId;
use crate::workspace::ProjectSummary;

/// Stable id of a screen on the stack; background results are routed by it.
pub type ScreenId = u64;

/// A result of background work, delivered to Screen::on_message.
pub type Msg = Box<dyn Any + Send>;

/// Background work: runs on its own thread and reports through the
/// Reporter as often as it likes. The screen gets each message in
/// Screen::on_message, on the UI thread, in order.
pub type Job = Box<dyn FnOnce(Reporter) + Send>;

pub(crate) enum Envelope {
    Msg(ScreenId, Msg),
    /// A note from the app's own background work (not a screen's), shown
    /// in the context line.
    AppNote(Note),
    Done,
}

/// Sends messages from a background job to the screen that started it.
pub struct Reporter {
    pub(crate) id: ScreenId,
    pub(crate) tx: Sender<Envelope>,
}

impl Reporter {
    /// Send one message. Returns false when the app has gone away; the job
    /// should then stop.
    pub fn send<T: Any + Send>(&self, msg: T) -> bool {
        self.tx.send(Envelope::Msg(self.id, Box::new(msg))).is_ok()
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        let _ = self.tx.send(Envelope::Done);
    }
}

/// A one-line message for the context line. It replaces the screen's
/// context text until the next key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub kind: NoteKind,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteKind {
    Plain,
    Ok,
    Err,
    Warn,
}

/// What a screen asks the app to do.
pub enum Action {
    None,
    /// Put a new screen on top.
    Push(Box<dyn Screen>),
    /// Remove this screen.
    Pop,
    /// Remove this screen and hand a value to the screen below
    /// (Screen::on_return).
    PopWith(Box<dyn Any>),
    /// Replace this screen.
    Replace(Box<dyn Screen>),
    /// Leave the app with this exit code.
    Quit(i32),
    /// Start the deepsec command of this draft (or print it in script mode).
    /// Boxed: a draft is large, and every other action is small.
    Launch(Box<Draft>),
    /// Show a message on the context line until the next key.
    Note(Note),
    /// A message that has no other place to show its whole text (DESIGN.md
    /// §4, the stale-preset warnings): when it needs more than 3 rows it
    /// pages; the next key shows the next rows instead of acting.
    NotePaged(Note),
    /// Run work off the UI thread; its messages come back to this screen.
    Spawn(Job),
    /// Make this project the current one.
    SetProject(String),
    /// The projects of the workspace, as loaded.
    SetProjects(Vec<ProjectSummary>),
    /// A new result of loading the Pi config.
    SetPi(PiState),
    /// Several actions, applied in order.
    Batch(Vec<Action>),
    /// The run view (or any screen put on the stack by a launch) could
    /// not start deepsec: the reason, as the OS gave it. The app removes
    /// that screen, puts the wizard back (the Review on top) and shows
    /// '✗ Could not start deepsec: <reason>.' (DESIGN.md §8.11 Launch
    /// failure). Return it from on_enter, or later from on_message when the
    /// start runs off the UI thread.
    StartFailed(String),
}

impl Action {
    pub fn note(text: impl Into<String>) -> Action {
        Action::Note(Note {
            kind: NoteKind::Plain,
            text: text.into(),
        })
    }
    pub fn ok(text: impl Into<String>) -> Action {
        Action::Note(Note {
            kind: NoteKind::Ok,
            text: text.into(),
        })
    }
    pub fn err(text: impl Into<String>) -> Action {
        Action::Note(Note {
            kind: NoteKind::Err,
            text: text.into(),
        })
    }
    pub fn warn(text: impl Into<String>) -> Action {
        Action::Note(Note {
            kind: NoteKind::Warn,
            text: text.into(),
        })
    }
    pub fn spawn(job: impl FnOnce(Reporter) + Send + 'static) -> Action {
        Action::Spawn(Box::new(job))
    }
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Action::None => write!(f, "None"),
            Action::Push(s) => write!(f, "Push({})", s.title()),
            Action::Pop => write!(f, "Pop"),
            Action::PopWith(_) => write!(f, "PopWith(..)"),
            Action::Replace(s) => write!(f, "Replace({})", s.title()),
            Action::Quit(c) => write!(f, "Quit({c})"),
            Action::Launch(d) => write!(f, "Launch({})", d.command.name()),
            Action::Note(n) => write!(f, "Note({n:?})"),
            Action::NotePaged(n) => write!(f, "NotePaged({n:?})"),
            Action::Spawn(_) => write!(f, "Spawn(..)"),
            Action::SetProject(p) => write!(f, "SetProject({p})"),
            Action::SetProjects(p) => write!(f, "SetProjects({})", p.len()),
            Action::SetPi(_) => write!(f, "SetPi(..)"),
            Action::Batch(v) => f.debug_list().entries(v).finish(),
            Action::StartFailed(r) => write!(f, "StartFailed({r})"),
        }
    }
}

/// One screen of the app.
pub trait Screen {
    /// The screen's name: the last breadcrumb and the help title.
    fn title(&self) -> String;

    /// The name of the screen in the header (DESIGN.md §4): the title, or
    /// the title with its subject ('Settings for process'), so that a box
    /// on the screen need not repeat it.
    fn heading(&self) -> String {
        self.title()
    }

    /// The steps this screen adds to the path shown in help (DESIGN.md
    /// §5). The first step of a command flow adds the command name before
    /// its own title.
    fn crumbs(&self) -> Vec<String> {
        vec![self.title()]
    }

    /// The keys that act in the current state, in hint-line order. The app
    /// puts ? help first, and always handles help, esc (as KeyId::Back)
    /// and q / ctrl+c (Screen::on_quit), listed or not.
    fn keys(&self) -> Vec<KeyId>;

    /// A key of the table (browse mode). ev tells which physical key it
    /// was (for example up or down for KeyId::Move).
    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action;

    /// Type mode: letters are text. While this is true every key except F1
    /// goes to on_text.
    fn typing(&self) -> bool {
        false
    }

    fn on_text(&mut self, _ev: &KeyEvent, _ctx: &Ctx) -> Action {
        Action::None
    }

    /// q or ctrl+c. The run view asks first; every other screen quits.
    fn on_quit(&mut self, _ev: &KeyEvent, _ctx: &Ctx) -> Action {
        Action::Quit(super::QUIT_CODE)
    }

    /// Draw the body (the rows between the header and the context line).
    fn draw(&mut self, frame: &mut Frame, area: Rect, ctx: &Ctx);

    /// The context line when no message is showing.
    fn context(&self, _ctx: &Ctx) -> Line<'static> {
        Line::default()
    }

    /// The value the screen above handed back with Action::PopWith.
    fn on_return(&mut self, _value: Box<dyn Any>, _ctx: &Ctx) -> Action {
        Action::None
    }

    /// A message from background work this screen started.
    fn on_message(&mut self, _msg: Msg, _ctx: &Ctx) -> Action {
        Action::None
    }

    /// Called once when the screen is put on the stack: start background
    /// work here (Action::Spawn).
    fn on_enter(&mut self, _ctx: &Ctx) -> Action {
        Action::None
    }

    /// Called when the screen is on top again: the screen above it left
    /// (Action::Pop or PopWith, before on_return), or a hand-over to
    /// deepsec ended and the app came back to it. Home gathers its
    /// guidance again here (the user may have run something).
    fn on_resume(&mut self, _ctx: &Ctx) -> Action {
        Action::None
    }

    /// The launch this screen asked for (Action::Launch) was refused, or
    /// its start failed; the app has put the reason on the context line.
    /// The Review puts its focus back on the safe button (DESIGN.md §6
    /// Confirmation), so a second enter cannot start what was refused.
    fn on_refused(&mut self, _ctx: &Ctx) -> Action {
        Action::None
    }

    /// Called about four times a second (for clocks; no animation). Only
    /// the top screen gets it: Home, the hints list and the recipes screen
    /// look for changed facts here (`guidance::watch`).
    fn on_tick(&mut self, _ctx: &Ctx) -> Action {
        Action::None
    }

    /// The terminal regained focus (for terminals that report it; the app
    /// asks for focus reports). Only the top screen gets it.
    fn on_focus(&mut self, _ctx: &Ctx) -> Action {
        Action::None
    }

    /// Extra help sections after "Everywhere" (legends): (heading, rows of
    /// (symbol or key, text)).
    fn help_extra(&self, _ctx: &Ctx) -> Vec<(String, Vec<(String, String)>)> {
        Vec::new()
    }

    /// Keys that act but are not hinted or listed in help, because a
    /// listed key does the same (Past runs: enter does what r does). They
    /// are dispatched after the listed keys.
    fn quiet_keys(&self) -> Vec<KeyId> {
        Vec::new()
    }

    /// The help text of a key on this screen when the key table's general
    /// text does not fit it (Findings: x removes filters, not presets).
    fn key_help(&self, _key: KeyId) -> Option<&'static str> {
        None
    }

    /// Whether ? opens help in the current state. Dialogs, the filters
    /// panel and option lists return false: no '? help' hint, and ? does
    /// nothing (DESIGN.md §5). Type mode hides the hint by itself.
    fn help_available(&self) -> bool {
        true
    }

    /// Whether a dialog, an option list or a panel is open on this screen:
    /// its opening and closing is a new view, after which enter waits a
    /// moment (enter_pause, DESIGN.md §5). The screens that have one say
    /// so through help_available.
    fn dialog_open(&self) -> bool {
        !self.help_available()
    }

    /// Whether a run is going on this screen. The too-small screen then
    /// says the run keeps running, and q and ctrl+c do nothing there
    /// (DESIGN.md §4): stopping needs the stop dialog, which needs room.
    fn run_going(&self) -> bool {
        false
    }

    /// A dialog drawn over the screen below it: the app draws that screen's
    /// body first, then this one (which dims it and clears its own box).
    /// Its crumbs are usually empty.
    fn overlay(&self) -> bool {
        false
    }
}
