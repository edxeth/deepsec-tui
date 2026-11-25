//! Findings browser (DESIGN.md §8.8, §8.11): list, filter, search and read
//! the findings of the current project, and the files that ended in error.
//! Read-only: it reads the workspace through crate::workspace off the UI
//! thread and never writes or runs deepsec.

mod data;
mod detail;
mod errors;
mod filters;
#[cfg(test)]
mod tests;

use std::any::Any;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Clear;

use crate::app::ctx::Ctx;
use crate::app::input::{InputEvent, LineInput};
use crate::app::keys::{KeyId, apply_nav, horizontal, nav};
use crate::app::screen::{Action, Msg, Screen};
use crate::ui::clean::{CleanText, clean_line};
use crate::ui::text::{Fit, fit, pad, wrap};
use crate::ui::theme::Theme;
use crate::ui::widgets::{Piece, clean_line_of, draw_empty, draw_lines, pane, pane_marks};

use self::data::{Data, LoadMsg, thousands};
use self::detail::{
    FindingScreen, OwnersShown, detail_lines, draw_scrolled, lines_text, people_count,
};
use self::errors::ErrorsScreen;
use self::filters::{
    CheckFilter, Filters, SEVERITIES, check_text, check_values, severity_name, severity_text,
    severity_values, sort_text, sort_values,
};

/// Width of the list box at 120+ columns, and of the filters panel.
const LIST_W: u16 = 70;
const PANEL_W: u16 = 60;
/// Below this, loading draws nothing extra (DESIGN.md §8.11).
const QUIET_LOAD: Duration = Duration::from_millis(300);

enum Load {
    NoWorkspace,
    NoProject,
    Loading {
        total: Option<usize>,
        since: Instant,
    },
    Failed(String),
    Ready(Arc<Data>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    List,
    Detail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelRow {
    Severity,
    Check,
    Type,
    Path,
    Agent,
    Sort,
    Search,
}

const PANEL_ROWS: [PanelRow; 7] = [
    PanelRow::Severity,
    PanelRow::Check,
    PanelRow::Type,
    PanelRow::Path,
    PanelRow::Agent,
    PanelRow::Sort,
    PanelRow::Search,
];

impl PanelRow {
    fn label(self) -> &'static str {
        match self {
            PanelRow::Severity => "Severity",
            PanelRow::Check => "Check result",
            PanelRow::Type => "Type",
            PanelRow::Path => "Path prefix",
            PanelRow::Agent => "Agent",
            PanelRow::Sort => "Sort",
            PanelRow::Search => "Search",
        }
    }

    fn is_text(self) -> bool {
        matches!(self, PanelRow::Path | PanelRow::Search)
    }
}

enum Typing {
    /// The '/' search: live, enter keeps, esc clears.
    Search(LineInput),
    /// The path prefix of the filters panel: enter keeps, esc cancels.
    Path(LineInput),
}

pub struct FindingsScreen {
    project: Option<String>,
    load: Load,
    filters: Filters,
    /// Indices into the loaded items that pass the filters, in order.
    visible: Vec<usize>,
    /// The selected item; always one of visible, or None.
    selected: Option<usize>,
    focus: Focus,
    /// The filters panel and its cursor row, when open.
    panel: Option<usize>,
    typing: Option<Typing>,
    detail_off: usize,
    detail_len: usize,
    detail_h: usize,
    owners_shown: bool,
    page: usize,
    /// 120 columns or more at the last draw (the tab key needs two panes).
    wide: bool,
}

impl FindingsScreen {
    /// Opened from Home (findings row) for ctx.workspace and ctx.project.
    pub fn new(ctx: &Ctx) -> Self {
        let load = match (&ctx.workspace, &ctx.project) {
            (None, _) => Load::NoWorkspace,
            (_, None) => Load::NoProject,
            _ => Load::Loading {
                total: None,
                since: Instant::now(),
            },
        };
        FindingsScreen {
            project: ctx.project.clone(),
            load,
            filters: Filters::default(),
            visible: Vec::new(),
            selected: None,
            focus: Focus::List,
            wide: ctx.wide(),
            panel: None,
            typing: None,
            detail_off: 0,
            detail_len: 0,
            detail_h: 1,
            owners_shown: false,
            page: 10,
        }
    }

    fn data(&self) -> Option<&Arc<Data>> {
        match &self.load {
            Load::Ready(d) => Some(d),
            _ => None,
        }
    }

    /// Items are listed: loaded and the project has findings.
    fn has_items(&self) -> bool {
        self.data().is_some_and(|d| !d.items.is_empty())
    }

    fn has_problems(&self) -> bool {
        self.data()
            .is_some_and(|d| !d.errors.is_empty() || !d.bad.is_empty())
    }

    /// Apply the filters again; the selection stays on the same finding
    /// when it is still shown, else moves to the first shown one.
    fn refilter(&mut self) {
        let Some(d) = self.data().cloned() else {
            return;
        };
        self.visible = self.filters.visible(&d);
        let keep = self.selected.filter(|s| self.visible.contains(s));
        if keep != self.selected || keep.is_none() {
            self.detail_off = 0;
        }
        self.selected = keep.or_else(|| self.visible.first().copied());
        if self.selected.is_none() {
            self.focus = Focus::List;
        }
    }

    fn pos(&self) -> Option<usize> {
        let s = self.selected?;
        self.visible.iter().position(|&i| i == s)
    }

    fn move_cursor(&mut self, ev: &KeyEvent) {
        let (Some(n), Some(pos)) = (nav(ev), self.pos()) else {
            return;
        };
        let next = apply_nav(pos, self.visible.len(), self.page, n);
        if next != pos {
            self.selected = Some(self.visible[next]);
            self.detail_off = 0;
        }
    }

    fn selected_people(&self) -> usize {
        match (self.data(), self.selected) {
            (Some(d), Some(s)) => people_count(&d.items[s].finding.owners),
            _ => 0,
        }
    }

    fn wide(ctx: &Ctx) -> bool {
        ctx.wide()
    }

    fn open(&mut self, ctx: &Ctx) -> Action {
        let (Some(d), Some(s), Some(pos)) = (self.data().cloned(), self.selected, self.pos())
        else {
            return Action::None;
        };
        if Self::wide(ctx) {
            self.focus = Focus::Detail;
            Action::None
        } else {
            Action::Push(Box::new(FindingScreen::new(
                d,
                s,
                pos + 1,
                self.visible.len(),
                self.owners_shown,
            )))
        }
    }

    fn remove_filters(&mut self) -> Action {
        let total = self.data().map_or(0, |d| d.items.len());
        if self.filters.is_cleared() {
            return Action::note(format!(
                "No filters to remove: all {total} findings are shown."
            ));
        }
        self.filters = self.filters.cleared();
        self.refilter();
        Action::ok(format!("Filters removed: all {total} findings shown."))
    }

    fn step_panel(&mut self, row: PanelRow, dir: i32) {
        let Some(d) = self.data().cloned() else {
            return;
        };
        fn step<T: PartialEq + Clone>(list: &[T], cur: &T, dir: i32) -> T {
            let n = list.len() as i32;
            let i = list.iter().position(|x| x == cur).unwrap_or(0) as i32;
            list[((i + dir).rem_euclid(n)) as usize].clone()
        }
        let f = &mut self.filters;
        match row {
            PanelRow::Severity => f.severity = step(&severity_values(), &f.severity, dir),
            PanelRow::Check => f.check = step(&check_values(), &f.check, dir),
            PanelRow::Type => {
                let mut list = vec![None];
                list.extend(d.slugs.iter().map(|c| Some(c.raw.clone())));
                f.slug = step(&list, &f.slug, dir);
            }
            PanelRow::Agent => {
                let mut list = vec![None];
                list.extend(d.agents.iter().map(|c| Some(c.raw.clone())));
                f.agent = step(&list, &f.agent, dir);
            }
            PanelRow::Sort => f.sort = step(&sort_values(), &f.sort, dir),
            PanelRow::Path | PanelRow::Search => return,
        }
        self.refilter();
    }

    fn start_typing(&mut self, row: PanelRow) {
        self.typing = Some(match row {
            PanelRow::Path => {
                Typing::Path(LineInput::new(self.filters.path.as_deref().unwrap_or("")))
            }
            _ => Typing::Search(LineInput::new(&self.filters.search)),
        });
    }

    fn cancel_typing(&mut self) {
        match self.typing.take() {
            Some(Typing::Search(_)) => {
                self.filters.search.clear();
                self.refilter();
            }
            Some(Typing::Path(_)) | None => {}
        }
    }

    // ---- drawing ----

    fn panel_value(&self, row: PanelRow, d: &Data, t: &Theme) -> String {
        let f = &self.filters;
        let a = t.ascii;
        let from = |v: &Option<String>, list: &[data::Choice]| match v {
            None => "any".to_string(),
            Some(raw) => list
                .iter()
                .find(|c| &c.raw == raw)
                .map(|c| c.shown.to_string())
                .unwrap_or_else(|| clean_line(raw, a).to_string()),
        };
        match row {
            PanelRow::Severity => severity_text(&f.severity),
            PanelRow::Check => match f.check {
                CheckFilter::Open => "open (not checked, true positive, uncertain)".into(),
                ref c => check_text(c),
            },
            PanelRow::Type => from(&f.slug, &d.slugs),
            PanelRow::Agent => from(&f.agent, &d.agents),
            PanelRow::Path => match &f.path {
                None => "none (enter types one)".into(),
                Some(p) => clean_line(p, a).to_string(),
            },
            PanelRow::Sort => sort_text(f.sort).into(),
            PanelRow::Search => {
                if f.search.is_empty() {
                    "none (enter or / types a search)".into()
                } else {
                    format!("\"{}\"", clean_line(&f.search, a))
                }
            }
        }
    }

    fn draw_panel(&self, f: &mut Frame, area: Rect, d: &Data, t: &Theme) {
        let Some(cur) = self.panel else { return };
        let w = PANEL_W.min(area.width.saturating_sub(2));
        let cells = w.saturating_sub(2) as usize;
        let text_w = cells.saturating_sub(2);
        let mut lines: Vec<Line<'static>> = Vec::new();
        let label_w = 14;
        let value_w = cells.saturating_sub(3 + label_w + 1);
        let mut cursor_at = None;
        for (i, row) in PANEL_ROWS.iter().enumerate() {
            let selected = i == cur;
            let label = pad(row.label(), label_w, t);
            let editing = match (&self.typing, row) {
                (Some(Typing::Path(input)), PanelRow::Path) => Some(input),
                (Some(Typing::Search(input)), PanelRow::Search) => Some(input),
                _ => None,
            };
            let value: Span<'static> = if let Some(input) = editing {
                // Clean text, and the cursor counted in it (F19).
                let (shown, x) = input.view_clean(value_w, t.ascii);
                cursor_at = Some((i, 3 + label_w + x));
                Span::styled(shown, t.input())
            } else {
                let v = self.panel_value(*row, d, t);
                let text = if selected && !row.is_text() {
                    let inner = fit(&v, value_w.saturating_sub(4), Fit::End, t);
                    format!("{} {inner} {}", t.g.choice_l, t.g.choice_r)
                } else {
                    fit(&v, value_w, Fit::End, t)
                };
                Span::raw(text)
            };
            lines.push(row_line(
                t,
                selected,
                true,
                true,
                vec![Span::raw(" "), Span::raw(label), value],
                cells,
            ));
        }
        lines.push(Line::default());
        let order = "Severity order: Critical, High, Medium, High bug, Bug, Low. deepsec export puts High bug before Medium.";
        for l in wrap(order, text_w, 0) {
            lines.push(Line::raw(format!(" {l}")));
        }
        lines.push(Line::default());
        let total = d.items.len();
        lines.push(Line::raw(format!(
            " {} of {total} findings match.",
            self.visible.len()
        )));
        let keys = format!(
            "{} change   x removes all   enter or esc closes",
            t.g.keys_lr
        );
        for l in wrap(&keys, text_w, 0) {
            lines.push(Line::raw(format!(" {l}")));
        }
        let h = (lines.len() as u16 + 2).min(area.height);
        let x = area.right().saturating_sub(w + 1).max(area.x);
        let r = Rect::new(x, area.y + 1.min(area.height.saturating_sub(h)), w, h);
        f.render_widget(Clear, r);
        let block = pane(t, "Filters", None, true);
        f.render_widget(block, r);
        let inner = Rect::new(
            r.x + 1,
            r.y + 1,
            r.width.saturating_sub(2),
            r.height.saturating_sub(2),
        );
        draw_lines(f, inner, lines);
        if let Some((row, col)) = cursor_at {
            f.set_cursor_position(Position::new(inner.x + col as u16, inner.y + row as u16));
        }
    }

    fn draw_list(&mut self, f: &mut Frame, area: Rect, d: &Data, ctx: &Ctx, title: &CleanText) {
        let t = &ctx.theme;
        let wide = area.width >= LIST_W && ctx.wide();
        let focused = self.focus == Focus::List && self.panel.is_none();
        let block = pane(t, title, None, focused);
        let inner = block.inner(area);
        // Rows use the border columns: cursor b+1, marker b+2, text b+4.
        let rows = Rect::new(
            area.x + 1,
            inner.y,
            area.width.saturating_sub(2),
            inner.height,
        );
        let cells = rows.width as usize;
        let text_w = cells.saturating_sub(2);
        let mut head: Vec<Line<'static>> = Vec::new();
        let mut count = vec![format!("{} of {} shown", self.visible.len(), d.items.len())];
        count.extend(
            self.filters
                .summary_parts(d)
                .into_iter()
                .map(|p| clean_line(&p, t.ascii).to_string()),
        );
        for l in wrap(&count.join("   "), text_w, 0) {
            head.push(Line::raw(format!(" {}", l.trim_end())));
        }
        if let Some(sentence) = problem_sentence(d) {
            let full = format!("{} {sentence}", t.g.warn);
            for (i, l) in wrap(&full, text_w, 0).into_iter().enumerate() {
                let mut spans = vec![Span::raw(" ")];
                match l.strip_prefix(t.g.warn).filter(|_| i == 0) {
                    Some(rest) => {
                        spans.push(Span::styled(t.g.warn.to_string(), t.warn()));
                        spans.push(Span::raw(rest.to_string()));
                    }
                    None => spans.push(Span::raw(l)),
                }
                head.push(Line::from(spans));
            }
        }
        let (check_w, title_head) = if wide {
            (13, "Title and file")
        } else {
            (3, "Title")
        };
        head.push(Line::styled(
            format!(
                "   {}{}{title_head}",
                pad("Sev", 7, t),
                pad("Check", check_w + 3, t)
            ),
            t.dim(),
        ));
        let head_h = (head.len() as u16).min(rows.height);
        let list_area = Rect::new(rows.x, rows.y + head_h, rows.width, rows.height - head_h);
        let per = if wide { 2 } else { 1 };
        let fit_n = (list_area.height as usize / per).max(1);
        self.page = fit_n;
        if self.visible.is_empty() {
            f.render_widget(block, area);
            draw_lines(f, rows, head);
            draw_empty(
                f,
                list_area,
                vec![
                    Line::raw("No findings match these filters."),
                    Line::raw(format!(
                        "{} findings are hidden by them. x removes every filter.",
                        d.items.len() - self.visible.len()
                    )),
                ],
            );
            return;
        }
        let pos = self.pos().unwrap_or(0);
        let off = crate::ui::widgets::scroll_offset(pos, self.visible.len(), fit_n);
        let below = self.visible.len().saturating_sub(off + fit_n);
        f.render_widget(pane_marks(block, t, focused, off, below), area);
        draw_lines(f, rows, head);
        let title_w = cells.saturating_sub(3 + 7 + check_w + 3 + 1);
        let mut lines = Vec::new();
        for &i in self.visible.iter().skip(off).take(fit_n) {
            let item = &d.items[i];
            let sel = Some(i) == self.selected;
            let sev = t.severity(&item.finding.severity);
            let sev_word = clean_line(&sev.word, t.ascii);
            let chk = t.verdict(item.finding.verdict());
            let chk_word = clean_line(if wide { &chk.word } else { &chk.code }, t.ascii);
            lines.push(row_line(
                t,
                sel,
                focused,
                true,
                vec![
                    Span::raw(" "),
                    Span::styled(sev.marker.to_string(), sev.style),
                    Span::raw(format!(" {} ", pad(&sev_word, 4, t))),
                    Span::styled(chk.marker.to_string(), chk.style),
                    Span::raw(format!(" {} ", pad(&chk_word, check_w, t))),
                    Span::styled(fit(&item.title, title_w, Fit::End, t), t.strong()),
                ],
                cells,
            ));
            if wide {
                lines.push(row_line(
                    t,
                    sel,
                    focused,
                    false,
                    vec![
                        Span::raw(" ".repeat(1 + 7 + check_w + 3)),
                        Span::raw(fit(&item.path, title_w, Fit::Mid, t)),
                    ],
                    cells,
                ));
            }
        }
        draw_lines(f, list_area, lines);
    }

    fn draw_ready(&mut self, f: &mut Frame, area: Rect, d: Arc<Data>, ctx: &Ctx) {
        let t = &ctx.theme;
        let project = self.project_title(ctx, area.width);
        if d.items.is_empty() {
            let block = pane(t, &project, None, true);
            let inner = block.inner(area);
            f.render_widget(block, area);
            let name = clean_line(self.project.as_deref().unwrap_or(""), t.ascii);
            let mut lines = vec![
                Line::raw(format!("No findings in {name} yet.")),
                Line::default(),
                Line::raw("Run scan (free) to find candidate spots,"),
                Line::raw("then process (costs money) to investigate them."),
                Line::default(),
                Line::raw("esc goes back to Home, where both commands are."),
            ];
            if let Some(s) = problem_sentence(&d) {
                lines.push(Line::default());
                lines.push(Line::from(vec![
                    Span::styled(t.g.warn.to_string(), t.warn()),
                    Span::raw(format!(" {s}")),
                ]));
            }
            let w = inner.width as usize;
            let lines = lines
                .into_iter()
                .flat_map(|l| {
                    if l.width() <= w {
                        vec![l]
                    } else {
                        wrap(&l.to_string(), w, 0)
                            .into_iter()
                            .map(Line::raw)
                            .collect()
                    }
                })
                .collect();
            draw_empty(f, inner, lines);
            return;
        }
        let wide = ctx.wide();
        let list_rect = if wide {
            Rect {
                width: LIST_W,
                ..area
            }
        } else {
            area
        };
        self.draw_list(f, list_rect, &d, ctx, &project);
        if wide {
            let r = Rect::new(list_rect.right(), area.y, area.width - LIST_W, area.height);
            let focused = self.focus == Focus::Detail && self.panel.is_none();
            match self.selected {
                Some(s) => {
                    // DESIGN.md §4: prose wraps at 100 cells above 160 columns.
                    let cells = ctx.prose(r.width.saturating_sub(4) as usize);
                    let lines = detail_lines(&d.items[s], t, cells, self.owners_shown);
                    self.detail_len = lines.len();
                    self.detail_h = draw_scrolled(
                        f,
                        r,
                        t,
                        &"Finding".into(),
                        focused,
                        lines,
                        &mut self.detail_off,
                    );
                }
                None => {
                    let b = pane(t, "Finding", None, false);
                    let inner = b.inner(r);
                    f.render_widget(b, r);
                    draw_empty(f, inner, vec![Line::raw("No finding selected.")]);
                }
            }
        }
        self.draw_panel(f, area, &d, t);
    }

    /// 'Findings in <project>', the id cut in the middle to fit the border.
    fn project_title(&self, ctx: &Ctx, box_w: u16) -> CleanText {
        let t = &ctx.theme;
        let id = clean_line(self.project.as_deref().unwrap_or(""), t.ascii);
        let w = if ctx.wide() { LIST_W } else { box_w };
        let room = (w as usize).saturating_sub(4 + "Findings in ".len() + 2);
        clean_line(
            &format!("Findings in {}", fit(&id, room.min(40), Fit::Mid, t)),
            t.ascii,
        )
    }
}

/// The warning row under the count line (DESIGN.md §8.11).
fn problem_sentence(d: &Data) -> Option<String> {
    let bad = d.unreadable();
    let other = d.with_problems();
    if bad > 0 {
        let verb = if bad == 1 {
            "record could"
        } else {
            "records could"
        };
        // Both counts when both exist, so they add up to the e list
        // (validation 2 defect 6).
        let also = match other {
            0 => String::new(),
            1 => " and 1 was read with problems".to_string(),
            n => format!(" and {n} were read with problems"),
        };
        Some(format!(
            "{bad} {verb} not be read{also}. Findings may be missing. e lists them."
        ))
    } else if other > 0 {
        let noun = if other == 1 {
            "record was"
        } else {
            "records were"
        };
        Some(format!(
            "{other} {noun} read with problems; some findings or fields may be missing. e lists them."
        ))
    } else {
        None
    }
}

/// One list row in the row columns of DESIGN.md §6: cursor at b+1 (only
/// on the first line of an item), b+2 blank, content from b+3. The
/// selected item is reversed in the focused pane and loses DIM.
fn row_line(
    t: &Theme,
    selected: bool,
    focused: bool,
    first: bool,
    spans: Vec<Span<'static>>,
    cells: usize,
) -> Line<'static> {
    let cursor = if selected && first {
        Span::styled(
            t.g.sel.to_string(),
            if focused {
                t.strong()
            } else {
                t.sel_unfocused()
            },
        )
    } else {
        Span::raw(" ")
    };
    let mut all = vec![cursor, Span::raw(" ")];
    all.extend(spans);
    let mut line = Line::from(all);
    let w = line.width();
    if w < cells {
        line.push_span(Span::raw(" ".repeat(cells - w)));
    }
    if selected {
        // DESIGN.md §10: a selected row drops DIM; on a reversed row the
        // markers drop their colour too.
        for s in &mut line.spans {
            s.style = t.on_selected(s.style, focused);
        }
        if focused {
            line = line.patch_style(t.sel());
        }
    }
    line
}

impl Screen for FindingsScreen {
    fn title(&self) -> String {
        "Findings".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        // DESIGN.md §5 type mode: the search keeps or clears; the path
        // prefix of the panel keeps or cancels. F1 only where help exists.
        match (&self.typing, self.panel.is_some()) {
            (Some(Typing::Search(_)), false) => {
                return vec![KeyId::Keep, KeyId::Clear, KeyId::F1Help];
            }
            (Some(Typing::Search(_)), true) => return vec![KeyId::Keep, KeyId::Clear],
            (Some(Typing::Path(_)), _) => return vec![KeyId::Keep, KeyId::Cancel],
            (None, _) => {}
        }
        if self.panel.is_some() {
            let row = PANEL_ROWS[self.panel.unwrap_or(0)];
            let enter = if row.is_text() {
                KeyId::Edit
            } else {
                KeyId::Close
            };
            return vec![
                KeyId::Move,
                KeyId::Change,
                KeyId::Remove,
                KeyId::Back,
                enter,
            ];
        }
        if !self.has_items() {
            let mut k = vec![KeyId::Back];
            if self.has_problems() {
                k.push(KeyId::Errors);
            }
            k.push(KeyId::Quit);
            return k;
        }
        let mut k = vec![if self.focus == Focus::Detail {
            KeyId::ScrollV
        } else {
            KeyId::Move
        }];
        k.extend([
            KeyId::Open,
            KeyId::Filters,
            KeyId::Back,
            KeyId::Filter,
            KeyId::Errors,
            KeyId::Remove,
        ]);
        // tab moves between the list and the detail pane, which exist side
        // by side only at 120 columns or wider.
        if self.wide {
            k.push(KeyId::Pane);
        }
        if self.selected_people() > 0 {
            k.push(KeyId::Owners);
        }
        k.push(KeyId::Quit);
        k
    }

    fn key_help(&self, key: KeyId) -> Option<&'static str> {
        match key {
            KeyId::Remove if self.panel.is_some() => {
                Some("Remove every filter: severity, check result, search and path.")
            }
            KeyId::Remove => Some(
                "Remove every filter: severity, check result, search and path. All findings show again.",
            ),
            _ => None,
        }
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        if let Some(cur) = self.panel {
            let row = PANEL_ROWS[cur];
            return match key {
                KeyId::Move => {
                    if let Some(n) = nav(ev) {
                        self.panel = Some(apply_nav(cur, PANEL_ROWS.len(), PANEL_ROWS.len(), n));
                    }
                    Action::None
                }
                KeyId::Change => {
                    self.step_panel(row, horizontal(ev));
                    Action::None
                }
                KeyId::Remove => {
                    self.filters = self.filters.cleared();
                    self.refilter();
                    Action::None
                }
                KeyId::Edit => {
                    self.start_typing(row);
                    Action::None
                }
                KeyId::Close | KeyId::Back => {
                    self.panel = None;
                    Action::None
                }
                _ => Action::None,
            };
        }
        match key {
            KeyId::Move if self.focus == Focus::List => {
                self.move_cursor(ev);
                Action::None
            }
            KeyId::Move | KeyId::ScrollV => {
                if let Some(n) = nav(ev) {
                    self.detail_off =
                        detail::scroll(self.detail_off, self.detail_len, self.detail_h, n);
                }
                Action::None
            }
            KeyId::Open => self.open(ctx),
            KeyId::Filters => {
                self.panel = Some(0);
                Action::None
            }
            KeyId::Filter => {
                self.start_typing(PanelRow::Search);
                Action::None
            }
            KeyId::Errors => match self.data() {
                Some(d) => Action::Push(Box::new(ErrorsScreen::new(d.clone()))),
                None => Action::None,
            },
            KeyId::Remove => self.remove_filters(),
            KeyId::Pane => {
                if Self::wide(ctx) && self.selected.is_some() {
                    self.focus = match (self.focus, ev.code) {
                        (_, KeyCode::Tab | KeyCode::BackTab) => match self.focus {
                            Focus::List => Focus::Detail,
                            Focus::Detail => Focus::List,
                        },
                        _ if horizontal(ev) > 0 => Focus::Detail,
                        _ => Focus::List,
                    };
                }
                Action::None
            }
            KeyId::Owners => {
                self.owners_shown = !self.owners_shown;
                Action::None
            }
            KeyId::Back => {
                if self.focus == Focus::Detail {
                    self.focus = Focus::List;
                } else if !self.filters.search.is_empty() {
                    self.filters.search.clear();
                    self.refilter();
                } else {
                    return Action::Pop;
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    fn typing(&self) -> bool {
        self.typing.is_some()
    }

    /// DESIGN.md §5: no help while the filters panel is open.
    fn help_available(&self) -> bool {
        self.panel.is_none()
    }

    fn on_text(&mut self, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        let Some(typing) = &mut self.typing else {
            return Action::None;
        };
        match typing {
            Typing::Search(input) => match input.handle(ev) {
                InputEvent::Edited => {
                    self.filters.search = input.text().to_string();
                    self.refilter();
                }
                InputEvent::Submit => self.typing = None,
                InputEvent::Cancel => self.cancel_typing(),
                InputEvent::Ignored => {
                    if self.panel.is_none() && matches!(ev.code, KeyCode::Up | KeyCode::Down) {
                        self.move_cursor(ev);
                    }
                }
            },
            Typing::Path(input) => match input.handle(ev) {
                InputEvent::Submit => {
                    let p = input.text().trim().to_string();
                    self.filters.path = (!p.is_empty()).then_some(p);
                    self.typing = None;
                    self.refilter();
                }
                InputEvent::Cancel => self.cancel_typing(),
                InputEvent::Edited | InputEvent::Ignored => {}
            },
        }
        Action::None
    }

    /// ctrl+c while typing cancels the typing (DESIGN.md §5); otherwise quit.
    fn on_quit(&mut self, _ev: &KeyEvent, _ctx: &Ctx) -> Action {
        if self.typing.is_some() {
            self.cancel_typing();
            return Action::None;
        }
        Action::Quit(crate::app::QUIT_CODE)
    }

    fn on_enter(&mut self, ctx: &Ctx) -> Action {
        if !matches!(self.load, Load::Loading { .. }) {
            return Action::None;
        }
        let (Some(ws), Some(project)) = (ctx.workspace.clone(), self.project.clone()) else {
            return Action::None;
        };
        let ascii = ctx.theme.ascii;
        Action::spawn(move |reporter| {
            if !reporter.send(LoadMsg::Total(data::count_records(&ws, &project))) {
                return;
            }
            reporter.send(LoadMsg::Done(data::load(&ws, &project, ascii)));
        })
    }

    fn on_message(&mut self, msg: Msg, _ctx: &Ctx) -> Action {
        let Ok(msg) = msg.downcast::<LoadMsg>() else {
            return Action::None;
        };
        match *msg {
            LoadMsg::Total(n) => {
                if let Load::Loading { total, .. } = &mut self.load {
                    *total = Some(n);
                }
            }
            LoadMsg::Done(Ok(d)) => {
                self.load = Load::Ready(Arc::new(d));
                self.refilter();
            }
            LoadMsg::Done(Err(e)) => self.load = Load::Failed(e),
        }
        Action::None
    }

    fn on_return(&mut self, value: Box<dyn Any>, _ctx: &Ctx) -> Action {
        if let Ok(o) = value.downcast::<OwnersShown>() {
            self.owners_shown = o.0;
        }
        Action::None
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        self.wide = ctx.wide();
        match &self.load {
            Load::Ready(d) => {
                let d = d.clone();
                self.draw_ready(f, area, d, ctx);
            }
            Load::Loading { total, since } => {
                let quiet = since.elapsed() < QUIET_LOAD;
                let title = self.project_title(ctx, area.width);
                let right = match total {
                    Some(n) if !quiet => {
                        format!("Reading {} records{}", thousands(*n), t.g.ellipsis)
                    }
                    _ => String::new(),
                };
                let w = if ctx.wide() { LIST_W } else { area.width };
                let r = Rect { width: w, ..area };
                let block = pane(t, &title, Some(clean_line(&right, t.ascii)), true);
                let inner = block.inner(r);
                f.render_widget(block, r);
                if !quiet && !right.is_empty() {
                    draw_empty(f, inner, vec![Line::raw(right.clone())]);
                }
                if ctx.wide() {
                    let dr = Rect::new(r.right(), area.y, area.width - w, area.height);
                    f.render_widget(pane(t, "Finding", None, false), dr);
                }
            }
            Load::Failed(e) => {
                let title = self.project_title(ctx, area.width);
                let block = pane(t, &title, None, true);
                let inner = block.inner(area);
                f.render_widget(block, area);
                let w = inner.width as usize;
                let mut lines = vec![Line::from(vec![
                    Span::styled(t.g.err.to_string(), t.err()),
                    Span::styled(" Could not read the findings of this project.", t.strong()),
                ])];
                lines.extend(
                    wrap(&clean_line(e, t.ascii), w, 0)
                        .into_iter()
                        .map(Line::raw),
                );
                lines.push(Line::raw("esc goes back to Home."));
                draw_empty(f, inner, lines);
            }
            Load::NoProject | Load::NoWorkspace => {
                let block = pane(t, "Findings", None, true);
                let inner = block.inner(area);
                f.render_widget(block, area);
                let first = if matches!(self.load, Load::NoProject) {
                    "No project is chosen."
                } else {
                    "No deepsec workspace here."
                };
                draw_empty(
                    f,
                    inner,
                    vec![
                        Line::raw(first),
                        Line::raw("esc goes back to Home; p there picks a project."),
                    ],
                );
            }
        }
    }

    fn context(&self, ctx: &Ctx) -> Line<'static> {
        let t = &ctx.theme;
        let cells = ctx.size.0.saturating_sub(2) as usize;
        match &self.typing {
            Some(Typing::Search(input)) if self.panel.is_none() => {
                let total = self.data().map_or(0, |d| d.items.len());
                let (shown, _) = input.view_clean(cells.saturating_sub(48).max(8), t.ascii);
                return Line::from(vec![
                    Span::styled(format!("/ {shown}"), t.input()),
                    Span::raw(format!(
                        "   {} of {total} findings match   enter keeps {} esc clears",
                        self.visible.len(),
                        t.g.dot
                    )),
                ]);
            }
            Some(Typing::Search(_)) => {
                return Line::raw("Type a search, then enter. esc clears it.");
            }
            Some(Typing::Path(_)) => {
                return Line::raw("Type a folder such as src/api, then enter. esc cancels.");
            }
            None => {}
        }
        if let Load::Loading {
            total: Some(n),
            since,
        } = &self.load
            && since.elapsed() >= QUIET_LOAD
        {
            return Line::raw(format!(
                "Reading {} records{} esc cancels.",
                thousands(*n),
                t.g.ellipsis
            ));
        }
        let (Some(d), Some(s)) = (self.data(), self.selected) else {
            return Line::default();
        };
        // The whole path; the context line wraps it (DESIGN.md §4).
        let item = &d.items[s];
        let mut pieces = vec![Piece::raw(&item.path)];
        if let Some(l) = lines_text(&item.finding.line_numbers, t.ascii) {
            pieces.push(Piece::raw(clean_line(&format!("  {l}"), t.ascii)));
        }
        clean_line_of(pieces)
    }

    fn help_extra(&self, ctx: &Ctx) -> Vec<(String, Vec<(String, String)>)> {
        let t = &ctx.theme;
        let sev = SEVERITIES
            .iter()
            .map(|s| {
                let look = t.severity(s);
                (
                    format!("{} {}", look.marker, look.word),
                    severity_name(s).to_string(),
                )
            })
            .chain([(
                "?".to_string(),
                "A severity this version does not know, shown as its text.".to_string(),
            )])
            .collect();
        use crate::workspace::Verdict;
        let legend = [
            (
                Some(Verdict::TruePositive),
                "true positive (a real problem)",
            ),
            (
                Some(Verdict::Uncertain),
                "uncertain (the check could not decide)",
            ),
            (None, "not checked (no verdict yet)"),
            (Some(Verdict::Fixed), "fixed (the code no longer has it)"),
            (
                Some(Verdict::AcceptedRisk),
                "accepted risk (your team chose to keep it)",
            ),
            (
                Some(Verdict::Duplicate),
                "duplicate (same as another finding)",
            ),
            (
                Some(Verdict::FalsePositive),
                "false positive (not a real problem)",
            ),
        ];
        let mut chk: Vec<(String, String)> = legend
            .into_iter()
            .map(|(v, text)| {
                let look = t.verdict(v.as_ref());
                (format!("{} {}", look.marker, look.code), text.to_string())
            })
            .collect();
        chk.push((
            "?".to_string(),
            "A check result this version does not know, shown as its text.".to_string(),
        ));
        vec![
            ("Severity, most severe first".to_string(), sev),
            (
                "Order".to_string(),
                vec![(
                    String::new(),
                    "deepsec export ranks High bug above Medium; this list and its filter put it below, as revalidate and report do.".to_string(),
                )],
            ),
            ("Check result".to_string(), chk),
        ]
    }
}
