//! The guide (DESIGN.md §8.13): docs/GUIDE.md inside the app. The file is
//! embedded at build time, so the screen and the document cannot drift; a
//! small renderer (`ui::markdown`) draws it at the prose width.
//!
//! # Contract
//!
//! - `GuideScreen::new(&Ctx) -> GuideScreen`: the guide from its top. Pushed
//!   from Home's `guide` row and by `app::guidance::activate` for the screen
//!   id `advice::SCREEN_GUIDE` (the install step, the information reminders,
//!   "cannot tell how far setup got").
//! - `GuideScreen::at_section(&Ctx, id) -> GuideScreen`: the guide opened at
//!   one section. The ids are those of [section_ids] (the heading's words,
//!   lower case, joined with '-', without the section number), for example
//!   `how-the-tool-guides-you`, `routines`, `for-a-pull-request`,
//!   `before-a-push`, `common-mistakes`, `cheat-sheet`. An unknown id opens
//!   the top and says so on the context line. A test keeps the ids that
//!   other code may name ([STABLE_IDS]) present in the guide.
//! - The screen reads nothing in the background and changes nothing; esc
//!   goes back (after it cleared a search, closed the contents list, or
//!   moved the focus from the contents list back to the text).
//!
//! # Layout
//!
//! At 120 columns and more: the box `Contents` (32 cells) on the left, the
//! text in an untitled box beside it; tab moves the focus between them.
//! Below 120 columns the text takes the whole body and tab shows the
//! contents in its place. In the list, enter jumps to the section under the
//! cursor and gives the focus back to the text. `/` searches (smart case,
//! like the filters): the current match is reversed, the others are
//! underlined, the context line holds the count; n and N jump between
//! matches. Matches are found in the rendered rows, so words split by a
//! wrap are not found as one.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::ctx::Ctx;
use crate::app::keys::{KeyId, Nav, apply_nav, nav};
use crate::app::screen::{Action, Screen};
use crate::ui::clean::clean_line;
use crate::ui::markdown::{self, Block, Doc};
use crate::ui::text::{Fit, fit};
use crate::ui::theme::Theme;
use crate::ui::widgets::{draw_lines, list_row_cols, pane, pane_marks, row_area, scroll_offset};

/// docs/GUIDE.md, as built into the program.
pub const SOURCE: &str = include_str!("../../../docs/GUIDE.md");

/// Width of the contents box at 120 columns and more.
const CONTENTS_CELLS: u16 = 32;

/// Section ids that code or documents may name; a test keeps them in the
/// guide.
pub const STABLE_IDS: &[&str] = &[
    SETUP_SECTION,
    "how-the-tool-guides-you",
    "the-steps-in-order",
    "routines",
    "before-a-commit",
    "before-a-push",
    "for-a-pull-request",
    "common-mistakes",
    "cheat-sheet",
];

/// The section on setup, which the advice opens after a pause at the
/// coverage check (`advice::SCREEN_GUIDE_SETUP`).
pub const SETUP_SECTION: &str = "setup-continue-an-init-that-stopped";

/// The ids of the guide's sections, in order (see the module docs).
pub fn section_ids() -> Vec<String> {
    markdown::headings(&markdown::parse(SOURCE))
        .into_iter()
        .map(|(id, _, _)| id)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Text,
    Contents,
}

/// One match of the search: a row and a range of characters in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Match {
    line: usize,
    start: usize,
    len: usize,
}

pub struct GuideScreen {
    /// (id, title, level) of every heading of level 2 and more: the
    /// contents list.
    entries: Vec<(String, String, u8)>,
    blocks: Vec<Block>,
    doc: Doc,
    /// The width and glyph set the doc was rendered for.
    doc_key: Option<(usize, bool)>,
    top: usize,
    view_h: usize,
    focus: Focus,
    /// Below 120 columns: the contents list shows in place of the text.
    contents_open: bool,
    cursor: usize,
    query: String,
    typing: bool,
    matches: Vec<Match>,
    current: usize,
    /// The first row shown when the search started (esc goes back there).
    origin: usize,
    /// The section to open at, applied at the first rendering.
    pending: Option<String>,
    /// After a jump near the end, where the section cannot be the first
    /// row: (the first row then, the section in doc.sections). It names the
    /// current section until the view moves.
    anchor: Option<(usize, usize)>,
}

impl GuideScreen {
    pub fn new(_ctx: &Ctx) -> GuideScreen {
        GuideScreen::from_source(SOURCE)
    }

    /// The guide opened at a section (module docs).
    pub fn at_section(ctx: &Ctx, id: &str) -> GuideScreen {
        let mut g = GuideScreen::new(ctx);
        g.pending = Some(id.to_string());
        g
    }

    /// A guide of any text (tests).
    pub(crate) fn from_source(src: &str) -> GuideScreen {
        let blocks = markdown::parse(src);
        let entries = markdown::headings(&blocks)
            .into_iter()
            .filter(|(_, _, level)| *level >= 2)
            .collect();
        GuideScreen {
            entries,
            blocks,
            doc: Doc::default(),
            doc_key: None,
            top: 0,
            view_h: 1,
            focus: Focus::Text,
            contents_open: false,
            cursor: 0,
            query: String::new(),
            typing: false,
            matches: Vec::new(),
            current: 0,
            origin: 0,
            pending: None,
            anchor: None,
        }
    }

    /// The first row shown.
    #[cfg(test)]
    pub(crate) fn top(&self) -> usize {
        self.top
    }

    /// The rows of the rendered guide as plain text.
    #[cfg(test)]
    pub(crate) fn rows(&self) -> &[String] {
        &self.doc.plain
    }

    /// The number of matches and the current one (1-based), if any.
    #[cfg(test)]
    pub(crate) fn match_count(&self) -> (usize, Option<usize>) {
        let cur = (!self.matches.is_empty()).then_some(self.current + 1);
        (self.matches.len(), cur)
    }

    /// The row of the current match.
    pub(crate) fn match_line(&self) -> Option<usize> {
        self.matches.get(self.current).map(|m| m.line)
    }

    /// The row a section starts on, by id.
    #[cfg(test)]
    pub(crate) fn section_line(&self, id: &str) -> Option<usize> {
        self.doc
            .sections
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.line)
    }

    fn contents_active(&self) -> bool {
        self.focus == Focus::Contents || self.contents_open
    }

    /// Render for this width and glyph set unless done already. The first
    /// row keeps its section across a new width.
    fn ensure(&mut self, cells: usize, theme: &Theme) {
        let key = (cells, theme.ascii);
        if self.doc_key == Some(key) {
            return;
        }
        let at = if self.doc_key.is_some() && self.top > 0 {
            self.section_index_at(self.top)
        } else {
            None
        };
        self.doc = markdown::render(&self.blocks, cells, theme);
        self.doc_key = Some(key);
        self.top = match at {
            Some(i) => self.doc.sections[i].line,
            None => 0,
        };
        self.anchor = None;
        let pending = self.pending.take();
        self.refind(false);
        if let Some(id) = pending
            && let Some(i) = self.doc.sections.iter().position(|s| s.id == id)
        {
            self.jump_to_section(i);
        }
        self.clamp();
    }

    /// Render from the screen size when nothing was drawn yet (a key before
    /// the first frame).
    fn ensure_for_size(&mut self, ctx: &Ctx) {
        if self.doc_key.is_some() {
            return;
        }
        let (cols, rows) = ctx.size;
        let box_w = if ctx.wide() {
            cols.saturating_sub(CONTENTS_CELLS)
        } else {
            cols
        };
        // Header, context line and hints; the box's two borders and two
        // cells of padding.
        self.view_h = rows.saturating_sub(3 + 2).max(1) as usize;
        let cells = ctx.prose(box_w.saturating_sub(4).max(1) as usize);
        self.ensure(cells, &ctx.theme);
    }

    fn max_top(&self) -> usize {
        self.doc.lines.len().saturating_sub(self.view_h)
    }

    fn clamp(&mut self) {
        self.top = self.top.min(self.max_top());
    }

    /// Scroll so that a row is in view, a third from the top when it moves.
    fn show(&mut self, line: usize) {
        if line < self.top || line >= self.top + self.view_h {
            self.top = line.saturating_sub(self.view_h / 3);
        }
        self.clamp();
    }

    /// The index in doc.sections of the section that holds a row.
    fn section_index_at(&self, row: usize) -> Option<usize> {
        self.doc.sections.iter().rposition(|s| s.line <= row)
    }

    /// The section shown now: the one jumped to while the view stays
    /// there, else the one that holds the first row.
    fn current_section(&self) -> Option<usize> {
        match self.anchor {
            Some((top, i)) if top == self.top => Some(i),
            _ => self.section_index_at(self.top),
        }
    }

    fn jump_to_section(&mut self, i: usize) {
        self.top = self.doc.sections[i].line;
        self.clamp();
        self.anchor = Some((self.top, i));
    }

    /// The contents entry of the current section.
    fn entry_at_top(&self) -> usize {
        let Some(i) = self.current_section() else {
            return 0;
        };
        let id = &self.doc.sections[i].id;
        self.entries
            .iter()
            .position(|(e, _, _)| e == id)
            .unwrap_or(0)
    }

    fn jump(&mut self, entry: usize) {
        let Some((id, _, _)) = self.entries.get(entry) else {
            return;
        };
        if let Some(i) = self.doc.sections.iter().position(|s| &s.id == id) {
            self.jump_to_section(i);
        }
    }

    /// Find the query in the rendered rows. With `from_origin` the current
    /// match is the first one at or after the row the search started on.
    fn refind(&mut self, from_origin: bool) {
        let keep = self.matches.get(self.current).copied();
        self.matches.clear();
        if self.query.is_empty() {
            self.current = 0;
            return;
        }
        let q: Vec<char> = self.query.chars().collect();
        let case = q.iter().any(|c| c.is_uppercase());
        for (line, row) in self.doc.plain.iter().enumerate() {
            for start in find_all(row, &q, case) {
                self.matches.push(Match {
                    line,
                    start,
                    len: q.len(),
                });
            }
        }
        self.current = if from_origin {
            self.matches
                .iter()
                .position(|m| m.line >= self.origin)
                .unwrap_or(0)
        } else {
            keep.and_then(|k| self.matches.iter().position(|m| m.line >= k.line))
                .unwrap_or(0)
        };
    }

    fn step_match(&mut self, back: bool) {
        let n = self.matches.len();
        if n == 0 {
            return;
        }
        self.current = if back {
            (self.current + n - 1) % n
        } else {
            (self.current + 1) % n
        };
        let line = self.matches[self.current].line;
        self.show(line);
    }

    fn clear_search(&mut self) {
        self.query.clear();
        self.matches.clear();
        self.current = 0;
        self.typing = false;
    }

    fn scroll(&mut self, n: Nav) {
        let page = self.view_h.max(1);
        self.top = match n {
            Nav::Up => self.top.saturating_sub(1),
            Nav::Down => self.top + 1,
            Nav::PageUp => self.top.saturating_sub(page),
            Nav::PageDown => self.top + page,
            Nav::First => 0,
            Nav::Last => self.max_top(),
        };
        self.clamp();
    }

    /// A row with the search matches marked: the current one reversed, the
    /// others underlined.
    fn marked(&self, row: usize, theme: &Theme) -> Line<'static> {
        let line = &self.doc.lines[row];
        let ms: Vec<(usize, Match)> = self
            .matches
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, m)| m.line == row)
            .collect();
        if ms.is_empty() {
            return line.clone();
        }
        let mut chars: Vec<(char, Style)> = line
            .spans
            .iter()
            .flat_map(|s| s.content.chars().map(move |c| (c, s.style)))
            .collect();
        for (i, m) in ms {
            let mark = if i == self.current {
                theme.sel()
            } else {
                theme.found()
            };
            for c in chars.iter_mut().skip(m.start).take(m.len) {
                c.1 = c.1.patch(mark);
            }
        }
        let mut spans: Vec<Span<'static>> = Vec::new();
        for (c, st) in chars {
            match spans.last_mut() {
                Some(last) if last.style == st => last.content.to_mut().push(c),
                _ => spans.push(Span::styled(c.to_string(), st)),
            }
        }
        Line::from(spans)
    }

    fn draw_text(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx, focused: bool) {
        let t = &ctx.theme;
        let block = pane(t, "", None, focused);
        let inner = block.inner(area);
        self.view_h = (inner.height as usize).max(1);
        self.ensure(ctx.prose((inner.width as usize).max(1)), t);
        self.clamp();
        let h = inner.height as usize;
        let below = self.doc.lines.len().saturating_sub(self.top + h);
        f.render_widget(pane_marks(block, t, focused, self.top, below), area);
        let rows: Vec<Line<'static>> = (self.top..self.doc.lines.len().min(self.top + h))
            .map(|r| self.marked(r, t))
            .collect();
        draw_lines(f, inner, rows);
    }

    fn draw_contents(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx, focused: bool) {
        let t = &ctx.theme;
        if !focused {
            self.cursor = self.entry_at_top();
        }
        let block = pane(t, "Contents", None, focused);
        let inner = block.inner(area);
        let rows = row_area(inner);
        let cells = rows.width as usize;
        let h = inner.height as usize;
        let n = self.entries.len();
        self.cursor = self.cursor.min(n.saturating_sub(1));
        let off = scroll_offset(self.cursor, n, h);
        let below = n.saturating_sub(off + h);
        f.render_widget(pane_marks(block, t, focused, off, below), area);
        let lines = self
            .entries
            .iter()
            .enumerate()
            .skip(off)
            .take(h)
            .map(|(i, (_, title, level))| {
                let indent = if *level > 2 { 2 } else { 0 };
                let room = cells.saturating_sub(3 + 1 + indent);
                let text = format!("{}{}", " ".repeat(indent), fit(title, room, Fit::End, t));
                let style = if *level == 2 { t.strong() } else { t.text() };
                list_row_cols(
                    t,
                    i == self.cursor,
                    focused,
                    None,
                    vec![Span::styled(text, style)],
                    cells,
                )
            })
            .collect();
        draw_lines(f, rows, lines);
    }
}

/// Character starts of the non-overlapping matches of q in row; without
/// case, letters match in either case.
fn find_all(row: &str, q: &[char], case: bool) -> Vec<usize> {
    let chars: Vec<char> = row.chars().collect();
    let same = |a: char, b: char| {
        if case {
            a == b
        } else {
            a == b || a.to_lowercase().eq(b.to_lowercase())
        }
    };
    let mut out = Vec::new();
    if q.is_empty() || chars.len() < q.len() {
        return out;
    }
    let mut i = 0;
    while i + q.len() <= chars.len() {
        if q.iter().enumerate().all(|(k, c)| same(chars[i + k], *c)) {
            out.push(i);
            i += q.len();
        } else {
            i += 1;
        }
    }
    out
}

impl Screen for GuideScreen {
    fn title(&self) -> String {
        "Guide".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        if self.typing {
            return vec![KeyId::Keep, KeyId::Clear, KeyId::F1Help];
        }
        if self.contents_active() {
            return vec![
                KeyId::Move,
                KeyId::Open,
                KeyId::Contents,
                KeyId::Back,
                KeyId::Quit,
            ];
        }
        let mut k = vec![KeyId::ScrollV, KeyId::Contents, KeyId::Search];
        if !self.matches.is_empty() {
            k.push(KeyId::NextMatch);
        }
        k.extend([KeyId::Back, KeyId::Quit]);
        k
    }

    fn key_help(&self, key: KeyId) -> Option<&'static str> {
        match key {
            KeyId::Open => Some("Jump to the section under the cursor."),
            KeyId::Back => Some(
                "Go back one screen. Clears the search, or leaves the list of sections, first.",
            ),
            _ => None,
        }
    }

    fn typing(&self) -> bool {
        self.typing
    }

    fn on_enter(&mut self, _ctx: &Ctx) -> Action {
        match &self.pending {
            Some(id) if !self.entries.iter().any(|(e, _, _)| e == id) => {
                let id = self.pending.take().unwrap_or_default();
                Action::err(format!(
                    "The guide has no section {}; it opens at the top.",
                    clean_line(&id, false)
                ))
            }
            _ => Action::None,
        }
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        self.ensure_for_size(ctx);
        let contents = self.contents_active();
        match key {
            KeyId::Back => {
                if !self.query.is_empty() {
                    self.clear_search();
                } else if self.contents_open {
                    self.contents_open = false;
                } else if self.focus == Focus::Contents {
                    self.focus = Focus::Text;
                } else {
                    return Action::Pop;
                }
                Action::None
            }
            KeyId::Contents => {
                if ctx.wide() {
                    self.focus = if self.focus == Focus::Text {
                        self.cursor = self.entry_at_top();
                        Focus::Contents
                    } else {
                        Focus::Text
                    };
                } else {
                    if !self.contents_open {
                        self.cursor = self.entry_at_top();
                    }
                    self.contents_open = !self.contents_open;
                    self.focus = Focus::Text;
                }
                Action::None
            }
            KeyId::Move if contents => {
                if let Some(n) = nav(ev) {
                    self.cursor = apply_nav(self.cursor, self.entries.len(), self.view_h, n);
                }
                Action::None
            }
            KeyId::Open if contents => {
                self.jump(self.cursor);
                self.focus = Focus::Text;
                self.contents_open = false;
                Action::None
            }
            KeyId::ScrollV => {
                if let Some(n) = nav(ev) {
                    self.scroll(n);
                }
                Action::None
            }
            KeyId::Search => {
                self.clear_search();
                self.typing = true;
                self.origin = self.top;
                Action::None
            }
            KeyId::NextMatch => {
                self.step_match(ev.code == KeyCode::Char('N'));
                Action::None
            }
            _ => Action::None,
        }
    }

    fn on_text(&mut self, ev: &KeyEvent, ctx: &Ctx) -> Action {
        self.ensure_for_size(ctx);
        match ev.code {
            KeyCode::Esc => {
                self.clear_search();
                self.top = self.origin;
                self.clamp();
                return Action::None;
            }
            KeyCode::Enter => {
                self.typing = false;
                return Action::None;
            }
            KeyCode::Backspace => {
                self.query.pop();
            }
            KeyCode::Char(c) if !ev.modifiers.contains(KeyModifiers::CONTROL) => {
                self.query.push(c);
            }
            _ => return Action::None,
        }
        self.refind(true);
        match self.match_line() {
            Some(line) => self.show(line),
            None => {
                self.top = self.origin;
                self.clamp();
            }
        }
        Action::None
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        if ctx.wide() {
            let cw = CONTENTS_CELLS.min(area.width);
            let left = Rect { width: cw, ..area };
            let right = Rect {
                x: area.x + cw,
                width: area.width - cw,
                ..area
            };
            let contents = self.focus == Focus::Contents;
            // The text first: the contents cursor follows its first row.
            self.draw_text(f, right, ctx, !contents);
            self.draw_contents(f, left, ctx, contents);
        } else if self.contents_active() {
            // The text keeps its geometry for the jump.
            let inner_w = area.width.saturating_sub(4).max(1) as usize;
            self.view_h = (area.height.saturating_sub(2) as usize).max(1);
            self.ensure(ctx.prose(inner_w), &ctx.theme);
            self.draw_contents(f, area, ctx, true);
        } else {
            self.draw_text(f, area, ctx, true);
        }
    }

    fn context(&self, ctx: &Ctx) -> Line<'static> {
        let t = &ctx.theme;
        if self.typing || !self.query.is_empty() {
            let count = match self.matches.len() {
                0 => "no match".to_string(),
                n => format!("match {} of {n}", self.current + 1),
            };
            let tail = if self.matches.is_empty() {
                "esc clears".to_string()
            } else if self.typing {
                format!("enter keeps {} esc clears", t.g.dot)
            } else {
                format!("n next {d} N previous {d} esc clears", d = t.g.dot)
            };
            return Line::from(vec![
                Span::styled(format!("/ {}", clean_line(&self.query, t.ascii)), t.input()),
                Span::raw(format!("   {count}   {tail}")),
            ]);
        }
        let title = if self.contents_active() {
            self.entries.get(self.cursor).map(|e| e.1.clone())
        } else {
            self.current_section()
                .map(|i| self.doc.sections[i].title.clone())
        };
        Line::raw(title.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests;
