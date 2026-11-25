//! The whole file list of a file-set recipe, opened with v on the Review:
//! the names deepsec reads and the names left out, each cleaned for the
//! screen (DESIGN.md §6), in a scrolled box like the other detail views.

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::app::ctx::Ctx;
use crate::app::draft::RecipeFiles;
use crate::app::keys::{KeyId, Nav, nav};
use crate::app::screen::{Action, Screen};
use crate::ui::clean::clean_line;
use crate::ui::text::{wrap, wrap_path};
use crate::ui::widgets::{draw_lines, pane, pane_marks};

pub struct FilesView {
    /// The files the Review counted, raw, in their order.
    files: RecipeFiles,
    off: usize,
    len: usize,
    height: usize,
}

impl FilesView {
    pub fn new(files: RecipeFiles) -> Self {
        FilesView {
            files,
            off: 0,
            len: 0,
            height: 1,
        }
    }

    fn lines(&self, cells: usize, ascii: bool) -> Vec<Line<'static>> {
        let (fit, left) = self.files.split();
        let shown = |n: &[u8]| clean_line(&String::from_utf8_lossy(n), ascii).into_string();
        let mut out = Vec::new();
        let total = fit.len() + self.files.later();
        let head = match fit.len() {
            1 => "1 file to read".to_string(),
            n => format!("{n} files to read"),
        };
        let head = if total > fit.len() {
            format!(
                "{head} in this run, of {total} (at most {}; run it again for the next):",
                crate::deepsec::FAILED_LIMIT
            )
        } else {
            format!("{head}:")
        };
        out.extend(wrap(&head, cells, 0).into_iter().map(Line::raw));
        for n in &fit {
            for l in wrap_path(&shown(n), cells.saturating_sub(2)) {
                out.push(Line::raw(format!("  {l}")));
            }
        }
        if !left.is_empty() {
            out.push(Line::default());
            let text = format!(
                "Left out, {} that deepsec-tui does not pass:",
                match left.len() {
                    1 => "1 file".to_string(),
                    n => format!("{n} files"),
                }
            );
            out.extend(wrap(&text, cells, 0).into_iter().map(Line::raw));
            for (n, why) in left {
                for l in wrap_path(&shown(&n), cells.saturating_sub(2)) {
                    out.push(Line::raw(format!("  {l}")));
                }
                for l in wrap(&why, cells.saturating_sub(4), 0) {
                    out.push(Line::raw(format!("    {l}")));
                }
            }
        }
        out
    }
}

impl Screen for FilesView {
    fn title(&self) -> String {
        "Files".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        vec![KeyId::ScrollV, KeyId::Back, KeyId::Quit]
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        match key {
            KeyId::ScrollV => {
                let max = self.len.saturating_sub(self.height);
                let page = self.height.max(1);
                self.off = match nav(ev) {
                    Some(Nav::Up) => self.off.saturating_sub(1),
                    Some(Nav::Down) => (self.off + 1).min(max),
                    Some(Nav::PageUp) => self.off.saturating_sub(page),
                    Some(Nav::PageDown) => (self.off + page).min(max),
                    Some(Nav::First) => 0,
                    Some(Nav::Last) => max,
                    None => self.off,
                };
                Action::None
            }
            KeyId::Back => Action::Pop,
            _ => Action::None,
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let cells = area.width.saturating_sub(4) as usize;
        let lines = self.lines(cells, t.ascii);
        self.len = lines.len();
        let title = clean_line("Files of this check", t.ascii);
        let block = pane(t, &title, None, true);
        let inner = block.inner(area);
        let h = inner.height as usize;
        self.height = h;
        self.off = self.off.min(lines.len().saturating_sub(h));
        let below = lines.len().saturating_sub(self.off + h);
        f.render_widget(pane_marks(block, t, true, self.off, below), area);
        draw_lines(
            f,
            inner,
            lines.into_iter().skip(self.off).take(h).collect::<Vec<_>>(),
        );
    }

    fn context(&self, _ctx: &Ctx) -> Line<'static> {
        Line::raw("deepsec reads only these files, and still skips those its ignore list names.")
    }
}
