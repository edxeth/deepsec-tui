//! The guide (stub): the steps of deepsec in order, what each does and
//! costs, when to repeat it, a daily routine and common mistakes. This file
//! is a working placeholder; the next agent writes the guide behind the
//! same entry point.
//!
//! # Contract
//!
//! - `GuideScreen::new(&Ctx) -> GuideScreen`: pushed from Home's `guide` row
//!   and by `app::guidance::activate` for the screen id `advice::SCREEN_GUIDE`
//!   (the install step, the information reminders, "cannot tell how far
//!   setup got"). No other constructor is called from outside.
//! - The screen reads nothing in the background and changes nothing; esc
//!   goes back.

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::app::ctx::Ctx;
use crate::app::keys::KeyId;
use crate::app::screen::{Action, Screen};
use crate::ui::text::wrap;
use crate::ui::widgets::draw_lines;

/// The guide (stub: one line saying what will be there).
pub struct GuideScreen;

impl GuideScreen {
    pub fn new(_ctx: &Ctx) -> GuideScreen {
        GuideScreen
    }
}

impl Screen for GuideScreen {
    fn title(&self) -> String {
        "Guide".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        vec![KeyId::Back]
    }

    fn on_key(&mut self, key: KeyId, _ev: &KeyEvent, _ctx: &Ctx) -> Action {
        match key {
            KeyId::Back => Action::Pop,
            _ => Action::None,
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, _ctx: &Ctx) {
        let text = "The guide will be here: the steps of deepsec in order, what each costs and when to repeat it.";
        let cells = (area.width as usize).saturating_sub(3).max(10);
        let lines = wrap(text, cells, 0)
            .into_iter()
            .take(area.height as usize)
            .map(|l| Line::raw(format!(" {l}")))
            .collect();
        draw_lines(f, area, lines);
    }
}
