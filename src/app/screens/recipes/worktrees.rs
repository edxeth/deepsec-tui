//! The worktree list of the recipe Send findings to a worktree
//! (DESIGN.md §8.14): every git worktree of the repository of the
//! project's code folder, read off the interface thread through the
//! trusted git reader (`launch::worktree::offers`). An offered one opens
//! the recipe's settings with `out` = `<worktree>/.deepsec-findings`; one
//! not offered says why. Nothing is written before the Review's Run.

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use super::open::worktree_draft;
use crate::app::ctx::Ctx;
use crate::app::guidance::Request;
use crate::app::keys::{KeyId, apply_nav, nav};
use crate::app::launch::worktree::{FOLDER, MARKER, Offer, offers};
use crate::app::screen::{Action, Msg, Screen};
use crate::app::screens::first_step;
use crate::ui::clean::clean_line;
use crate::ui::text::{Fit, fit, pad, width};
use crate::ui::widgets::{
    Piece, context_clean, draw_empty, draw_lines, list_row_clean, pane, pane_marks, row_area,
    scroll_offset, tilde,
};

/// The most cells the branch column takes.
const BRANCH_W: usize = 24;

/// The answer of the listing job.
struct Listed(Result<Vec<Offer>, String>);

pub struct WorktreesScreen {
    list: Option<Result<Vec<Offer>, String>>,
    cursor: usize,
    page: usize,
    /// A key was pressed: the cursor stays where the user put it.
    touched: bool,
}

impl WorktreesScreen {
    pub fn new() -> WorktreesScreen {
        WorktreesScreen {
            list: None,
            cursor: 0,
            page: 10,
            touched: false,
        }
    }

    fn offers(&self) -> &[Offer] {
        match &self.list {
            Some(Ok(l)) => l,
            _ => &[],
        }
    }

    fn read(&self, ctx: &Ctx) -> Action {
        let req = Request::new(ctx, 0);
        Action::spawn(move |r| {
            r.send(Listed(offers(&req)));
        })
    }

    fn lines(&self, ctx: &Ctx, cells: usize) -> Vec<Line<'static>> {
        let t = &ctx.theme;
        let a = t.ascii;
        let text_w = cells.saturating_sub(3 + 1);
        self.offers()
            .iter()
            .enumerate()
            .map(|(i, o)| {
                let (fact, style) = match &o.refused {
                    Some(_) => ("not offered".to_string(), t.warn()),
                    None => (o.branch.clone(), t.text()),
                };
                let fact = fit(&clean_line(&fact, a), BRANCH_W.min(text_w / 3), Fit::End, t);
                let gap = if fact.is_empty() { 0 } else { 2 };
                let path_w = text_w.saturating_sub(width(&fact) + gap);
                let path = clean_line(&tilde(&o.path), a);
                let path = pad(&fit(&path, path_w, Fit::Mid, t), path_w + gap, t);
                list_row_clean(
                    t,
                    i == self.cursor,
                    true,
                    None,
                    vec![
                        Piece::new(clean_line(&path, a), t.strong()),
                        Piece::new(clean_line(&fact, a), style),
                    ],
                    cells,
                )
            })
            .collect()
    }
}

impl Default for WorktreesScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl Screen for WorktreesScreen {
    fn title(&self) -> String {
        "Worktrees".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        vec![KeyId::Move, KeyId::Open, KeyId::Back, KeyId::Quit]
    }

    fn on_enter(&mut self, ctx: &Ctx) -> Action {
        self.read(ctx)
    }

    fn on_resume(&mut self, ctx: &Ctx) -> Action {
        self.read(ctx)
    }

    fn on_message(&mut self, msg: Msg, _ctx: &Ctx) -> Action {
        if let Ok(l) = msg.downcast::<Listed>() {
            self.list = Some(l.0);
            let n = self.offers().len();
            if !self.touched {
                // On the first one offered.
                self.cursor = self
                    .offers()
                    .iter()
                    .position(|o| o.refused.is_none())
                    .unwrap_or(0);
            }
            self.cursor = self.cursor.min(n.saturating_sub(1));
        }
        Action::None
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        self.touched = true;
        match key {
            KeyId::Move => {
                let n = self.offers().len();
                if let Some(m) = nav(ev) {
                    self.cursor = apply_nav(self.cursor, n, self.page.max(1), m);
                }
                Action::None
            }
            KeyId::Open => match self.offers().get(self.cursor) {
                Some(Offer {
                    refused: Some(why), ..
                }) => Action::warn(format!("This worktree is not offered: {why}.")),
                Some(o) => match worktree_draft(&o.path, ctx) {
                    Ok(d) => Action::Push(first_step(d, ctx)),
                    Err(e) => Action::warn(e),
                },
                None => Action::None,
            },
            KeyId::Back => Action::Pop,
            _ => Action::None,
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let n = self.offers().len();
        let right = match &self.list {
            Some(Ok(_)) if n == 1 => "1 worktree".to_string(),
            Some(Ok(_)) => format!("{n} worktrees"),
            _ => String::new(),
        };
        let block = pane(t, "", Some(clean_line(&right, t.ascii)), true);
        let inner = block.inner(area);
        let h = inner.height as usize;
        self.page = h.max(1);
        let empty = |text: String| {
            vec![
                Line::raw(fit(
                    &clean_line(&text, t.ascii),
                    inner.width as usize,
                    Fit::End,
                    t,
                )),
                Line::raw("esc goes back."),
            ]
        };
        match &self.list {
            None => {
                f.render_widget(block, area);
                draw_empty(
                    f,
                    inner,
                    empty("Reading the worktrees of this repository from git.".into()),
                );
                return;
            }
            Some(Err(e)) => {
                f.render_widget(block, area);
                // The whole reason is on the context line.
                draw_empty(f, inner, empty(format!("No worktree can be listed: {e}.")));
                return;
            }
            Some(Ok(_)) => {}
        }
        let rows = row_area(inner);
        let lines = self.lines(ctx, rows.width as usize);
        let off = scroll_offset(self.cursor, lines.len(), h);
        let below = lines.len().saturating_sub(off + h);
        f.render_widget(pane_marks(block, t, true, off, below), area);
        draw_lines(f, rows, lines.into_iter().skip(off).take(h).collect());
    }

    fn context(&self, ctx: &Ctx) -> Line<'static> {
        let t = &ctx.theme;
        let a = t.ascii;
        let parts = match (&self.list, self.offers().get(self.cursor)) {
            (Some(Err(e)), _) => vec![vec![
                Piece::new(clean_line(t.g.warn, a), t.warn()),
                Piece::raw(clean_line(&format!(" No worktree can be listed: {e}."), a)),
            ]],
            (_, Some(o)) => {
                let mut parts = vec![vec![Piece::raw(clean_line(
                    &o.path.display().to_string(),
                    a,
                ))]];
                match &o.refused {
                    Some(why) => parts.push(vec![
                        Piece::new(clean_line(t.g.warn, a), t.warn()),
                        Piece::raw(clean_line(&format!(" Not offered: {why}."), a)),
                    ]),
                    None => parts.push(vec![Piece::raw(clean_line(
                        &format!(
                            "enter sends the open findings to {FOLDER} there, a folder git ignores through its own {MARKER}. Nothing is written before you run it."
                        ),
                        a,
                    ))]),
                }
                parts
            }
            (Some(Ok(_)), None) => vec![vec![Piece::raw("git lists no worktree here.")]],
            (None, _) => return Line::default(),
        };
        context_clean(parts, t, ctx.size.0)
    }
}
