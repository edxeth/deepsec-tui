//! Recipes (stub): everyday situations that open the right command with
//! its settings filled in. This file is a working placeholder; the next
//! agent builds the screen behind the same two entry points.
//!
//! # Contract
//!
//! - `RecipesScreen::new(&Ctx) -> RecipesScreen`: the list of recipes
//!   (`crate::deepsec::recipes()`), pushed from Home's `recipes` row.
//! - `open_recipe(id: &str, g: &Guidance, ctx: &Ctx) -> Action`: called when
//!   the user activates a next step or reminder whose answer is
//!   `advice::Answer::Recipe(id)` (Enter on the hints list, `w` on Home).
//!   It returns the action that opens that recipe's command flow with the
//!   settings filled in (`deepsec::settings_for`), or a note that says why
//!   it cannot (an unknown id, a missing input). Never a launch: the user
//!   still passes the review step.
//! - The ids come from `crate::advice` (`RECIPE_*`). Several are not (yet)
//!   in the recipe table of `src/deepsec/recipes.rs`, which uses other names
//!   for some: advice `process-waiting` is table `investigate-waiting`;
//!   `rerun-process`, `rerun-direct`, `rerun-revalidate`, `rerun-triage` and
//!   `process-errors` have no table entry. Map or add them.
//! - File sets: for a recipe with a file list (`Recipe::file_list`), take
//!   `g.files.get(list.set)` and pass `SetList::to_check` (relative to
//!   `g.root`, raw bytes; see `app::guidance`). Refuse when the set is
//!   `None`, empty, or not `complete()`; report names that are not UTF-8 or
//!   have leading or trailing spaces (deepsec drops them silently). The count
//!   the reminder showed is `to_check.len()`, so the list must not be
//!   filtered further without saying so.
//! - `g.project` and `g.root` name the project and code folder the facts were
//!   read for; when they differ from `ctx.project`, read again rather than
//!   pass a stale list.

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::app::ctx::Ctx;
use crate::app::guidance::Guidance;
use crate::app::keys::KeyId;
use crate::app::screen::{Action, Screen};
use crate::ui::clean::clean_line;
use crate::ui::text::wrap;
use crate::ui::widgets::draw_lines;

/// The recipes list (stub: one line saying what will be there).
pub struct RecipesScreen {
    /// The recipe id an activation asked for.
    asked: Option<String>,
}

impl RecipesScreen {
    pub fn new(_ctx: &Ctx) -> RecipesScreen {
        RecipesScreen { asked: None }
    }

    /// The id of the recipe this screen was opened for, if any.
    pub fn asked(&self) -> Option<&str> {
        self.asked.as_deref()
    }
}

/// Opens a recipe by id (stub: the recipes screen, naming the recipe).
pub fn open_recipe(id: &str, _g: &Guidance, ctx: &Ctx) -> Action {
    let mut s = RecipesScreen::new(ctx);
    s.asked = Some(id.to_string());
    Action::Push(Box::new(s))
}

impl Screen for RecipesScreen {
    fn title(&self) -> String {
        "Recipes".into()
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

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let name = self.asked.as_deref().map(|id| {
            crate::deepsec::recipe(id)
                .map(|r| r.name.to_string())
                .unwrap_or_else(|| id.to_string())
        });
        let text = match name {
            Some(n) => format!(
                "Recipes will be here. This will open the recipe '{n}' with its settings filled in."
            ),
            None => "Recipes will be here: everyday checks that open a command with its settings filled in.".to_string(),
        };
        let text = clean_line(&text, ctx.theme.ascii).into_string();
        let cells = (area.width as usize).saturating_sub(3).max(10);
        let lines = wrap(&text, cells, 0)
            .into_iter()
            .take(area.height as usize)
            .map(|l| Line::raw(format!(" {l}")))
            .collect();
        draw_lines(f, area, lines);
    }
}
