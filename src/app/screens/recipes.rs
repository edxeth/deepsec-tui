//! Recipes: everyday situations, each opening the right command with its
//! settings filled in (DESIGN.md §8, plan revision 6).
//!
//! # Contract
//!
//! - `RecipesScreen::new(&Ctx)`: the recipes meant for the list
//!   (`Recipe::listed`; the re-run recipes are reached from the advice only),
//!   each with its name, the bare cost mark, its one line and, at the right,
//!   the fact it needs (how many files a change check would pass, the wave of
//!   a new pass) or why it cannot run now. `/` filters. The context line holds
//!   the full description and the reason. Enter opens.
//! - `open_recipe(id, &Guidance, &Ctx) -> Action`: used by this screen and by
//!   Home's next step and hints list. It builds the settings with
//!   `deepsec::settings_for`, loads them the way a preset is loaded
//!   (`FormScreen::apply_settings`), sets the recipe's context values and
//!   `Draft::recipe` / `Draft::recipe_files`, and opens the normal flow
//!   (model and thinking where the command needs them, then the settings
//!   form, then the review). Nothing runs without the review. A recipe that
//!   cannot run now gives a warning note that says why and what to do. The
//!   re-run ids map through `advice::rerun_of`.
//! - A recipe with a file set never puts `files-from` in the draft: the
//!   launch lists the set again, compares it with `Draft::recipe_files` (the
//!   `SetList::to_check` the user saw, raw bytes, names deepsec cannot read
//!   not taken out), writes the list file and fills the field.
//! - A draft with `recipe` set is not recorded as last-used settings, and
//!   the form's preset save drops the recipe's own values.

mod facts;
mod open;
#[cfg(test)]
mod tests;
mod worktrees;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

pub use facts::DiskFacts;
pub(crate) use open::rerun_check_draft;
pub use open::{Blocked, check_base, check_files, check_git, prepare, worktree_draft};

use super::models::smart_match;
use crate::app::ctx::Ctx;
use crate::app::guidance::{self, Guidance, Update};
use crate::app::keys::{KeyId, apply_nav, nav};
use crate::app::screen::{Action, Msg, Screen};
use crate::deepsec::{self, Input, Recipe};
use crate::ui::clean::clean_line;
use crate::ui::text::{Fit, fit, pad, width};
use crate::ui::widgets::{
    Piece, context_clean, draw_empty, draw_lines, filter_context, list_row_clean, pane, pane_marks,
    row_area, scroll_offset,
};

/// The most cells the fact column takes.
const FACT_W: usize = 22;

/// Opens a recipe by id with the facts of the guidance (Home's next step
/// and hints list). See the module docs.
pub fn open_recipe(id: &str, g: &Guidance, ctx: &Ctx) -> Action {
    open::open_with(id, Some(g), None, ctx)
}

/// The facts of one recipe at the right of its row.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Fact {
    None,
    Ready(String),
    Blocked(Blocked),
}

/// Background results of this screen, with the generation they answer.
struct DiskMsg(u64, DiskFacts);

pub struct RecipesScreen {
    rows: Vec<&'static Recipe>,
    /// Index into rows.
    cursor: usize,
    filter: String,
    typing: bool,
    page: usize,
    /// The guidance requests; the workspace facts carry the same
    /// generation.
    gather: guidance::Gather,
    /// The refresh while the screen is on top (guidance::watch): a look
    /// on a timer and on focus, a quiet reading on a change.
    watch: guidance::watch::Watch,
    guidance: Option<Guidance>,
    disk: Option<DiskFacts>,
    /// A key was pressed: the cursor stays where the user put it.
    touched: bool,
}

impl RecipesScreen {
    pub fn new(_ctx: &Ctx) -> RecipesScreen {
        RecipesScreen {
            rows: deepsec::recipes().iter().filter(|r| r.listed).collect(),
            cursor: 0,
            filter: String::new(),
            typing: false,
            page: 10,
            gather: guidance::Gather::default(),
            watch: guidance::watch::Watch::default(),
            guidance: None,
            disk: None,
            touched: false,
        }
    }

    /// Final check item 3: until the first key the cursor follows the
    /// facts as they arrive: on the recipe the next step names, else on
    /// the first recipe that can run now (`runs_now`).
    fn place_cursor(&mut self, ctx: &Ctx) {
        if self.touched || !self.filter.is_empty() {
            return;
        }
        let named = self
            .guidance
            .as_ref()
            .and_then(|g| g.advice.next.as_ref())
            .and_then(|s| match s.answer {
                crate::advice::Answer::Recipe(id) => Some(id),
                _ => None,
            });
        let at = named
            .and_then(|id| self.rows.iter().position(|r| r.id == id))
            .or_else(|| self.rows.iter().position(|r| self.runs_now(r, ctx)));
        if let Some(i) = at {
            self.cursor = i;
        }
    }

    /// Whether a recipe has something to do now, by the facts read so far.
    fn runs_now(&self, r: &Recipe, ctx: &Ctx) -> bool {
        use deepsec::recipe_ids as ids;
        match r.id {
            ids::FIRST_AUDIT => ctx.workspace.is_none(),
            // Only when the next step names it (a setup that stopped).
            ids::CONTINUE_SETUP => false,
            ids::PROCESS_WAITING => {
                check_base(r, ctx).is_ok() && self.waiting().is_some_and(|n| n > 0)
            }
            _ if r.inputs.contains(&Input::Wave) => {
                check_base(r, ctx).is_ok()
                    && matches!(self.disk.as_ref().map(|d| &d.pass), Some(Ok(_)))
            }
            _ => match self.fact(r, ctx) {
                Fact::Blocked(_) => false,
                Fact::Ready(_) => true,
                Fact::None => r.file_list.is_none(),
            },
        }
    }

    /// Files that wait for their first AI review, when read.
    fn waiting(&self) -> Option<usize> {
        self.disk
            .as_ref()
            .and_then(|d| d.waiting.as_ref().ok().copied())
    }

    /// Read the facts again: the guidance and the workspace facts.
    fn refresh(&mut self, ctx: &Ctx) -> Action {
        self.watch.read_now();
        let req = self.gather.next(ctx);
        let job = guidance::job(req);
        self.with_disk(job, ctx)
    }

    /// A guidance job and the workspace facts of the same generation.
    fn with_disk(&self, job: Action, ctx: &Ctx) -> Action {
        let generation = self.gather.generation();
        let mut out = vec![job];
        if let (Some(ws), Some(p)) = (ctx.workspace.clone(), ctx.project.clone()) {
            out.push(Action::spawn(move |r| {
                r.send(DiskMsg(generation, facts::read(&ws, &p)));
            }));
        }
        Action::Batch(out)
    }

    /// The look of the refresh, on a tick, a focus report or a key. A
    /// gathering it starts reads the guidance only; the workspace facts
    /// follow when it saw a change.
    fn look(&mut self, ctx: &Ctx, how: guidance::watch::Cause) -> Action {
        let shown = self
            .guidance
            .as_ref()
            .map(|g| (g.project.clone(), g.root.clone()));
        let gather = &mut self.gather;
        let mut full = false;
        let make = |f: bool| match (f, shown) {
            (false, Some((project, root))) => {
                guidance::Request::for_project(ctx, gather.generation(), project, root)
            }
            _ => {
                full = true;
                gather.next(ctx)
            }
        };
        match self.watch.on(how, self.guidance.as_ref(), make) {
            Some(job) if full => self.with_disk(job, ctx),
            Some(job) => job,
            None => Action::None,
        }
    }

    fn matches(&self, r: &Recipe) -> bool {
        self.filter.is_empty()
            || smart_match(r.name, &self.filter)
            || smart_match(r.when, &self.filter)
    }

    /// Indices of the rows the filter keeps.
    fn visible(&self) -> Vec<usize> {
        (0..self.rows.len())
            .filter(|&i| self.matches(self.rows[i]))
            .collect()
    }

    /// The recipe under the cursor, when the filter shows it.
    pub fn selected(&self) -> Option<&'static Recipe> {
        self.visible()
            .contains(&self.cursor)
            .then(|| self.rows[self.cursor])
    }

    fn snap_cursor(&mut self) {
        let vis = self.visible();
        if !vis.contains(&self.cursor)
            && let Some(&first) = vis.first()
        {
            self.cursor = first;
        }
    }

    fn move_cursor(&mut self, ev: &KeyEvent) {
        let vis = self.visible();
        let Some(n) = nav(ev) else { return };
        let pos = vis.iter().position(|&i| i == self.cursor).unwrap_or(0);
        // Each recipe takes two rows.
        let page = (self.page / 2).max(1);
        if let Some(&i) = vis.get(apply_nav(pos, vis.len(), page, n)) {
            self.cursor = i;
        }
    }

    fn fact(&self, r: &Recipe, ctx: &Ctx) -> Fact {
        if let Err(b) = check_base(r, ctx) {
            return Fact::Blocked(b);
        }
        if r.id == deepsec::recipe_ids::WORKTREE_FINDINGS {
            // The worktrees are listed with git once it is opened.
            return match check_git(self.guidance.as_ref(), open::WORKTREES_UNLISTED, ctx) {
                Ok(_) => Fact::None,
                Err(b) => Fact::Blocked(b),
            };
        }
        if r.file_list.is_some() {
            return match check_files(r, self.guidance.as_ref(), self.disk.as_ref(), ctx) {
                // Owner decision: at most 50 per run, the rest next time.
                Ok(Some(s)) if s.to_check_total > s.to_check.len() => Fact::Ready(format!(
                    "{} of {}",
                    s.to_check.len(),
                    files(s.to_check_total)
                )),
                Ok(Some(s)) => Fact::Ready(files(s.to_check.len())),
                Ok(None) => Fact::None,
                Err(b) => Fact::Blocked(b),
            };
        }
        if r.inputs.contains(&Input::Wave) {
            return match self.disk.as_ref().map(|d| &d.pass) {
                None => Fact::Ready("reading".into()),
                Some(Ok(p)) if p.continues => {
                    Fact::Ready(format!("pass {}: {} left", p.wave, p.left))
                }
                Some(Ok(p)) => Fact::Ready(format!("new pass {}", p.wave)),
                Some(Err(e)) => Fact::Blocked(Blocked {
                    short: "cannot read".into(),
                    long: format!("The wave number of a new pass cannot be read: {e}"),
                }),
            };
        }
        Fact::None
    }

    /// The names of the files a recipe would pass, for the context line.
    fn file_names(&self, r: &Recipe, ctx: &Ctx) -> Option<String> {
        let s = check_files(r, self.guidance.as_ref(), self.disk.as_ref(), ctx).ok()??;
        let names: Vec<String> = s
            .to_check
            .iter()
            .take(5)
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let more = s.to_check.len().saturating_sub(names.len());
        let mut text = format!("Files: {}", names.join(", "));
        if more > 0 {
            text.push_str(&format!(" and {more} more"));
        }
        Some(text)
    }

    fn lines(&self, ctx: &Ctx, cells: usize) -> (Vec<Line<'static>>, usize) {
        let t = &ctx.theme;
        let a = t.ascii;
        let mut out = Vec::new();
        let mut cur = 0;
        // b+1 cursor, b+2 mark, b+4 text; one cell of right padding.
        let text_w = cells.saturating_sub(3 + 1);
        for i in self.visible() {
            let r = self.rows[i];
            let sel = i == self.cursor;
            if sel {
                cur = out.len();
            }
            let (fact, style) = match self.fact(r, ctx) {
                Fact::None => (String::new(), t.text()),
                Fact::Ready(s) => (s, t.text()),
                Fact::Blocked(b) => (b.short, t.warn()),
            };
            let fact = fit(&clean_line(&fact, a), FACT_W.min(text_w / 3), Fit::End, t);
            let gap = if fact.is_empty() { 0 } else { 2 };
            let name_w = text_w.saturating_sub(width(&fact) + gap);
            let name = pad(&fit(r.name, name_w, Fit::End, t), name_w + gap, t);
            let mark = r
                .costs_money()
                .then(|| Piece::new(clean_line(t.g.cost, a), t.cost()));
            out.push(list_row_clean(
                t,
                sel,
                true,
                mark,
                vec![
                    Piece::new(clean_line(&name, a), t.strong()),
                    Piece::new(clean_line(&fact, a), style),
                ],
                cells,
            ));
            let when = fit(r.when, text_w.saturating_sub(2), Fit::End, t);
            let mut second = list_row_clean(
                t,
                sel,
                true,
                None,
                vec![Piece::raw(clean_line(&format!("  {when}"), a))],
                cells,
            );
            // One cursor per recipe: on its first row.
            if let Some(c) = second.spans.first_mut() {
                c.content = " ".into();
            }
            out.push(second);
        }
        (out, cur)
    }
}

/// Which pass a new-pass run takes, in words.
fn pass_words(p: &facts::Pass) -> String {
    if p.continues {
        format!(
            "Continues pass {}: {} of {} left.",
            p.wave,
            p.left,
            files(p.records)
        )
    } else {
        format!(
            "Starts pass {}: every file is read again ({}).",
            p.wave,
            files(p.records)
        )
    }
}

/// What the new-pass recipe says while files wait for their first review.
fn waiting_first(n: usize) -> String {
    let (files, wait) = if n == 1 {
        ("1 file".to_string(), "waits")
    } else {
        (format!("{n} files"), "wait")
    };
    format!(
        " {files} {wait} for their first AI review: investigate those first with the recipe Investigate waiting files; a pass reads files that were reviewed already."
    )
}

fn files(n: usize) -> String {
    if n == 1 {
        "1 file".into()
    } else {
        format!("{n} files")
    }
}

impl Screen for RecipesScreen {
    fn title(&self) -> String {
        "Recipes".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        if self.typing {
            return vec![KeyId::Keep, KeyId::Clear, KeyId::F1Help];
        }
        vec![
            KeyId::Move,
            KeyId::Open,
            KeyId::Back,
            KeyId::Filter,
            KeyId::Quit,
        ]
    }

    fn typing(&self) -> bool {
        self.typing
    }

    fn on_enter(&mut self, ctx: &Ctx) -> Action {
        self.refresh(ctx)
    }

    fn on_resume(&mut self, ctx: &Ctx) -> Action {
        self.refresh(ctx)
    }

    fn on_tick(&mut self, ctx: &Ctx) -> Action {
        self.look(ctx, guidance::watch::Cause::Tick)
    }

    fn on_focus(&mut self, ctx: &Ctx) -> Action {
        self.look(ctx, guidance::watch::Cause::Focus)
    }

    fn on_message(&mut self, msg: Msg, ctx: &Ctx) -> Action {
        let msg = match msg.downcast::<Update>() {
            Ok(u) => {
                if self.gather.takes(&u) {
                    self.guidance = Some(u.guidance);
                    self.place_cursor(ctx);
                }
                return Action::None;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<guidance::watch::Looked>() {
            Ok(l) if self.watch.looked(&l) => {
                let req = self.gather.next(ctx);
                let job = self.watch.gather_with(req);
                return self.with_disk(job, ctx);
            }
            Ok(_) => return Action::None,
            Err(m) => m,
        };
        let msg = match msg.downcast::<guidance::watch::Gathered>() {
            Ok(g) => {
                if let Some(u) = self.watch.gathered(*g)
                    && self.gather.takes(&u)
                {
                    self.guidance = Some(u.guidance);
                    self.place_cursor(ctx);
                }
                return Action::None;
            }
            Err(m) => m,
        };
        if let Ok(d) = msg.downcast::<DiskMsg>()
            && d.0 == self.gather.generation()
        {
            self.disk = Some(d.1);
            self.place_cursor(ctx);
        }
        Action::None
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        self.touched = true;
        // A key after an idle spell catches the refresh up first.
        let caught = self.look(ctx, guidance::watch::Cause::Key);
        let a = match key {
            KeyId::Move => {
                self.move_cursor(ev);
                Action::None
            }
            KeyId::Open => match self.selected() {
                // The filter never opens a hidden row.
                Some(r) => open::open_with(r.id, self.guidance.as_ref(), self.disk.as_ref(), ctx),
                None => Action::None,
            },
            KeyId::Filter => {
                self.typing = true;
                Action::None
            }
            KeyId::Back if !self.filter.is_empty() => {
                self.filter.clear();
                Action::None
            }
            KeyId::Back => Action::Pop,
            _ => Action::None,
        };
        match caught {
            Action::None => a,
            c => Action::Batch(vec![c, a]),
        }
    }

    fn on_text(&mut self, ev: &KeyEvent, ctx: &Ctx) -> Action {
        // Typing in the filter is keys too (see on_key).
        let caught = self.look(ctx, guidance::watch::Cause::Key);
        match ev.code {
            KeyCode::Esc => {
                self.filter.clear();
                self.typing = false;
            }
            KeyCode::Enter => self.typing = false,
            KeyCode::Backspace => {
                self.filter.pop();
                self.snap_cursor();
            }
            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
                self.move_cursor(ev)
            }
            KeyCode::Char(c) => {
                self.filter.push(c);
                self.snap_cursor();
            }
            _ => {}
        }
        caught
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let total = self.rows.len();
        let vis = self.visible().len();
        let right = if self.filter.is_empty() {
            format!("{total} recipes")
        } else {
            format!("{vis} of {total} match")
        };
        let block = pane(t, "", Some(clean_line(&right, t.ascii)), true);
        let inner = block.inner(area);
        let h = inner.height as usize;
        self.page = h.max(1);
        if vis == 0 {
            f.render_widget(block, area);
            let text = format!(
                "No recipes match \"{}\".",
                clean_line(&self.filter, t.ascii)
            );
            draw_empty(
                f,
                inner,
                vec![
                    Line::raw(fit(&text, inner.width as usize, Fit::Mid, t)),
                    Line::raw("esc clears the filter."),
                ],
            );
            return;
        }
        let rows = row_area(inner);
        let (lines, cur) = self.lines(ctx, rows.width as usize);
        // The two rows of the selected recipe stay in view.
        let mut off = scroll_offset(cur, lines.len(), h);
        if h >= 2 && cur + 1 >= off + h {
            off = cur + 2 - h;
        }
        let below = lines.len().saturating_sub(off + h);
        f.render_widget(pane_marks(block, t, true, off, below), area);
        draw_lines(f, rows, lines.into_iter().skip(off).take(h).collect());
    }

    fn context(&self, ctx: &Ctx) -> Line<'static> {
        let t = &ctx.theme;
        let a = t.ascii;
        if self.typing || !self.filter.is_empty() {
            let vis = self.visible().len();
            return filter_context(t, &self.filter, vis, self.rows.len(), "recipes");
        }
        let Some(r) = self.selected() else {
            return Line::default();
        };
        let mut parts = vec![vec![Piece::raw(clean_line(r.when, a))]];
        match self.fact(r, ctx) {
            Fact::Blocked(b) => parts.push(vec![
                Piece::new(clean_line(t.g.warn, a), t.warn()),
                Piece::raw(clean_line(&format!(" {}", b.long), a)),
            ]),
            Fact::Ready(_) | Fact::None => {
                if let Some(names) = self.file_names(r, ctx) {
                    parts.push(vec![Piece::raw(clean_line(&names, a))]);
                }
                if r.inputs.contains(&Input::Wave)
                    && let Some(Ok(p)) = self.disk.as_ref().map(|d| &d.pass)
                {
                    // A pass reads reviewed files again: files that never had
                    // a review come first (final check item 3).
                    if let Some(n) = self.waiting().filter(|n| *n > 0) {
                        parts.push(vec![
                            Piece::new(clean_line(t.g.warn, a), t.warn()),
                            Piece::raw(clean_line(&waiting_first(n), a)),
                        ]);
                    }
                    parts.push(vec![Piece::raw(clean_line(&pass_words(p), a))]);
                }
            }
        }
        if r.costs_money() {
            parts.push(vec![
                Piece::new(clean_line(t.g.cost, a), t.cost()),
                Piece::raw(" Uses AI and costs money."),
            ]);
        }
        // DESIGN.md §6 Glossary: a word the row shows, when there is room.
        let fact = match self.fact(r, ctx) {
            Fact::Ready(s) => s,
            Fact::Blocked(b) => b.short,
            Fact::None => String::new(),
        };
        if let Some(term) = crate::glossary::first_in(&format!("{} {} {fact}", r.name, r.when)) {
            parts.push(vec![Piece::raw(clean_line(&term.line(), a))]);
        }
        context_clean(parts, t, ctx.size.0)
    }

    fn help_extra(&self, _ctx: &Ctx) -> Vec<crate::ui::help::Section> {
        use crate::glossary::{LEFT_OUT, PASS};
        vec![crate::glossary::section(&[&LEFT_OUT, &PASS])]
    }
}
