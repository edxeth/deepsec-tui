//! Files that ended in error, records that could not be read, and the
//! full text of one of them (DESIGN.md §8.8 'e', §8.11 'Unreadable
//! records').

use std::sync::Arc;

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::app::ctx::Ctx;
use crate::app::keys::{KeyId, apply_nav, nav};
use crate::app::screen::{Action, Screen};
use crate::ui::clean::clean_line;
use crate::ui::text::{Fit, fit, pad, wrap};
use crate::ui::theme::Theme;
use crate::ui::widgets::{
    Piece, clean_line_of, draw_empty, draw_lines, list_row_of, pane, pane_marks, scroll_offset,
};

use super::data::Data;
use super::detail::{draw_scrolled, scroll, wrap_path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Error(usize),
    Bad(usize),
}

pub struct ErrorsScreen {
    data: Arc<Data>,
    rows: Vec<Row>,
    cursor: usize,
    page: usize,
}

const INTRO: &str = "These files were not investigated because their batch failed. process retries them on its next run.";

/// The width of the run column at 120+ columns (run ids are 31 cells).
const RUN_W: usize = 32;

impl ErrorsScreen {
    pub fn new(data: Arc<Data>) -> Self {
        let mut rows: Vec<Row> = (0..data.errors.len()).map(Row::Error).collect();
        rows.extend((0..data.bad.len()).map(Row::Bad));
        ErrorsScreen {
            data,
            rows,
            cursor: 0,
            page: 10,
        }
    }

    fn lines(&self, t: &Theme, cells: usize, wide: bool) -> (Vec<Line<'static>>, usize) {
        let d = &self.data;
        let text = |s: String| Line::raw(format!(" {s}"));
        let cl = |s: String| Piece::raw(clean_line(&s, t.ascii));
        let mut out: Vec<Line<'static>> = wrap(INTRO, cells.saturating_sub(2), 0)
            .into_iter()
            .map(text)
            .collect();
        out.push(Line::default());
        let mut cur = 0;
        let path_w = |run: bool| cells.saturating_sub(5 + if run { RUN_W + 1 } else { 0 } + 1);
        if d.errors.is_empty() {
            out.push(text("No files ended in error.".into()));
        } else {
            let mut head = format!("   {}", pad("File", path_w(wide) + 2 + 1, t));
            if wide {
                head.push_str("Last run");
            }
            out.push(Line::styled(head, t.dim()));
        }
        let mut section = None;
        for (i, row) in self.rows.iter().enumerate() {
            let selected = i == self.cursor;
            match *row {
                Row::Error(k) => {
                    let e = &d.errors[k];
                    let mut spans = vec![
                        Piece::raw(" "),
                        Piece::new(t.g.err, t.err()),
                        Piece::raw(" "),
                        cl(pad(
                            &fit(&e.path, path_w(wide), Fit::Mid, t),
                            path_w(wide) + 1,
                            t,
                        )),
                    ];
                    if wide {
                        let run = e.run.as_ref().map(|r| r.to_string()).unwrap_or_default();
                        spans.push(cl(fit(&run, RUN_W, Fit::Mid, t)));
                    }
                    if selected {
                        cur = out.len();
                    }
                    out.push(list_row_of(t, selected, true, spans, cells));
                }
                Row::Bad(k) => {
                    let b = &d.bad[k];
                    if section != Some(b.unreadable) {
                        section = Some(b.unreadable);
                        out.push(Line::default());
                        let head = if b.unreadable {
                            "Records that could not be read"
                        } else {
                            "Records read with problems (some findings or fields left out)"
                        };
                        for l in wrap(head, cells.saturating_sub(2), 0) {
                            out.push(Line::styled(format!(" {l}"), t.head()));
                        }
                    }
                    let spans = vec![
                        Piece::raw(" "),
                        Piece::new(t.g.warn, t.warn()),
                        Piece::raw(" "),
                        cl(fit(&b.path, path_w(false), Fit::Mid, t)),
                    ];
                    if selected {
                        cur = out.len();
                    }
                    out.push(list_row_of(t, selected, true, spans, cells));
                    // The error per record (DESIGN.md §8.11), under its path;
                    // the detail on enter holds the whole text.
                    if let Some(m) = b.messages.first() {
                        let m = clean_line(m, t.ascii);
                        let w = cells.saturating_sub(6);
                        out.push(Line::raw(format!("     {}", fit(&m, w, Fit::End, t))));
                    }
                }
            }
        }
        (out, cur)
    }
}

impl Screen for ErrorsScreen {
    fn title(&self) -> String {
        "Files in error".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        if self.rows.is_empty() {
            vec![KeyId::Back, KeyId::Quit]
        } else {
            vec![KeyId::Move, KeyId::Open, KeyId::Back, KeyId::Quit]
        }
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        match key {
            KeyId::Move => {
                if let Some(n) = nav(ev) {
                    self.cursor = apply_nav(self.cursor, self.rows.len(), self.page, n);
                }
                Action::None
            }
            KeyId::Open => match self.rows.get(self.cursor) {
                Some(_) => Action::Push(Box::new(ErrorDetail {
                    data: self.data.clone(),
                    row: self.rows[self.cursor],
                    pos: self.cursor + 1,
                    count: self.rows.len(),
                    off: 0,
                    len: 0,
                    height: 1,
                })),
                None => Action::None,
            },
            KeyId::Back => Action::Pop,
            _ => Action::None,
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let wide = ctx.wide();
        let n = self.data.errors.len();
        let right = format!("{n} {}", if n == 1 { "file" } else { "files" });
        let block = pane(
            t,
            "Files that ended in error",
            Some(clean_line(&right, t.ascii)),
            true,
        );
        let inner = block.inner(area);
        // Rows use the border columns: cursor at b+1 (DESIGN.md §6).
        let rows_area = Rect::new(
            area.x + 1,
            inner.y,
            area.width.saturating_sub(2),
            inner.height,
        );
        if self.rows.is_empty() {
            f.render_widget(block, area);
            draw_empty(
                f,
                inner,
                vec![
                    Line::raw("No files ended in error."),
                    Line::raw("Every record could be read."),
                ],
            );
            return;
        }
        let cells = rows_area.width as usize;
        let (lines, cur) = self.lines(t, cells, wide);
        let h = rows_area.height as usize;
        self.page = h.max(1);
        let off = scroll_offset(cur, lines.len(), h);
        let below = lines.len().saturating_sub(off + h);
        f.render_widget(pane_marks(block, t, true, off, below), area);
        draw_lines(
            f,
            rows_area,
            lines.into_iter().skip(off).take(h).collect::<Vec<_>>(),
        );
    }

    fn context(&self, ctx: &Ctx) -> Line<'static> {
        let t = &ctx.theme;
        match self.rows.get(self.cursor) {
            // Whole values; the context line wraps them (DESIGN.md §4).
            Some(Row::Error(k)) => clean_line_of(vec![
                Piece::raw(&self.data.errors[*k].path),
                Piece::raw("  enter shows what is known"),
            ]),
            Some(Row::Bad(k)) => {
                let b = &self.data.bad[*k];
                let first = b
                    .messages
                    .first()
                    .map(|m| m.replace('\n', " "))
                    .unwrap_or_default();
                clean_line_of(vec![
                    Piece::new(t.g.warn, t.warn()),
                    Piece::raw(clean_line(&format!(" {first}"), t.ascii)),
                ])
            }
            None => Line::default(),
        }
    }
}

/// The whole text of one file in error or one unreadable record.
pub struct ErrorDetail {
    data: Arc<Data>,
    row: Row,
    pos: usize,
    count: usize,
    off: usize,
    len: usize,
    height: usize,
}

const LABEL: usize = 10;

impl ErrorDetail {
    fn lines(&self, cells: usize) -> Vec<Line<'static>> {
        let value_w = cells.saturating_sub(LABEL).max(1);
        let mut out = Vec::new();
        let field = |out: &mut Vec<Line<'static>>, label: &str, rows: Vec<String>| {
            for (i, r) in rows.into_iter().enumerate() {
                let lab = if i == 0 {
                    format!("{label:<LABEL$}")
                } else {
                    " ".repeat(LABEL)
                };
                out.push(Line::raw(format!("{lab}{r}")));
            }
        };
        match self.row {
            Row::Error(k) => {
                let e = &self.data.errors[k];
                field(&mut out, "Path", wrap_path(&e.path, value_w));
                let run = e
                    .run
                    .as_ref()
                    .map(|r| r.to_string())
                    .unwrap_or_else(|| "unknown".into());
                field(&mut out, "Last run", wrap_path(&run, value_w));
                if let Some(s) = &e.scanned_at {
                    field(&mut out, "Scanned", wrap(s, value_w, 0));
                }
                let spots = match e.candidates {
                    1 => "1 candidate spot from the scan".to_string(),
                    n => format!("{n} candidate spots from the scan"),
                };
                field(&mut out, "Spots", wrap(&spots, value_w, 0));
                out.push(Line::default());
                let text = "Why it failed: deepsec 2.3.16 does not save the error message in the file record. The run log of the process run that failed has it, on the line that starts with 'Batch' and says 'failed'. Last run is the newest run that read or scanned this file. The next process run tries this file again.";
                out.extend(wrap(text, cells, 0).into_iter().map(Line::raw));
            }
            Row::Bad(k) => {
                let b = &self.data.bad[k];
                field(&mut out, "Record", wrap_path(&b.path, value_w));
                out.push(Line::default());
                let lead = if b.unreadable {
                    "deepsec-tui could not read this record, so its findings are missing from the list. A record that deepsec is writing during a run can look broken; it reads again when you open findings again."
                } else {
                    "This record was read, but these parts were left out or filled with a default:"
                };
                out.extend(wrap(lead, cells, 0).into_iter().map(Line::raw));
                out.push(Line::default());
                for m in &b.messages {
                    out.extend(wrap(m, cells, 2).into_iter().map(Line::raw));
                }
            }
        }
        out
    }

    fn file_name(&self) -> String {
        let path = match self.row {
            Row::Error(k) => &self.data.errors[k].path,
            Row::Bad(k) => &self.data.bad[k].path,
        };
        path.rsplit('/').next().unwrap_or(path).to_string()
    }
}

impl Screen for ErrorDetail {
    fn title(&self) -> String {
        "Error".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        vec![KeyId::ScrollV, KeyId::Back, KeyId::Quit]
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        match key {
            KeyId::ScrollV => {
                if let Some(n) = nav(ev) {
                    self.off = scroll(self.off, self.len, self.height, n);
                }
                Action::None
            }
            KeyId::Back => Action::Pop,
            _ => Action::None,
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let cells = area.width.saturating_sub(4) as usize;
        let lines = self.lines(cells);
        self.len = lines.len();
        // The title is cut by fit() in the fixed room of the top border;
        // Path or Record below holds the whole value.
        let room = (area.width as usize).saturating_sub(8 + "Error in ".len());
        let title = format!("Error in {}", fit(&self.file_name(), room, Fit::Mid, t));
        self.height = draw_scrolled(
            f,
            area,
            t,
            &clean_line(&title, t.ascii),
            true,
            lines,
            &mut self.off,
        );
    }

    fn context(&self, _ctx: &Ctx) -> Line<'static> {
        let noun = match self.row {
            Row::Error(_) => "File",
            Row::Bad(_) => "Entry",
        };
        Line::raw(format!(
            "{noun} {} of {}. esc goes back to the list.",
            self.pos, self.count
        ))
    }
}
