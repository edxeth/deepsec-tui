//! Thinking step (DESIGN.md §8.3) from deepsec::thinking_choices: the
//! deepsec default plus the levels the model supports; nothing is mapped.

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use super::form::FormScreen;
use crate::app::ctx::Ctx;
use crate::app::draft::Draft;
use crate::app::keys::{KeyId, apply_nav, nav};
use crate::app::screen::{Action, Screen};
use crate::deepsec::{ThinkingChoices, ThinkingLevel, thinking_choices};
use crate::ui::clean::clean_line;
use crate::ui::text::{pad, wrap};
use crate::ui::widgets::{draw_lines, list_row_cols, pane, pane_marks, row_area, scroll_offset};

/// Label column (DESIGN.md §8.3).
const LABEL_W: usize = 28;

pub struct ThinkingScreen {
    draft: Draft,
    choices: ThinkingChoices,
    pi_default: Option<ThinkingLevel>,
    cursor: usize,
}

impl ThinkingScreen {
    /// pi_levels: the model's levels as Pi reports them (off, max included).
    pub fn new(draft: Draft, pi_levels: &[String], ctx: &Ctx) -> Self {
        let levels: Vec<&str> = pi_levels.iter().map(String::as_str).collect();
        let choices = thinking_choices(&levels);
        let pi_default = ctx
            .config()
            .and_then(|c| c.default_thinking_level.as_deref())
            .and_then(ThinkingLevel::parse)
            .filter(|l| choices.choices.iter().any(|c| c.level == Some(*l)));
        // DESIGN.md §8.3: the level chosen before (back from the form), else
        // Pi's default, else medium or the nearest supported level below
        // it; never the deepsec default row while a level is offered.
        let pos = |l: Option<ThinkingLevel>| {
            l.and_then(|l| choices.choices.iter().position(|c| c.level == Some(l)))
        };
        let below_medium = [
            ThinkingLevel::Medium,
            ThinkingLevel::Low,
            ThinkingLevel::Minimal,
        ]
        .into_iter()
        .find_map(|l| pos(Some(l)));
        let cursor = pos(draft.thinking)
            .or(pos(pi_default))
            .or(below_medium)
            .or_else(|| choices.choices.iter().position(|c| c.level.is_some()))
            .unwrap_or(0);
        ThinkingScreen {
            draft,
            choices,
            pi_default,
            cursor,
        }
    }

    /// The level under the cursor (None = deepsec default, no flag).
    pub fn selected(&self) -> Option<ThinkingLevel> {
        self.choices.choices[self.cursor].level
    }
}

impl Screen for ThinkingScreen {
    fn title(&self) -> String {
        "Thinking".into()
    }

    fn heading(&self) -> String {
        format!("Thinking for {}", self.draft.command.name())
    }

    fn keys(&self) -> Vec<KeyId> {
        vec![KeyId::Move, KeyId::Choose, KeyId::Back, KeyId::Quit]
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        match key {
            KeyId::Move => {
                if let Some(n) = nav(ev) {
                    self.cursor = apply_nav(self.cursor, self.choices.choices.len(), 10, n);
                }
                Action::None
            }
            KeyId::Choose => {
                let mut d = self.draft.clone();
                d.thinking = self.selected();
                Action::Push(Box::new(FormScreen::new(d, ctx)))
            }
            KeyId::Back => {
                let mut d = self.draft.clone();
                d.thinking = self.selected();
                Action::PopWith(Box::new(super::FlowBack(d)))
            }
            _ => Action::None,
        }
    }

    fn on_return(&mut self, value: Box<dyn std::any::Any>, _ctx: &Ctx) -> Action {
        if let Ok(back) = value.downcast::<super::FlowBack>() {
            // Keep the settings made in the form; the level stays this screen's.
            self.draft.values = back.0.values;
            self.draft.pin = back.0.pin;
            // A recipe link the user dropped in the form stays dropped.
            self.draft.recipe = back.0.recipe;
            self.draft.recipe_files = back.0.recipe_files;
        }
        Action::None
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let block = pane(t, "", None, true);
        let inner = block.inner(area);
        let rows = row_area(inner);
        let w = ctx.prose(inner.width as usize);
        let cells = rows.width as usize;
        let slug = clean_line(&self.draft.model_slug().unwrap_or_default(), t.ascii);
        let mut lines: Vec<Line<'static>> = wrap(&format!("Model {slug}"), w, 0)
            .into_iter()
            .map(|l| Line::raw(format!(" {l}")))
            .collect();
        lines.push(Line::default());
        let mut cur_line = 0;
        // Rows from b+4: label 28 (BOLD), then the explanation, which wraps
        // under itself.
        let help_x = 3 + LABEL_W;
        let help_w = cells.saturating_sub(help_x).max(10);
        for (i, c) in self.choices.choices.iter().enumerate() {
            let label = match (c.level, self.pi_default) {
                (Some(l), Some(d)) if l == d => format!("{}  (your Pi default)", c.label),
                _ => c.label.to_string(),
            };
            let help = wrap(c.help, help_w, 0);
            if i == self.cursor {
                cur_line = lines.len();
            }
            let first = vec![
                Span::styled(pad(&label, LABEL_W, t), t.strong()),
                Span::raw(help[0].clone()),
            ];
            lines.push(list_row_cols(t, i == self.cursor, true, None, first, cells));
            for more in help.iter().skip(1) {
                lines.push(Line::raw(format!("{}{more}", " ".repeat(help_x))));
            }
        }
        if !self.choices.unsupported.is_empty() {
            lines.push(Line::default());
            let offered: Vec<&str> = self
                .choices
                .choices
                .iter()
                .filter_map(|c| c.level.map(|l| l.as_str()))
                .collect();
            // The rows above already list what is offered.
            let head = if offered.is_empty() {
                "This model supports no level that deepsec accepts.".to_string()
            } else {
                "Not offered for this model:".to_string()
            };
            for l in wrap(&head, w, 0) {
                lines.push(Line::raw(format!(" {l}")));
            }
            for u in &self.choices.unsupported {
                for l in wrap(
                    &clean_line(&format!("{}: {}", u.level, u.reason), t.ascii),
                    w,
                    2,
                ) {
                    lines.push(Line::raw(format!(" {l}")));
                }
            }
        }
        let h = inner.height as usize;
        let off = scroll_offset(cur_line, lines.len(), h);
        let below = lines.len().saturating_sub(off + h);
        f.render_widget(pane_marks(block, t, true, off, below), area);
        draw_lines(f, rows, lines.into_iter().skip(off).take(h).collect());
    }

    fn context(&self, _ctx: &Ctx) -> Line<'static> {
        Line::raw("Deeper thinking finds subtler problems but takes longer and costs more.")
    }
}
