//! The full list of hints (Home key m) and the dialog that turns git hints
//! on.
//!
//! The list shows the next step, every reminder (a counted one with the
//! files it counts, cleaned: they are raw bytes from git), the git-hints
//! line and the code folder. Enter on a line opens what it names
//! (`guidance::activate`); t turns git hints on (after the dialog) or off.
//!
//! The dialog names the code folder and the repository, says in two
//! sentences what turning hints on does, and starts on the safe choice.
//! Enter held down never turns hints on: the yes button needs a move to it
//! first, and a repeated key press on it is ignored.
//!
//! While the list is on top it reads its facts again by itself, as Home
//! does ([guidance::watch]): a cheap look on a timer and on focus, a quiet
//! gathering on a change. Its requests come from one counter
//! ([guidance::Gather]).

use std::any::Any;
use std::path::{Path, PathBuf};

use crossterm::event::{KeyEvent, KeyEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::advice::Answer;
use crate::app::ctx::Ctx;
use crate::app::guidance::{self, GitHints, Guidance, set_of_reminder, watch};
use crate::app::keys::{KeyId, apply_nav, horizontal, nav};
use crate::app::screen::{Action, Msg, Screen};
use crate::ui::clean::clean_line;
use crate::ui::text::{Fit, fit, wrap};
use crate::ui::widgets::{
    button, dialog, draw_lines, list_row_cols, pane, pane_marks, row_area, scroll_offset, tilde,
};

/// Files listed under a counted reminder before "and n more".
const FILES_SHOWN: usize = 8;

/// Handed back by the dialog when the user chose to turn hints on: the
/// folder and repository the dialog showed, which saving stores exactly
/// ([save_trust]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustChoice {
    pub root: PathBuf,
    pub shown: crate::trust::Shown,
}

/// Turn git hints on for exactly what the dialog showed: nothing is stored
/// when the folder or its repository is no longer the one shown. Blocking
/// (the store's lock): call it from a job.
pub(crate) fn save_trust(dir: &Path, choice: &TrustChoice) -> Result<(), String> {
    crate::trust::TrustStore::new(dir)
        .trust_shown(&choice.shown)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The result of turning hints on or off in the background.
struct TrustDone {
    on: bool,
    result: Result<(), String>,
}

/// One line of the list.
struct Item {
    mark: Option<Span<'static>>,
    words: String,
    answer: Option<Answer>,
    /// Files listed under it (raw from git).
    files: Vec<PathBuf>,
    /// The files it counts beyond those listed.
    more: usize,
    /// Files it leaves out, with the reason (SetList::left_out).
    left: Vec<(PathBuf, String)>,
}

pub struct HintsScreen {
    g: Guidance,
    cursor: usize,
    page: usize,
    /// The guidance requests of this list (after hints were turned on or
    /// off here, or a change was seen); older updates are dropped and a
    /// superseded gathering stops early.
    gather: guidance::Gather,
    /// The refresh while the list is on top (module docs).
    watch: watch::Watch,
}

impl HintsScreen {
    pub fn new(g: Guidance, _ctx: &Ctx) -> HintsScreen {
        HintsScreen {
            g,
            cursor: 0,
            page: 10,
            gather: guidance::Gather::default(),
            watch: watch::Watch::default(),
        }
    }

    /// A new request for the project and code folder of the list.
    fn next_request(&mut self, ctx: &Ctx) -> guidance::Request {
        self.gather
            .next_for(ctx, self.g.project.clone(), self.g.root.clone())
    }

    /// The look of the refresh, on a tick, on focus or on a key (which
    /// looks only after an idle spell).
    fn look(&mut self, ctx: &Ctx, how: watch::Cause) -> Action {
        let (project, root) = (self.g.project.clone(), self.g.root.clone());
        let gather = &mut self.gather;
        let make = |full: bool| {
            if full {
                gather.next_for(ctx, project, root)
            } else {
                guidance::Request::for_project(ctx, gather.generation(), project, root)
            }
        };
        self.watch
            .on(how, Some(&self.g), make)
            .unwrap_or(Action::None)
    }

    fn items(&self, ctx: &Ctx) -> Vec<Item> {
        let t = &ctx.theme;
        let mark = |paid: bool, warn: bool| {
            if paid {
                Some(Span::styled(t.g.cost.to_string(), t.cost()))
            } else if warn {
                Some(Span::styled(t.g.warn.to_string(), t.warn()))
            } else {
                None
            }
        };
        let mut out = Vec::new();
        if let Some(s) = &self.g.advice.next {
            out.push(Item {
                mark: mark(s.costs_money, false),
                words: format!("Next: {}", s.words),
                answer: Some(s.answer),
                files: Vec::new(),
                more: 0,
                left: Vec::new(),
            });
        }
        for r in &self.g.advice.reminders {
            // The reminder's own count (to_check_total), so the list and
            // the line above it agree.
            let (files, more, left) = match set_of_reminder(&self.g, r.id) {
                Some(s) if r.count.is_some() => {
                    let shown: Vec<PathBuf> =
                        s.to_check.iter().take(FILES_SHOWN).cloned().collect();
                    let more = s.to_check_total.saturating_sub(shown.len());
                    (shown, more, s.left_out.clone())
                }
                _ => (Vec::new(), 0, Vec::new()),
            };
            out.push(Item {
                mark: mark(false, r.count.is_some()),
                words: r.words.clone(),
                answer: Some(r.answer),
                files,
                more,
                left,
            });
        }
        match self.g.git {
            GitHints::Loading => out.push(Item {
                mark: None,
                words: "Reading git for changes deepsec has not reviewed".into(),
                answer: None,
                files: Vec::new(),
                more: 0,
                left: Vec::new(),
            }),
            GitHints::Read => out.push(Item {
                mark: None,
                words: "Git hints are on for this code folder: t turns them off".into(),
                answer: None,
                files: Vec::new(),
                more: 0,
                left: Vec::new(),
            }),
            _ => {}
        }
        if let Some(root) = &self.g.root {
            out.push(Item {
                mark: None,
                words: format!("Code folder  {}", tilde(root)),
                answer: None,
                files: Vec::new(),
                more: 0,
                left: Vec::new(),
            });
        }
        out
    }

    fn hints_on(&self) -> bool {
        matches!(self.g.git, GitHints::Read | GitHints::Loading)
    }

    fn toggle(&mut self, ctx: &Ctx) -> Action {
        let Some(root) = self.g.root.clone() else {
            return Action::err("This project has no code folder to read with git.");
        };
        if !self.hints_on() {
            return match TrustDialog::for_guidance(&self.g) {
                Some(d) => Action::Push(Box::new(d)),
                None => Action::None,
            };
        }
        // Turning hints off stops a reading of this list that is going.
        self.gather.supersede();
        trust_job(ctx, root, None)
    }
}

/// Turns hints on (for what the dialog showed) or off in the background
/// (the store's lock can wait).
fn trust_job(ctx: &Ctx, root: PathBuf, choice: Option<TrustChoice>) -> Action {
    let on = choice.is_some();
    let dir = match guidance::trust_dir(ctx) {
        Ok(d) => d,
        Err(e) => {
            return Action::err(format!(
                "Could not change git hints: {}",
                clean_line(&e, ctx.theme.ascii)
            ));
        }
    };
    Action::spawn(move |r| {
        let result = match &choice {
            Some(c) => save_trust(&dir, c),
            None => guidance::set_trust(&dir, &root, false),
        };
        r.send(TrustDone { on, result });
    })
}

/// The note for a finished trust change.
fn trust_note(done: &TrustDone, ascii: bool) -> Action {
    match (&done.result, done.on) {
        (Ok(()), true) => Action::ok("Git hints are on. Home reads git now."),
        (Ok(()), false) => {
            Action::ok("Git hints are off for this project. Nothing reads git here now.")
        }
        (Err(e), _) => Action::err(format!(
            "Could not change git hints: {}",
            clean_line(e, ascii)
        )),
    }
}

impl Screen for HintsScreen {
    fn title(&self) -> String {
        "Hints".into()
    }

    fn heading(&self) -> String {
        "What now".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        let mut k = vec![KeyId::Move, KeyId::Open];
        if self.g.root.is_some() && self.g.git != GitHints::NoFolder {
            k.push(KeyId::GitHints);
        }
        k.push(KeyId::Back);
        k
    }

    fn key_help(&self, key: KeyId) -> Option<&'static str> {
        match key {
            KeyId::Open => Some(
                "Open what the selected line names: a ready-made check with its settings filled in, or the screen to look at. Nothing runs before you confirm on the review screen.",
            ),
            KeyId::GitHints => Some(
                "Turn git hints on (after asking) or off for this project. Off: the tool runs no git command in the code folder.",
            ),
            _ => None,
        }
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        // A key after an idle spell catches the refresh up first.
        let caught = self.look(ctx, watch::Cause::Key);
        let a = match key {
            KeyId::Move => {
                let n = self.items(ctx).len();
                if let Some(m) = nav(ev) {
                    self.cursor = apply_nav(self.cursor, n, self.page, m);
                }
                Action::None
            }
            KeyId::Open => match self.items(ctx).get(self.cursor).and_then(|i| i.answer) {
                Some(a) => guidance::activate(a, &self.g, ctx),
                None => Action::note("This line is information only."),
            },
            KeyId::GitHints => self.toggle(ctx),
            KeyId::Back => Action::Pop,
            _ => Action::None,
        };
        match caught {
            Action::None => a,
            c => Action::Batch(vec![c, a]),
        }
    }

    fn on_return(&mut self, value: Box<dyn Any>, ctx: &Ctx) -> Action {
        match value.downcast::<TrustChoice>() {
            Ok(c) => trust_job(ctx, c.root.clone(), Some(*c)),
            Err(_) => Action::None,
        }
    }

    fn on_enter(&mut self, _ctx: &Ctx) -> Action {
        // The facts it opens with were just read by Home.
        self.watch.read_now();
        Action::None
    }

    fn on_tick(&mut self, ctx: &Ctx) -> Action {
        self.look(ctx, watch::Cause::Tick)
    }

    fn on_focus(&mut self, ctx: &Ctx) -> Action {
        self.look(ctx, watch::Cause::Focus)
    }

    fn on_message(&mut self, msg: Msg, ctx: &Ctx) -> Action {
        let msg = match msg.downcast::<guidance::Update>() {
            Ok(u) => {
                if self.gather.takes(&u) {
                    self.g = u.guidance;
                }
                return Action::None;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<watch::Looked>() {
            Ok(l) if self.watch.looked(&l) => {
                let req = self.next_request(ctx);
                return self.watch.gather_with(req);
            }
            Ok(_) => return Action::None,
            Err(m) => m,
        };
        let msg = match msg.downcast::<watch::Gathered>() {
            Ok(g) => {
                if let Some(u) = self.watch.gathered(*g)
                    && self.gather.takes(&u)
                {
                    self.g = u.guidance;
                }
                return Action::None;
            }
            Err(m) => m,
        };
        let Ok(done) = msg.downcast::<TrustDone>() else {
            return Action::None;
        };
        let note = trust_note(&done, ctx.theme.ascii);
        if done.result.is_err() {
            return note;
        }
        // Read the list again for the new setting: the stale
        // reminders go; while git is read the list says so.
        self.g.git = if done.on {
            GitHints::Loading
        } else {
            GitHints::Off
        };
        self.watch.read_now();
        let req = self.next_request(ctx);
        Action::Batch(vec![note, guidance::job(req)])
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let a = t.ascii;
        let block = pane(t, "", None, true);
        let inner = block.inner(area);
        let rows = row_area(inner);
        let cells = rows.width as usize;
        // b+1 cursor, b+2 marker, b+4 text; one cell of right padding.
        let text_w = cells.saturating_sub(3 + 1);
        let items = self.items(ctx);
        self.cursor = self.cursor.min(items.len().saturating_sub(1));
        let mut lines: Vec<(Option<usize>, Line<'static>)> = Vec::new();
        for (i, it) in items.iter().enumerate() {
            let words = clean_line(&it.words, a);
            let text = if it.words.starts_with("Code folder") {
                fit(&words, text_w, Fit::Mid, t)
            } else {
                fit(&words, text_w, Fit::End, t)
            };
            lines.push((
                Some(i),
                list_row_cols(
                    t,
                    i == self.cursor,
                    true,
                    it.mark.clone(),
                    vec![Span::raw(text)],
                    cells,
                ),
            ));
            let file_w = text_w.saturating_sub(2);
            for p in &it.files {
                let name = clean_line(&p.to_string_lossy(), a);
                lines.push((
                    None,
                    Line::raw(format!("     {}", fit(&name, file_w, Fit::Mid, t))),
                ));
            }
            if it.more > 0 {
                lines.push((None, Line::raw(format!("     and {} more", it.more))));
            }
            if !it.left.is_empty() {
                lines.push((
                    None,
                    Line::raw(format!("     left out, {} not passed:", it.left.len())),
                ));
                for (p, why) in it.left.iter().take(FILES_SHOWN) {
                    let text = clean_line(&format!("{}: {why}", p.to_string_lossy()), a);
                    lines.push((
                        None,
                        Line::raw(format!(
                            "       {}",
                            fit(&text, file_w.saturating_sub(2), Fit::Mid, t)
                        )),
                    ));
                }
                let rest = it.left.len().saturating_sub(FILES_SHOWN);
                if rest > 0 {
                    lines.push((None, Line::raw(format!("       and {rest} more"))));
                }
            }
        }
        let h = inner.height as usize;
        self.page = h.max(1);
        let cur = lines
            .iter()
            .position(|(i, _)| *i == Some(self.cursor))
            .unwrap_or(0);
        let off = scroll_offset(cur, lines.len(), h);
        let below = lines.len().saturating_sub(off + h);
        f.render_widget(pane_marks(block, t, true, off, below), area);
        let visible = lines
            .into_iter()
            .skip(off)
            .take(h)
            .map(|(_, l)| l)
            .collect();
        draw_lines(f, rows, visible);
    }

    /// The selected line in full (the list cuts it).
    fn context(&self, ctx: &Ctx) -> Line<'static> {
        match self.items(ctx).get(self.cursor) {
            Some(it) => {
                let t = &ctx.theme;
                let mut parts = vec![vec![crate::ui::widgets::Piece::raw(clean_line(
                    &it.words, t.ascii,
                ))]];
                // DESIGN.md §6 Glossary: the word the row shows, when room.
                if let Some(term) = crate::glossary::first_in(&it.words) {
                    parts.push(vec![crate::ui::widgets::Piece::raw(clean_line(
                        &term.line(),
                        t.ascii,
                    ))]);
                }
                crate::ui::widgets::context_clean(parts, t, ctx.size.0)
            }
            None => Line::default(),
        }
    }

    fn help_extra(&self, _ctx: &Ctx) -> Vec<crate::ui::help::Section> {
        vec![crate::glossary::section(crate::glossary::ADVICE)]
    }
}

/// Asks before git hints are turned on. It resolves the code folder and
/// its repository when it opens (`crate::trust::resolve`), shows them,
/// and its yes hands back exactly that.
pub struct TrustDialog {
    root: PathBuf,
    /// What is shown and stored, or why the repository cannot be pinned
    /// (then the yes button refuses).
    shown: Result<crate::trust::Shown, String>,
    /// 0: Not now (the safe choice, focused first), 1: Turn on.
    focus: usize,
}

/// The two sentences of the dialog.
pub const TRUST_TEXT: &str = "Git hints make this tool run read-only git commands in this folder to count changes deepsec has not reviewed. A repository's own git settings can make git run programs, so only do this for code you trust.";

impl TrustDialog {
    /// The dialog for root: resolves the folder and its repository now.
    pub fn new(root: &Path) -> TrustDialog {
        TrustDialog {
            root: root.to_path_buf(),
            shown: crate::trust::resolve(root).map_err(|e| e.to_string()),
            focus: 0,
        }
    }

    /// The dialog for the code folder of these facts; None without one.
    pub fn for_guidance(g: &Guidance) -> Option<TrustDialog> {
        Some(TrustDialog::new(g.root.as_ref()?))
    }

    /// Which button has the focus: 0 not now, 1 turn on.
    pub fn focus(&self) -> usize {
        self.focus
    }
}

impl Screen for TrustDialog {
    fn title(&self) -> String {
        "Git hints".into()
    }

    fn crumbs(&self) -> Vec<String> {
        Vec::new()
    }

    fn keys(&self) -> Vec<KeyId> {
        vec![KeyId::Buttons, KeyId::Press, KeyId::Back]
    }

    fn help_available(&self) -> bool {
        false
    }

    fn overlay(&self) -> bool {
        true
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        match key {
            KeyId::Buttons => {
                self.focus = (self.focus as i32 + horizontal(ev)).clamp(0, 1) as usize;
                Action::None
            }
            // A key held down repeats: only a fresh press turns hints on.
            KeyId::Press if self.focus == 1 && ev.kind == KeyEventKind::Repeat => Action::None,
            KeyId::Press if self.focus == 1 => match &self.shown {
                Ok(shown) => Action::PopWith(Box::new(TrustChoice {
                    root: self.root.clone(),
                    shown: shown.clone(),
                })),
                Err(e) => Action::err(format!(
                    "Git hints stay off: the repository here cannot be pinned ({}).",
                    clean_line(e, _ctx.theme.ascii)
                )),
            },
            KeyId::Press | KeyId::Back => Action::Pop,
            _ => Action::None,
        }
    }

    fn on_quit(&mut self, _ev: &KeyEvent, _ctx: &Ctx) -> Action {
        Action::Pop
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let a = t.ascii;
        let w = (64.min(area.width.saturating_sub(4)) as usize).saturating_sub(4);
        let label = |l: &str| format!("{l:<13}");
        let value_w = w.saturating_sub(13).max(4);
        let shown_root = self.shown.as_ref().map_or(&self.root, |s| &s.root);
        let root = clean_line(&tilde(shown_root), a);
        let (repo, common) = match &self.shown {
            Ok(s) => match &s.repo {
                Some(r) => (
                    clean_line(&tilde(Path::new(&r.git_dir)), a).into_string(),
                    r.common
                        .as_ref()
                        .map(|c| clean_line(&tilde(Path::new(&c.git_dir)), a).into_string()),
                ),
                None => ("none found yet".to_string(), None),
            },
            Err(e) => (format!("cannot tell: {}", clean_line(e, a)), None),
        };
        let row =
            |l: &str, v: &str| Line::raw(format!("{}{}", label(l), fit(v, value_w, Fit::Mid, t)));
        let mut lines: Vec<Line<'static>> =
            vec![row("Code folder", &root), row("Repository", &repo)];
        if let Some(c) = common {
            lines.push(row("Shared with", &c));
        }
        lines.push(Line::default());
        lines.extend(wrap(TRUST_TEXT, w.max(10), 0).into_iter().map(Line::raw));
        lines.push(Line::default());
        lines.push(Line::from(vec![
            button(t, "Not now", self.focus == 0, true),
            Span::raw("   "),
            button(t, "Turn git hints on", self.focus == 1, true),
        ]));
        let inner = dialog(f, area, t, "Turn on git hints?", lines.len() as u16, false);
        lines.truncate(inner.height as usize);
        draw_lines(f, inner, lines);
    }

    fn context(&self, _ctx: &Ctx) -> Line<'static> {
        if self.focus == 0 {
            Line::raw("enter closes; git hints stay off and no git command runs.")
        } else {
            Line::raw("enter turns git hints on for this code folder.")
        }
    }
}

/// Used by Home: the note after its own trust job.
pub(crate) fn trust_result_note(on: bool, result: &Result<(), String>, ascii: bool) -> Action {
    trust_note(
        &TrustDone {
            on,
            result: result.clone(),
        },
        ascii,
    )
}
